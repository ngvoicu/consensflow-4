//! Single host-managed ConsensFlow Computer Use interface on the command line and over MCP
//! (`[BCU-09]`).
//!
//! `cf4 desktop …` (`args.rs`) and the single `desktop` MCP tool (`catalog.rs`) read what they
//! are given here into the same Protocol 25 `BoardCall::DesktopRun` / `BoardCall::DesktopStatus` /
//! `BoardCall::DesktopDone` variants with the same strict no-echo validation. Every refusal uses
//! fixed words and NEVER echoes untrusted input, unknown keys, handles, or `set-text` payloads.

use std::fmt::Write as _;

use cf_proto::{
    BoardCall, DesktopActionDisposition, DesktopErrorCode, DesktopLeaseSnapshot, DesktopLeaseState, DesktopNodeView,
    DesktopOp, DesktopReply, DesktopScrollDirection, DesktopTextMode,
};
use serde_json::{json, Map, Value};

use crate::catalog::CatalogError;

const MAX_APP_NAME_BYTES: usize = 256;
const MAX_HANDLE_BYTES: usize = 256;
const MAX_TEXT_BYTES: usize = 64 * 1024;

/// Every `cf4 desktop` subcommand, as named back in fixed-word CLI errors.
pub(crate) const DESKTOP_COMMANDS: &[&str] = &[
    "desktop list-apps",
    "desktop list-windows",
    "desktop inspect-window",
    "desktop invoke-control",
    "desktop set-text",
    "desktop scroll",
    "desktop status",
    "desktop done",
];

/// Concise `cf4 desktop` aliases, each with the subcommand it stands for.
const DESKTOP_ALIASES: &[(&str, &str)] = &[("inspect", "inspect-window"), ("invoke", "invoke-control")];

/// The `cf4 desktop` subcommand `word` names: the one an alias stands for, else `word` itself.
pub(crate) fn subcommand_of(word: &str) -> &str {
    DESKTOP_ALIASES.iter().find(|(alias, _)| *alias == word).map_or(word, |(_, command)| command)
}

/// Every MCP `desktop` `op` enum word (matching Protocol 25 camelCase).
const MCP_OPS: &[&str] =
    &["listApps", "listWindows", "inspectWindow", "invokeControl", "setText", "scroll", "status", "done"];

/// Every top-level field accepted by the MCP `desktop` tool schema.
const MCP_FIELDS: &[&str] =
    &["op", "app", "windowHandle", "maxDepth", "maxNodes", "elementHandle", "text", "mode", "direction", "amount"];

// ---------------------------------------------------------------------------------------------
// Shared no-echo validators (CLI and MCP).
// ---------------------------------------------------------------------------------------------

pub(crate) fn app_of(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_APP_NAME_BYTES || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("an app filter must be non-empty without control characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn handle_of(raw: &str, what: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_HANDLE_BYTES || trimmed.bytes().any(|b| b < 0x21 || b == 0x7f) {
        return Err(format!("{what} must be non-empty without spaces or control characters"));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn max_depth_of(raw: &str) -> Result<u8, String> {
    raw.trim()
        .parse::<u8>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "max-depth must be an integer between 1 and 255".to_owned())
}

pub(crate) fn max_nodes_of(raw: &str) -> Result<u16, String> {
    raw.trim()
        .parse::<u16>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "max-nodes must be an integer between 1 and 65535".to_owned())
}

pub(crate) fn text_mode_of(raw: &str) -> Result<DesktopTextMode, String> {
    DesktopTextMode::from_word(raw.trim()).ok_or_else(|| "a text mode must be replace or insert".to_owned())
}

pub(crate) fn direction_of(raw: &str) -> Result<DesktopScrollDirection, String> {
    DesktopScrollDirection::from_word(raw.trim())
        .ok_or_else(|| "a scroll direction must be up, down, left, or right".to_owned())
}

pub(crate) fn scroll_amount_of(raw: &str) -> Result<u32, String> {
    raw.trim()
        .parse::<u32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "scroll amount must be a positive integer".to_owned())
}

pub(crate) fn text_of(raw: &str) -> Result<String, String> {
    if raw.len() > MAX_TEXT_BYTES {
        return Err(format!("text exceeds maximum length of {MAX_TEXT_BYTES} bytes"));
    }
    Ok(raw.to_owned())
}

