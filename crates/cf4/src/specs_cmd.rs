//! Native Specs on the command line and over MCP (`[NS-02]`, `[NS-04]`).
//!
//! `cf4 spec …` (`args.rs`) and the `spec_*` tools (`catalog.rs`) read what they are given here
//! into the same `BoardCall::NativeSpec*`, with the same checks; every refusal is in fixed words
//! and never repeats what was given. The replies are rendered here (`render.rs` hands them on),
//! and `cf4 spec export --out <dir>` writes its portable bundle here.

use std::collections::HashSet;
use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use cf_engine::text::Channel;
use cf_proto::board::task_label;
use cf_proto::memory::memory_label;
use cf_proto::{
    BoardCall, NativeSpecPriority, NativeSpecStatus, NativeSpecSummary, NativeSpecView, SpecCriterionInput,
    SpecCriterionView, SpecExportBundle, SpecMilestoneView, SpecProgressView,
};
use serde_json::{json, Map, Value};

use crate::catalog::{CatalogError, ToolCall};

/// Client-side only. Each view reads the same spec from the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SpecBodyMode {
    Compact,
    Full,
    Section(String),
}

impl SpecBodyMode {
    pub(crate) fn parse(section: Option<String>, full: bool, channel: Channel) -> Result<Self, &'static str> {
        match (section, full) {
            (Some(_), true) => Err(match channel {
                Channel::Cli => "--section cannot be combined with --full",
                Channel::Mcp => "cannot be combined with full: true",
            }),
            (Some(query), false) if query.trim().is_empty() => Err(match channel {
                Channel::Cli => "--section needs a non-blank heading",
                Channel::Mcp => "needs a non-blank heading",
            }),
            (Some(query), false) => Ok(Self::Section(query.trim().to_owned())),
            (None, true) => Ok(Self::Full),
            (None, false) => Ok(Self::Compact),
        }
    }
}

// ---------------------------------------------------------------------------------------------
// What both channels read: one check each, in words that never repeat what was given.
// ---------------------------------------------------------------------------------------------

/// A spec's slug, checked and trimmed as the host checks it.
pub(crate) fn slug_of(raw: &str) -> Result<String, String> {
    cf_proto::check_native_spec_slug(raw)
}

/// Both task creation channels omit empty lists and keep the first occurrence of each slug.
pub(crate) fn task_specs<'a>(values: impl Iterator<Item = &'a str>) -> Result<Option<Vec<String>>, String> {
    let mut specs = Vec::new();
    for value in values {
        let slug = slug_of(value)?;
        if !specs.contains(&slug) {
            if specs.len() == cf_engine::TASK_SPECS_MAX {
                return Err(format!("a task may link at most {} specs", cf_engine::TASK_SPECS_MAX));
            }
            specs.push(slug);
        }
    }
    Ok((!specs.is_empty()).then_some(specs))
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
        "spec_get" => json!({
            "name": name,
            "description": "Read a spec with objective, milestones, criteria, body and links. Large bodies are outlined by default. Blind tasks see only the neutral objective and criteria.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "slug": slug_prop(),
                    "section": { "type": "string", "description": "Read matching sections by heading, ignoring case. Exact matches take precedence over partial matches." },
                    "full": { "type": "boolean", "description": "Include the full body. Omit section when true." }
                },
                "required": ["slug"]
            }
        }),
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
        _ => Value::Null,
    }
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
pub(crate) fn call_for(tool: &str, given: &Value) -> Result<ToolCall, CatalogError> {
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
    let mut spec_body = SpecBodyMode::Compact;
    let call = match tool {
        "spec_list" => BoardCall::NativeSpecList { status: args.read("status", status_of)? },
        "spec_get" => {
            let slug = slug()?;
            spec_body = SpecBodyMode::parse(args.text("section")?, args.flag("full")?.unwrap_or(false), Channel::Mcp)
                .map_err(|why| args.invalid("section", why))?;
            BoardCall::NativeSpecGet { slug }
        }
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
        other => unreachable!("{other} has a schema, so it is a spec tool"),
    };
    Ok(ToolCall { call, spec_body })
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
/// never its body. Use `cf4 spec get <slug> --full` for the whole spec.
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

const COMPACT_BODY_THRESHOLD: usize = 6 * 1024;

struct Heading<'a> {
    level: usize,
    title: &'a str,
    start: usize,
    end: usize,
}