// ---------------------------------------------------------------------------------------------
// Single `desktop` MCP tool schema and strict no-echo decoder.
// ---------------------------------------------------------------------------------------------

/// The JSON schema for the single `desktop` MCP tool (`additionalProperties: false`).
pub(crate) fn tool_schema() -> Value {
    json!({
        "name": "desktop",
        "description": "Control this host's interactive desktop session through the single ConsensFlow Computer Use interface under the host desktop lease. Runs strictly on this host (never redirects remotely). Use op \"status\" to inspect lease state and \"done\" to release your hold cleanly.",
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "op": {
                    "type": "string",
                    "enum": MCP_OPS,
                    "description": "Desktop operation to run: listApps, listWindows, inspectWindow, invokeControl, setText, scroll, status, or done"
                },
                "app": {
                    "type": "string",
                    "description": "Optional application name filter (listWindows only)"
                },
                "windowHandle": {
                    "type": "string",
                    "description": "Opaque window handle returned by listWindows (required for inspectWindow)"
                },
                "maxDepth": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 255,
                    "description": "Optional maximum accessibility tree depth (inspectWindow only)"
                },
                "maxNodes": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": 65535,
                    "description": "Optional maximum accessibility nodes to return (inspectWindow only)"
                },
                "elementHandle": {
                    "type": "string",
                    "description": "Opaque control handle returned by inspectWindow (required for invokeControl, setText, and scroll)"
                },
                "text": {
                    "type": "string",
                    "description": "Text to enter into the control (required for setText)"
                },
                "mode": {
                    "type": "string",
                    "enum": ["replace", "insert"],
                    "description": "How setText applies text: replace (default) or insert"
                },
                "direction": {
                    "type": "string",
                    "enum": ["up", "down", "left", "right"],
                    "description": "Scroll direction: up, down, left, or right (required for scroll)"
                },
                "amount": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Optional positive scroll increment (scroll only)"
                }
            },
            "required": ["op"]
        }
    })
}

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

struct DesktopArgs<'a> {
    fields: &'a Map<String, Value>,
}

impl<'a> DesktopArgs<'a> {
    fn of(given: &'a Value) -> Result<Self, CatalogError> {
        let fields = match given {
            Value::Null => return Err(CatalogError::new(CatalogError::MISSING_ARGUMENT, "desktop needs op")),
            Value::Object(fields) => fields,
            other => {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!("desktop's arguments must be an object, not {}. Nothing was done.", type_of(other)),
                ));
            }
        };
        if fields.keys().any(|key| !MCP_FIELDS.contains(&key.as_str())) {
            return Err(CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                "desktop takes no field outside its schema: an unknown field was given. Nothing was done.",
            ));
        }
        Ok(Self { fields })
    }

    fn invalid(&self, key: &str, why: &str) -> CatalogError {
        CatalogError::new(CatalogError::INVALID_ARGUMENT, format!("desktop's {key}: {why}. Nothing was done."))
    }

    fn wrong_type(&self, key: &str, wanted: &str, given: &Value) -> CatalogError {
        let leave_out = if given.is_null() { " (leave it out for none)" } else { "" };
        self.invalid(key, &format!("must be {wanted}, not {}{leave_out}", type_of(given)))
    }

    fn missing(&self, key: &str) -> CatalogError {
        CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("desktop needs {key}"))
    }

    fn require_only(&self, op: &str, allowed: &[&str]) -> Result<(), CatalogError> {
        for key in self.fields.keys() {
            let k = key.as_str();
            if k != "op" && !allowed.contains(&k) {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!("desktop's {k} is not allowed for op {op}. Nothing was done."),
                ));
            }
        }
        Ok(())
    }

    fn opt_str(&self, key: &str) -> Result<Option<&'a str>, CatalogError> {
        match self.fields.get(key) {
            None => Ok(None),
            Some(Value::String(s)) => Ok(Some(s.as_str())),
            Some(other) => Err(self.wrong_type(key, "a string", other)),
        }
    }

    fn req_str(&self, key: &str) -> Result<&'a str, CatalogError> {
        self.opt_str(key)?.ok_or_else(|| self.missing(key))
    }

    fn opt_parsed<T>(&self, key: &str, parse: impl Fn(&str) -> Result<T, String>) -> Result<Option<T>, CatalogError> {
        self.opt_str(key)?.map(|s| parse(s).map_err(|why| self.invalid(key, &why))).transpose()
    }

    fn req_parsed<T>(&self, key: &str, parse: impl Fn(&str) -> Result<T, String>) -> Result<T, CatalogError> {
        let raw = self.req_str(key)?;
        parse(raw).map_err(|why| self.invalid(key, &why))
    }

    fn opt_u8(&self, key: &str) -> Result<Option<u8>, CatalogError> {
        match self.fields.get(key) {
            None => Ok(None),
            Some(Value::Null) => Err(self.wrong_type(key, "an integer between 1 and 255", &Value::Null)),
            Some(val) => {
                val.as_u64().and_then(|n| u8::try_from(n).ok()).filter(|n| *n > 0).map(Some).ok_or_else(|| {
                    if val.is_number() {
                        self.invalid(key, "must be an integer between 1 and 255")
                    } else {
                        self.wrong_type(key, "an integer between 1 and 255", val)
                    }
                })
            }
        }
    }

    fn opt_u16(&self, key: &str) -> Result<Option<u16>, CatalogError> {
        match self.fields.get(key) {
            None => Ok(None),
            Some(Value::Null) => Err(self.wrong_type(key, "an integer between 1 and 65535", &Value::Null)),
            Some(val) => {
                val.as_u64().and_then(|n| u16::try_from(n).ok()).filter(|n| *n > 0).map(Some).ok_or_else(|| {
                    if val.is_number() {
                        self.invalid(key, "must be an integer between 1 and 65535")
                    } else {
                        self.wrong_type(key, "an integer between 1 and 65535", val)
                    }
                })
            }
        }
    }

    fn opt_u32(&self, key: &str) -> Result<Option<u32>, CatalogError> {
        match self.fields.get(key) {
            None => Ok(None),
            Some(Value::Null) => Err(self.wrong_type(key, "a positive integer", &Value::Null)),
            Some(val) => {
                val.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0).map(Some).ok_or_else(|| {
                    if val.is_number() {
                        self.invalid(key, "must be a positive integer")
                    } else {
                        self.wrong_type(key, "a positive integer", val)
                    }
                })
            }
        }
    }
}

/// Strictly decodes MCP `desktop` tool arguments into `BoardCall::DesktopRun`,
/// `BoardCall::DesktopStatus`, or `BoardCall::DesktopDone`.
pub(crate) fn call_for(given: &Value) -> Result<BoardCall, CatalogError> {
    let args = DesktopArgs::of(given)?;
    let op_word = match args.fields.get("op") {
        None => return Err(args.missing("op")),
        Some(Value::String(s)) => s.as_str(),
        Some(other) => return Err(args.wrong_type("op", "a string", other)),
    };
    if !MCP_OPS.contains(&op_word) {
        return Err(args.invalid(
            "op",
            "must be one of listApps, listWindows, inspectWindow, invokeControl, setText, scroll, status, or done",
        ));
    }

    let allowed: &[&str] = match op_word {
        "listApps" | "status" | "done" => &[],
        "listWindows" => &["app"],
        "inspectWindow" => &["windowHandle", "maxDepth", "maxNodes"],
        "invokeControl" => &["elementHandle"],
        "setText" => &["elementHandle", "text", "mode"],
        "scroll" => &["elementHandle", "direction", "amount"],
        _ => unreachable!("checked against MCP_OPS"),
    };
    args.require_only(op_word, allowed)?;

    match op_word {
        "listApps" => Ok(BoardCall::DesktopRun { op: DesktopOp::ListApps }),
        "listWindows" => {
            Ok(BoardCall::DesktopRun { op: DesktopOp::ListWindows { app: args.opt_parsed("app", app_of)? } })
        }
        "inspectWindow" => Ok(BoardCall::DesktopRun {
            op: DesktopOp::InspectWindow {
                window_handle: args.req_parsed("windowHandle", |s| handle_of(s, "a window handle"))?,
                max_depth: args.opt_u8("maxDepth")?,
                max_nodes: args.opt_u16("maxNodes")?,
                root_handle: None,
                surface: None,
            },
        }),
        "invokeControl" => Ok(BoardCall::DesktopRun {
            op: DesktopOp::InvokeControl {
                element_handle: args.req_parsed("elementHandle", |s| handle_of(s, "an element handle"))?,
            },
        }),
        "setText" => Ok(BoardCall::DesktopRun {
            op: DesktopOp::SetText {
                element_handle: args.req_parsed("elementHandle", |s| handle_of(s, "an element handle"))?,
                text: args.req_parsed("text", text_of)?,
                mode: args.opt_parsed("mode", text_mode_of)?.unwrap_or_default(),
            },
        }),
        "scroll" => Ok(BoardCall::DesktopRun {
            op: DesktopOp::Scroll {
                element_handle: args.req_parsed("elementHandle", |s| handle_of(s, "an element handle"))?,
                direction: args.req_parsed("direction", direction_of)?,
                amount: args.opt_u32("amount")?,
            },
        }),
        "status" => Ok(BoardCall::DesktopStatus),
        "done" => Ok(BoardCall::DesktopDone),
        _ => unreachable!("checked against MCP_OPS"),
    }
}