#[derive(Clone, Copy)]
struct Fence {
    marker: char,
    width: usize,
    quote_depth: usize,
    content_indent: usize,
}

fn next_col(col: usize, ch: char) -> usize {
    if ch == '\t' {
        (col / 4 + 1) * 4
    } else {
        col + 1
    }
}

/// Counts leading spaces/tabs in visual columns (4-column tab stops) and returns `(cols, rest)`.
fn leading_indent(s: &str, start_col: usize) -> (usize, &str) {
    let mut col = start_col;
    let mut bytes = 0;
    for ch in s.chars() {
        if ch == ' ' || ch == '\t' {
            col = next_col(col, ch);
            bytes += ch.len_utf8();
        } else {
            break;
        }
    }
    (col - start_col, &s[bytes..])
}

/// Strips up to `max_depth` leading CommonMark blockquote markers (`>` with up to 3 leading spaces).
fn strip_blockquotes_up_to(mut s: &str, max_depth: usize) -> (usize, &str) {
    let mut depth = 0;
    while depth < max_depth {
        let (indent, rest) = leading_indent(s, 0);
        if indent > 3 || !rest.starts_with('>') {
            break;
        }
        depth += 1;
        s = &rest[1..];
        if let Some(after) = s.strip_prefix(' ') {
            s = after;
        } else if let Some(after) = s.strip_prefix('\t') {
            s = after;
        }
    }
    (depth, s)
}

/// Strips all leading CommonMark blockquote markers (`>` with up to 3 leading spaces each).
fn strip_blockquotes(s: &str) -> (usize, &str) {
    strip_blockquotes_up_to(s, usize::MAX)
}

/// Parses one CommonMark list-item marker (`-`, `*`, `+`, or 1–9 digits + `.`/`)`) followed by
/// whitespace or end-of-line. Returns `(content_indent_from_marker_start, rest_after_marker)`.
fn strip_list_marker(s: &str, start_col: usize) -> Option<(usize, &str)> {
    let bytes = s.as_bytes();
    let marker_len = match *bytes.first()? {
        b'-' | b'*' | b'+' => 1,
        b'0'..=b'9' => {
            let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
            if digits > 9 || !matches!(bytes.get(digits), Some(b'.' | b')')) {
                return None;
            }
            digits + 1
        }
        _ => return None,
    };
    let after_marker = &s[marker_len..];
    if after_marker.is_empty() {
        return Some((marker_len + 1, after_marker));
    }
    let first = after_marker.chars().next()?;
    if first != ' ' && first != '\t' {
        return None;
    }
    let marker_end_col = start_col + marker_len;
    let (ws_cols, rest) = leading_indent(after_marker, marker_end_col);
    // CommonMark: >4 spaces after marker starts an indented code block (content indent = marker + 1).
    let (used_cols, rest) = if rest.is_empty() || ws_cols > 4 {
        (1, after_marker.strip_prefix(' ').unwrap_or(after_marker))
    } else {
        (ws_cols, rest)
    };
    Some((marker_len + used_cols, rest))
}

fn parse_fence_opener(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_end_matches([' ', '\t']);
    let marker @ ('`' | '~') = trimmed.chars().next()? else { return None };
    let info = trimmed.trim_start_matches(marker);
    let width = trimmed.len() - info.len();
    (width >= 3 && (marker == '~' || !info.contains('`'))).then_some((marker, width))
}