// ---------------------------------------------------------------------------------------------
// Concise human-readable reply rendering (CLI and MCP).
// ---------------------------------------------------------------------------------------------

fn disposition_word(d: DesktopActionDisposition) -> &'static str {
    match d {
        DesktopActionDisposition::NotDelivered => "notDelivered",
        DesktopActionDisposition::DeliveredVerified => "deliveredVerified",
        DesktopActionDisposition::DeliveredUnverified => "deliveredUnverified",
        DesktopActionDisposition::Unknown => "unknown",
    }
}

fn error_code_word(code: DesktopErrorCode) -> &'static str {
    match code {
        DesktopErrorCode::Busy => "busy",
        DesktopErrorCode::Revoked => "revoked",
        DesktopErrorCode::NoSession => "noSession",
        DesktopErrorCode::Permission => "permission",
        DesktopErrorCode::Unsupported => "unsupported",
        DesktopErrorCode::StaleTarget => "staleTarget",
        DesktopErrorCode::Timeout => "timeout",
        DesktopErrorCode::Disconnected => "disconnected",
        DesktopErrorCode::CleanupPending => "cleanupPending",
        DesktopErrorCode::InvalidRequest => "invalidRequest",
    }
}

fn lease_state_word(state: DesktopLeaseState) -> &'static str {
    match state {
        DesktopLeaseState::Idle => "idle",
        DesktopLeaseState::Held => "held",
        DesktopLeaseState::Running => "running",
        DesktopLeaseState::Stopping => "stopping",
        DesktopLeaseState::CleanupFailed => "cleanupFailed",
        DesktopLeaseState::StoppedLatched => "stoppedLatched",
        DesktopLeaseState::ExternalBusy => "externalBusy",
    }
}

fn render_node(out: &mut String, node: &DesktopNodeView, depth: usize) {
    let indent = "  ".repeat(depth);
    let _ = write!(out, "{indent}- [{}] {}", node.role, node.handle);
    if !node.label.is_empty() {
        let _ = write!(out, " {:?}", node.label);
    }
    if !node.state.is_empty() {
        let _ = write!(out, " ({})", node.state.join(", "));
    }
    if !node.actions.is_empty() {
        let _ = write!(out, " actions=[{}]", node.actions.join(", "));
    }
    if let Some(val) = &node.value {
        let _ = write!(out, " value={val:?}");
    }
    let _ = writeln!(out);
    for child in &node.children {
        render_node(out, child, depth + 1);
    }
}