/// Read top-level ATX headings outside fenced code (including fences inside list items and
/// blockquotes), retaining byte offsets into the original Markdown. A new heading closes all
/// open sections at its level or deeper.
fn headings(body: &str) -> Vec<Heading<'_>> {
    let mut headings: Vec<Heading<'_>> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut fence: Option<Fence> = None;
    let mut list_indents: Vec<usize> = Vec::new();
    let mut offset = 0;
    for raw in body.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let trimmed_eol = raw.trim_end_matches(['\n', '\r']);

        if let Some(active) = fence {
            // Strip ONLY up to the opener's blockquote depth so literal `>` inside code stays intact.
            let (quote_depth, after_quotes) = strip_blockquotes_up_to(trimmed_eol, active.quote_depth);
            let (indent, rest) = leading_indent(after_quotes, 0);
            if rest.is_empty() && quote_depth >= active.quote_depth {
                continue;
            }
            let left_container =
                quote_depth < active.quote_depth || (active.content_indent > 0 && indent < active.content_indent);
            if !left_container {
                // Subtracting the list content indent from visual columns handles tabs straddling it.
                let extra = indent - active.content_indent;
                let candidate = rest.trim_end_matches([' ', '\t']);
                if extra <= 3 && candidate.len() >= active.width && candidate.bytes().all(|b| b == active.marker as u8)
                {
                    fence = None;
                }
                continue;
            }
            fence = None;
        }

        let (quote_depth, after_quotes) = strip_blockquotes(trimmed_eol);
        let (indent, rest) = leading_indent(after_quotes, 0);
        if rest.is_empty() {
            continue;
        }

        if quote_depth > 0 {
            list_indents.clear();
        } else {
            while list_indents.last().is_some_and(|&req| indent < req) {
                list_indents.pop();
            }
        }

        // Track nested list markers and check for fenced code inside list items / blockquotes.
        let mut active_indent = if quote_depth == 0 { list_indents.last().copied().unwrap_or(0) } else { 0 };
        let mut cur_col = indent;
        let mut cur_rest = rest;
        let mut had_list_marker = false;
        loop {
            if cur_col < active_indent {
                break;
            }
            let extra = cur_col - active_indent;
            if extra <= 3 {
                if let Some((marker_cols, after_marker)) = strip_list_marker(cur_rest, cur_col) {
                    had_list_marker = true;
                    active_indent = cur_col + marker_cols;
                    if quote_depth == 0 {
                        list_indents.push(active_indent);
                    }
                    let (ws_after, next_rest) = leading_indent(after_marker, active_indent);
                    cur_col = active_indent + ws_after;
                    cur_rest = next_rest;
                    continue;
                }
                if let Some((marker, width)) = parse_fence_opener(cur_rest) {
                    fence = Some(Fence { marker, width, quote_depth, content_indent: active_indent });
                }
            }
            break;
        }
        if fence.is_some() || quote_depth > 0 || had_list_marker || indent > 3 {
            continue;
        }

        let line = rest.trim_end_matches([' ', '\t']);
        let text = line.trim_start_matches('#');
        let level = line.len() - text.len();
        if !(1..=6).contains(&level) || !(text.is_empty() || text.starts_with([' ', '\t'])) {
            continue;
        }
        // Closing hashes are optional and require whitespace before them.
        let without_hashes = text.trim_end_matches('#');
        let title = if without_hashes.ends_with([' ', '\t']) { without_hashes } else { text }.trim();
        while let Some(&index) = open.last() {
            if headings[index].level < level {
                break;
            }
            headings[index].end = start;
            open.pop();
        }
        open.push(headings.len());
        headings.push(Heading { level, title, start, end: body.len() });
    }
    headings
}

fn human_size(bytes: usize) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    }
}

/// A section read skips the rest of the spec. On a miss show the same outline as a compact read.
fn render_body(out: &mut String, spec: &NativeSpecView, query: Option<&str>, channel: Channel) {
    let body = &spec.body_md;
    let headings = headings(body);
    if let Some(query) = query {
        let needle = query.trim().to_lowercase();
        let exact = headings.iter().any(|h| h.title.to_lowercase() == needle);
        let mut shown_until = 0;
        for heading in &headings {
            if heading.start < shown_until {
                continue;
            }
            let title = heading.title.to_lowercase();
            let matches = if exact { title == needle } else { title.contains(&needle) };
            if matches {
                let _ = writeln!(out, "{}", body[heading.start..heading.end].trim_end());
                shown_until = heading.end;
            }
        }
        if shown_until != 0 {
            return;
        }
        let _ = writeln!(out, "No body section matched {query:?}.");
    }

    let size = human_size(body.len());
    let Some(first) = headings.first() else {
        let full = match channel {
            Channel::Cli => "use --full for all",
            Channel::Mcp => "call `spec_get` with `full: true` for all",
        };
        if query.is_some() {
            let _ = writeln!(out, "(no headings in body) {full}.");
        } else {
            let text = body.trim();
            let preview = &text[..text.floor_char_boundary(1536)];
            let _ = writeln!(out, "Body:\n{preview}… (compact preview of {size}; {full}).");
        }
        return;
    };

    if query.is_some() {
        let _ = writeln!(out, "Available sections:");
        for heading in &headings {
            let hashes = "#".repeat(heading.level);
            let _ = writeln!(out, "  {hashes} {} ({})", heading.title, human_size(heading.end - heading.start));
        }
    } else {
        let level = if headings.iter().any(|h| h.level == 2) {
            2
        } else {
            headings.iter().map(|h| h.level).min().unwrap_or(first.level)
        };
        let outline = headings.iter().filter(|h| h.level == level);
        let preamble = body[..first.start].trim();
        if !preamble.is_empty() {
            let end = preamble.floor_char_boundary(400);
            let ellipsis = if end < preamble.len() { "…" } else { "" };
            let _ = writeln!(out, "{}{ellipsis}", &preamble[..end]);
        }
        let count = outline.clone().count();
        let noun = if count == 1 { "section" } else { "sections" };
        let _ = writeln!(out, "Body (compact, {size} — {count} {noun}; full body omitted):");
        let hashes = "#".repeat(level);
        for heading in outline {
            let _ = writeln!(out, "  {hashes} {} ({})", heading.title, human_size(heading.end - heading.start));
        }
    }
    match channel {
        Channel::Cli => {
            let _ = writeln!(
                out,
                "Read a section: cf4 spec get {} --section \"<heading>\" (or --full for all).",
                spec.slug
            );
        }
        Channel::Mcp => out.push_str("Read a section: call `spec_get` with `section` (or `full: true` for all).\n"),
    }
}

/// One Native Spec. A blind task's view is its neutral header, objective and criteria alone: no
/// status, priority, progress, acceptance, milestones, body, linked task or linked memory.
pub fn render_spec_view(spec: &NativeSpecView) -> String {
    render_spec_view_with(spec, &SpecBodyMode::Compact, Channel::Cli)
}