/// Renders a `BoardReply::DesktopRun { result }` concisely.
pub fn render_desktop_reply(result: &DesktopReply) -> String {
    let mut out = String::new();
    let status = if result.ok { "ok" } else { "failed" };
    let _ = write!(out, "{} [{status} · {}]", result.target_label, disposition_word(result.disposition));
    if let Some(code) = result.error_code {
        let _ = write!(out, " ({})", error_code_word(code));
    }
    let _ = writeln!(out);
    if !result.message.trim().is_empty() {
        let _ = writeln!(out, "{}", result.message.trim_end());
    }
    if !result.apps.is_empty() {
        let _ = writeln!(out, "Apps:");
        for app in &result.apps {
            let _ = write!(out, "  - {}  {}", app.handle, app.name);
            if let Some(bundle) = &app.bundle_or_exe {
                let _ = write!(out, " ({bundle})");
            }
            let _ = writeln!(out, " — {} window(s)", app.window_count);
        }
    }
    if !result.windows.is_empty() {
        let _ = writeln!(out, "Windows:");
        for win in &result.windows {
            let mut flags = Vec::new();
            if win.focused {
                flags.push("focused");
            }
            if win.minimized {
                flags.push("minimized");
            }
            let suffix = if flags.is_empty() { String::new() } else { format!(" [{}]", flags.join(", ")) };
            let _ = writeln!(out, "  - {}  {} — {:?}{suffix}", win.handle, win.app_name, win.title);
        }
    }
    if let Some(root) = &result.root {
        let _ = writeln!(out, "Tree:");
        render_node(&mut out, root, 1);
    }
    if result.truncated {
        match result.incomplete_reason.as_deref() {
            Some(reason) if !reason.trim().is_empty() => {
                let _ = writeln!(out, "Truncated: {reason}");
            }
            _ => {
                let _ = writeln!(out, "Truncated: tree output was bounded.");
            }
        }
    }
    out
}

/// The desktop a lease snapshot is about, in the host's words for a desktop target
/// (`<heading> · <host_label> · <session_label>`): the holder's host (`Local` when it has no label)
/// and session when one holds it; else the session alone, when the host named one; else `heading`.
fn lease_target_label(heading: &str, snapshot: &DesktopLeaseSnapshot) -> String {
    fn named(label: Option<&str>) -> Option<&str> {
        label.map(str::trim).filter(|label| !label.is_empty())
    }
    let host = snapshot.holder.as_ref().map(|holder| named(Some(&holder.host_label)).unwrap_or("Local"));
    let session = named(snapshot.holder.as_ref().and_then(|holder| holder.session_label.as_deref()))
        .or_else(|| named(snapshot.session_label.as_deref()));
    [Some(heading), host, session].into_iter().flatten().collect::<Vec<_>>().join(" · ")
}

/// Who holds or waits for the desktop: `<project> / @<member>`, with its task when it has one.
fn lease_party(project_slug: &str, member: &str, task_id: Option<&str>) -> String {
    let task = task_id.map(|task| format!(" ({task})")).unwrap_or_default();
    format!("{project_slug} / @{member}{task}")
}