pub(crate) fn render_spec_view_with(spec: &NativeSpecView, mode: &SpecBodyMode, channel: Channel) -> String {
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
    if let SpecBodyMode::Section(query) = mode {
        render_body(&mut out, spec, Some(query), channel);
        return out;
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
    let body = spec.body_md.trim();
    if *mode == SpecBodyMode::Compact && body.len() > COMPACT_BODY_THRESHOLD {
        render_body(&mut out, spec, None, channel);
    } else if !body.is_empty() {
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
            // How it came to the spec: linked by hand, from a linked task, or both.
            match (memory.explicit_link, &memory.via_task_id) {
                (true, Some(task)) => {
                    let _ = write!(line, "  (linked, via {task})");
                }
                (true, None) => line.push_str("  (linked)"),
                (false, Some(task)) => {
                    let _ = write!(line, "  (via {task})");
                }
                (false, None) => {}
            }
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

/// Normalizes trailing separators and trailing/inner `.` segments from an `--out` root so
/// `std::fs::symlink_metadata` inspects the link entry itself (e.g. `linked/` and `linked/.` both
/// normalize to `linked` instead of following the symlink on POSIX).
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
pub(crate) mod tests {
    use cf_proto::{
        BrowserAction, BrowserDiagnosticKind, BrowserTarget, MemoryAttempt, MemoryBasis, MemoryKind, MemoryLimitation,
        MemoryTopic, MemoryVerdict, SpecExportFile, SpecLinkedMemoryView, SpecLinkedTaskView, TaskOutcome, TaskState,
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
    pub(crate) fn full_view() -> NativeSpecView {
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
                explicit_link: false,
                via_task_id: None,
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
    fn small_bodies_keep_the_full_format_through_6144_trimmed_bytes() {
        let text = "🙂".repeat(1536);
        let mut view = NativeSpecView { body_md: format!("  {text}  \n"), ..full_view() };
        let shown = render_spec_view(&view);
        assert!(shown.contains(&format!("Body:\n  {text}\nLinked tasks:")));
        assert_eq!(shown, render_spec_view_with(&view, &SpecBodyMode::Full, Channel::Mcp));

        view.body_md = format!("{text}x");
        assert!(render_spec_view(&view).contains("compact preview"));
        assert!(render_spec_view_with(&view, &SpecBodyMode::Full, Channel::Cli).contains(&format!("Body:\n{text}x\n")));
    }

    #[test]
    fn compact_outline_prefers_level_two_and_counts_markdown_bytes_through_descendants() {
        let first = "## Știri\r\n### Sub\r\n☀️\r\n";
        let view = NativeSpecView {
            body_md: format!("{}🙂more\n# Top\n{first}# Parent\n## Last\n{}", "a".repeat(399), "z".repeat(7168)),
            ..full_view()
        };
        let cli = render_spec_view(&view);
        for part in [
            "Milestones:",
            "Criteria:",
            "Linked tasks:",
            "Linked memory:",
            "2 sections; full body omitted",
            "  ## Last (7.0 KiB)",
            "cf4 spec get native-specs --section \"<heading>\" (or --full for all).",
        ] {
            assert!(cli.contains(part), "{part}: {cli}");
        }
        assert!(cli.contains(&format!("{}…\nBody (compact,", "a".repeat(399))));
        assert!(cli.contains(&format!("  ## Știri ({} B)\n", first.len())));
        for omitted in ["# Top", "### Sub", "# Parent", "zzzz", "spec_get", "🙂"] {
            assert!(!cli.contains(omitted), "{omitted}: {cli}");
        }
        let mcp = render_spec_view_with(&view, &SpecBodyMode::Compact, Channel::Mcp);
        assert!(mcp.contains("call `spec_get` with `section` (or `full: true` for all)"));
        assert!(!mcp.contains("--"));
    }

    #[test]
    fn only_atx_headings_outside_matching_code_fences_count() {
        let body = concat!(
            "   ````rust\r\n## code\n```\n## short\n~~~~\n## wrong\n```` extra\n## info\n   `````  \r\n",
            "   ###\tPublic ###\n   ~~~text\n## hidden\n    ~~~\n## still hidden\n~~~\n",
            "    # indented\n####### too deep\n#no space\n###### C#\n```\n## never closed"
        );
        let titles: Vec<_> = headings(body).iter().map(|h| (h.level, h.title)).collect();
        assert_eq!(titles, [(3, "Public"), (6, "C#")]);
        let view = NativeSpecView { body_md: format!("{}\n{body}", "x".repeat(6200)), ..full_view() };
        let shown = render_spec_view(&view);
        assert!(shown.contains("  ### Public (") && !shown.contains("###### C#"));
        let miss = render_spec_view_with(&view, &SpecBodyMode::Section("hidden".into()), Channel::Mcp);
        assert!(miss.contains("No body section matched \"hidden\".\nAvailable sections:\n  ### Public ("));
        assert!(miss.contains("  ###### C# ("), "miss should list all searchable heading levels: {miss}");
        assert!(!miss.contains("## hidden") && !miss.contains("xxx") && miss.contains("`full: true`"));
    }

    #[test]
    fn list_and_blockquote_fences_ignore_ghost_headings_and_keep_following_sections() {
        for (fence_open, fence_close) in [("~~~md", "~~~"), ("```md", "```")] {
            let pad = "x".repeat(6200);
            for (label, body) in [
                (
                    "list-ordered-quote",
                    format!(
                        "## Before\r\n- {fence_open}\r\n  ## Ghost\r\n  {fence_close}\r\n\r\n1. item\r\n   {fence_open}\r\n   ## OrderedGhost\r\n   {fence_close}\r\n> {fence_open}\r\n> ## QuoteGhost\r\n> {fence_close}\r\n\r\n## After\r\n{pad}\r\n"
                    ),
                ),
                (
                    "literal-quote-inside-list-fence",
                    format!(
                        "## Before\r\n- {fence_open}\r\n  > example\r\n  ## Ghost\r\n  {fence_close}\r\n\r\n## After\r\n{pad}\r\n"
                    ),
                ),
                (
                    "literal-quote-closer-inside-top-fence",
                    format!(
                        "## Before\r\n{fence_open}\r\n> {fence_close}\r\n## Ghost\r\n{fence_close}\r\n\r\n## After\r\n{pad}\r\n"
                    ),
                ),
                (
                    "tab-straddling-list-prefix",
                    format!(
                        "## Before\r\n- {fence_open}\r\n  ## Ghost\r\n\t{fence_close}\r\n\r\n## After\r\n{pad}\r\n"
                    ),
                ),
                (
                    "tab-straddling-continuation-fence",
                    format!(
                        "## Before\r\n- item\r\n\t{fence_open}\r\n  ## Ghost\r\n\t{fence_close}\r\n\r\n## After\r\n{pad}\r\n"
                    ),
                ),
            ] {
                let titles: Vec<_> = headings(&body).iter().map(|h| (h.level, h.title)).collect();
                assert_eq!(titles, [(2, "Before"), (2, "After")], "{label} ({fence_open})");
                let view = NativeSpecView { body_md: body, ..full_view() };
                for channel in [Channel::Cli, Channel::Mcp] {
                    let compact = render_spec_view_with(&view, &SpecBodyMode::Compact, channel);
                    assert!(
                        compact.contains("  ## Before (") && compact.contains("  ## After ("),
                        "{label}/{fence_open}/{channel:?}: {compact}"
                    );
                    assert!(!compact.contains("Ghost"), "{label}/{fence_open}/{channel:?}: {compact}");
                    let after = render_spec_view_with(&view, &SpecBodyMode::Section("After".into()), channel);
                    assert!(after.contains("## After\r\nxxxx"), "{label}/{fence_open}/{channel:?}: {after}");
                }
            }
        }
    }

    #[test]
    fn section_lookup_miss_lists_all_searchable_heading_levels() {
        let view = NativeSpecView {
            body_md: format!("# Auth\n## Plan\n### Recovery\nfix\n## Tests\n{}", "z".repeat(6200)),
            ..full_view()
        };
        let compact = render_spec_view(&view);
        assert!(compact.contains("  ## Plan (") && compact.contains("  ## Tests ("));
        assert!(!compact.contains("### Recovery"), "compact outline stays at H2: {compact}");
        let miss = render_spec_view_with(&view, &SpecBodyMode::Section("Recoverx".into()), Channel::Cli);
        assert!(miss.contains("No body section matched \"Recoverx\".\nAvailable sections:\n"));
        assert!(miss.contains("  # Auth (") && miss.contains("  ## Plan (") && miss.contains("  ### Recovery ("));
        assert!(miss.contains("  ## Tests ("), "{miss}");
    }

    #[test]
    fn sections_prefer_exact_titles_keep_duplicates_and_include_nested_matches_once() {
        let view = NativeSpecView {
            body_md: "# Before\n## Știri\nfirst\n### Știri\nchild\n## Știri extra\nmore\n# ȘTIRI\nlast\n# End\n".into(),
            ..full_view()
        };
        let section = |query: &str| render_spec_view_with(&view, &SpecBodyMode::Section(query.into()), Channel::Cli);
        let exact = section(" șTIRI ");
        assert!(
            exact.contains("Progress:")
                && exact.ends_with("Objective: Host-stored specs\n## Știri\nfirst\n### Știri\nchild\n# ȘTIRI\nlast\n"),
            "{exact}"
        );
        assert_eq!(exact.matches("child").count(), 1);
        let partial = section("Tir");
        assert!(partial.contains("## Știri extra\nmore"));
        assert_eq!(partial.matches("child").count(), 1);
        for omitted in ["# Before", "# End", "Milestones:", "Criteria:", "Linked tasks:", "Linked memory:"] {
            assert!(!partial.contains(omitted), "{partial}");
        }
    }

    #[test]
    fn a_body_without_headings_has_a_utf8_preview_or_a_miss_with_a_full_read_hint() {
        let prefix = "ț".repeat(767);
        let view = NativeSpecView { body_md: format!("{prefix}🌼{}", "tail".repeat(1600)), ..full_view() };
        let shown = render_spec_view(&view);
        assert!(shown.contains(&format!("{prefix}… (compact preview of ")));
        assert!(shown.contains("--full") && !shown.contains("tail"));
        let miss = render_spec_view_with(&view, &SpecBodyMode::Section("missing".into()), Channel::Mcp);
        assert!(miss.contains("(no headings in body)") && miss.contains("`full: true`") && !miss.contains('ț'));
    }

    #[test]
    fn each_memory_entry_says_once_whether_it_was_linked_came_from_a_linked_task_or_both() {
        let full = full_view();
        let entry = |handle: &str, kind, explicit_link, via_task_id: Option<&str>| SpecLinkedMemoryView {
            handle: handle.into(),
            kind,
            verdict: None,
            attempt: None,
            summary: None,
            explicit_link,
            via_task_id: via_task_id.map(str::to_owned),
            ..full.linked_memory[0].clone()
        };
        let view = NativeSpecView {
            linked_memory: vec![
                entry("M-1", MemoryKind::Finding, true, None),
                entry("M-2", MemoryKind::Decision, false, Some("T-1807")),
                entry("M-3", MemoryKind::Verification, true, Some("T-1807")),
                entry("M-4", MemoryKind::Decision, false, None),
            ],
            ..full
        };
        let shown = render_spec_view(&view);
        assert!(
            shown.ends_with(
                "Linked memory:\n  M-1  finding/test  (linked)\n  M-2  decision/test  (via T-1807)\n  \
                 M-3  verification/test  (linked, via T-1807)\n  M-4  decision/test\n"
            ),
            "{shown}"
        );
    }

    #[test]
    fn a_blind_view_shows_only_the_neutral_objective_and_criteria() {
        // Whatever reaches it, a blind view says nothing but its slug, title, objective and criteria.
        let view = NativeSpecView {
            blind_projected: true,
            body_md: format!("## Design\n{}", "private".repeat(1000)),
            ..full_view()
        };
        let shown = render_spec_view(&view);
        for channel in [Channel::Cli, Channel::Mcp] {
            for mode in [
                SpecBodyMode::Compact,
                SpecBodyMode::Full,
                SpecBodyMode::Section("Design".into()),
                SpecBodyMode::Section("miss".into()),
            ] {
                assert_eq!(render_spec_view_with(&view, &mode, channel), shown);
            }
        }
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
}