/// Renders a `DesktopLeaseSnapshot` for `BoardReply::DesktopStatus` or `DesktopDone`. Clock-free:
/// the lease's expiry is said as a UTC time, never as time left.
pub fn render_desktop_lease(heading: &str, snapshot: &DesktopLeaseSnapshot) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{} [state={} · armed={} · epoch={} · rev={}]",
        lease_target_label(heading, snapshot),
        lease_state_word(snapshot.state),
        snapshot.armed,
        snapshot.controller_epoch,
        snapshot.state_revision,
    );
    if snapshot.stop_latched {
        let _ = write!(out, " [stopLatched]");
    }
    if snapshot.cleanup_pending {
        let _ = write!(out, " [cleanupPending]");
    }
    let _ = writeln!(out);
    if let Some(holder) = &snapshot.holder {
        let _ = write!(out, "Holder: {}", lease_party(&holder.project_slug, &holder.member, holder.task_id.as_deref()));
        if let Some(mode) = holder.action_mode.as_deref().map(str::trim).filter(|mode| !mode.is_empty()) {
            let _ = write!(out, " · mode {mode}");
        }
        if holder.expires_at_ms > 0 {
            let _ = write!(out, " · expires {}", cf_engine::history::utc_seconds(holder.expires_at_ms));
        }
        let _ = writeln!(out);
    }
    if !snapshot.queue.is_empty() {
        let _ = writeln!(out, "Queue: {} waiting", snapshot.queue.len());
        for waiter in &snapshot.queue {
            let _ =
                writeln!(out, "  - {}", lease_party(&waiter.project_slug, &waiter.member, waiter.task_id.as_deref()));
        }
    }
    if let Some(detail) = snapshot.detail.as_deref().filter(|d| !d.trim().is_empty()) {
        let _ = writeln!(out, "Detail: {detail}");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mcp_schema_is_strict_and_mentions_no_cli_flags() {
        let schema = tool_schema();
        assert_eq!(schema["name"], "desktop");
        assert_eq!(schema["inputSchema"]["type"], "object");
        assert_eq!(schema["inputSchema"]["additionalProperties"], false);
        assert_eq!(schema["inputSchema"]["required"], json!(["op"]));
        let props = schema["inputSchema"]["properties"].as_object().unwrap();
        assert_eq!(props.len(), MCP_FIELDS.len());
        for key in MCP_FIELDS {
            assert!(props.contains_key(*key), "missing schema field {key}");
        }
        let whole = schema.to_string();
        assert!(!whole.contains("cf4 "), "{whole}");
        assert!(!whole.contains("--"), "{whole}");
        assert!(!whole.contains("the person"), "{whole}");
    }

    #[test]
    fn mcp_decoder_maps_all_ops_cleanly_and_never_echoes() {
        assert_eq!(call_for(&json!({ "op": "listApps" })).unwrap(), BoardCall::DesktopRun { op: DesktopOp::ListApps });
        assert_eq!(
            call_for(&json!({ "op": "listWindows", "app": "Notes" })).unwrap(),
            BoardCall::DesktopRun { op: DesktopOp::ListWindows { app: Some("Notes".into()) } }
        );
        assert_eq!(
            call_for(&json!({ "op": "inspectWindow", "windowHandle": "win-1", "maxDepth": 4, "maxNodes": 200 }))
                .unwrap(),
            BoardCall::DesktopRun {
                op: DesktopOp::InspectWindow {
                    window_handle: "win-1".into(),
                    max_depth: Some(4),
                    max_nodes: Some(200),
                    root_handle: None,
                    surface: None,
                },
            }
        );
        assert_eq!(
            call_for(&json!({ "op": "invokeControl", "elementHandle": "el-1" })).unwrap(),
            BoardCall::DesktopRun { op: DesktopOp::InvokeControl { element_handle: "el-1".into() } }
        );
        assert_eq!(
            call_for(&json!({ "op": "setText", "elementHandle": "el-2", "text": "hello", "mode": "insert" })).unwrap(),
            BoardCall::DesktopRun {
                op: DesktopOp::SetText {
                    element_handle: "el-2".into(),
                    text: "hello".into(),
                    mode: DesktopTextMode::Insert,
                },
            }
        );
        assert_eq!(
            call_for(&json!({ "op": "scroll", "elementHandle": "el-3", "direction": "down", "amount": 5 })).unwrap(),
            BoardCall::DesktopRun {
                op: DesktopOp::Scroll {
                    element_handle: "el-3".into(),
                    direction: DesktopScrollDirection::Down,
                    amount: Some(5),
                },
            }
        );
        assert_eq!(call_for(&json!({ "op": "status" })).unwrap(), BoardCall::DesktopStatus);
        assert_eq!(call_for(&json!({ "op": "done" })).unwrap(), BoardCall::DesktopDone);

        const CANARY: &str = "SECRET_CANARY_DESKTOP_91";
        for bad in [
            json!({ "op": CANARY }),
            json!({ "op": "listApps", "UNKNOWN_KEY": CANARY }),
            json!({ "op": "setText", "elementHandle": format!("bad {CANARY}"), "text": CANARY }),
            json!({ "op": "status", "app": CANARY }),
            json!({ "op": "scroll", "elementHandle": "el-1", "direction": CANARY }),
        ] {
            let err = call_for(&bad).unwrap_err();
            assert!(!err.message.contains(CANARY), "leaked canary for {bad}: {}", err.message);
        }
    }

    #[test]
    fn aliases_stand_for_canonical_subcommands_only() {
        assert_eq!(subcommand_of("inspect"), "inspect-window");
        assert_eq!(subcommand_of("invoke"), "invoke-control");
        assert_eq!(subcommand_of("status"), "status");
        assert_eq!(subcommand_of("SECRET_CANARY"), "SECRET_CANARY");
        for (alias, command) in DESKTOP_ALIASES {
            assert!(DESKTOP_COMMANDS.contains(&format!("desktop {command}").as_str()), "{alias} -> {command}");
            assert!(!DESKTOP_COMMANDS.contains(&format!("desktop {alias}").as_str()), "{alias} is no subcommand");
        }
        assert_eq!(DESKTOP_COMMANDS.len(), 8);
    }

    fn holder(host_label: &str, session_label: Option<&str>) -> cf_proto::DesktopLeaseHolder {
        cf_proto::DesktopLeaseHolder {
            host_id: "HOST_ID_CANARY".to_owned(),
            host_label: host_label.to_owned(),
            session_label: session_label.map(str::to_owned),
            project_id: 987_654,
            project_slug: "demo".to_owned(),
            member: "w1".to_owned(),
            task_id: Some("T-12".to_owned()),
            action_mode: Some("semantic".to_owned()),
            acquired_at_ms: 1_000,
            // 2026-12-18 07:00:05 UTC.
            expires_at_ms: 1_797_577_205_000,
        }
    }

    fn snapshot(holder: Option<cf_proto::DesktopLeaseHolder>, session_label: Option<&str>) -> DesktopLeaseSnapshot {
        DesktopLeaseSnapshot {
            host_id: "HOST_ID_CANARY".to_owned(),
            boot_id: "BOOT_ID_CANARY".to_owned(),
            controller_epoch: 3,
            state_revision: 17,
            state: DesktopLeaseState::Running,
            armed: true,
            session_label: session_label.map(str::to_owned),
            holder,
            ..DesktopLeaseSnapshot::default()
        }
    }

    /// `[BCU-09]`: a lease is said with its target as the host words one (`Desktop · <host> ·
    /// <session>`), its holder's mode and expiry, and each member waiting; never the host's or
    /// boot's ids, nor a project's number.
    #[test]
    fn lease_rendering_names_its_target_holder_mode_expiry_and_queue_and_no_ids() {
        let held = snapshot(Some(holder("Studio", Some("Aqua"))), Some("Aqua"));
        let mut queued = held.clone();
        queued.queue = vec![
            cf_proto::DesktopLeaseWaiter {
                project_id: 987_655,
                project_slug: "demo".to_owned(),
                member: "w2".to_owned(),
                task_id: Some("T-13".to_owned()),
                queued_at_ms: 2_000,
            },
            cf_proto::DesktopLeaseWaiter {
                project_id: 987_656,
                project_slug: "other".to_owned(),
                member: "fe1".to_owned(),
                task_id: None,
                queued_at_ms: 3_000,
            },
        ];
        assert_eq!(
            render_desktop_lease("Desktop", &queued),
            "Desktop · Studio · Aqua [state=running · armed=true · epoch=3 · rev=17]\n\
             Holder: demo / @w1 (T-12) · mode semantic · expires 2026-12-18 07:00:05 UTC\n\
             Queue: 2 waiting\n  - demo / @w2 (T-13)\n  - other / @fe1\n"
        );

        let first_line = |heading: &str, snap: &DesktopLeaseSnapshot| {
            render_desktop_lease(heading, snap).lines().next().unwrap().split(" [").next().unwrap().to_owned()
        };
        // The holder's session, else the host's; a holder's host with no label is the host's `Local`.
        assert_eq!(
            first_line("Desktop", &snapshot(Some(holder("Studio", None)), Some("Aqua"))),
            "Desktop · Studio · Aqua"
        );
        assert_eq!(first_line("Desktop", &snapshot(Some(holder("Studio", None)), None)), "Desktop · Studio");
        assert_eq!(
            first_line("Desktop released", &snapshot(Some(holder("  ", None)), None)),
            "Desktop released · Local"
        );
        // No holder: the session alone when the host named one, else the heading alone.
        assert_eq!(first_line("Desktop", &snapshot(None, Some("Aqua"))), "Desktop · Aqua");
        assert_eq!(first_line("Desktop released", &snapshot(None, None)), "Desktop released");

        // No mode, no expiry, nothing waiting: none said.
        let mut bare = holder("Studio", None);
        (bare.action_mode, bare.expires_at_ms, bare.task_id) = (None, 0, None);
        let rendered = render_desktop_lease("Desktop", &snapshot(Some(bare), None));
        assert!(rendered.contains("Holder: demo / @w1\n"), "{rendered}");

        for rendered in
            [render_desktop_lease("Desktop", &queued), render_desktop_lease("Desktop", &snapshot(None, None))]
        {
            for id in ["HOST_ID_CANARY", "BOOT_ID_CANARY", "987654", "987655", "987656"] {
                assert!(!rendered.contains(id), "{id} shown: {rendered}");
            }
        }
    }
}
