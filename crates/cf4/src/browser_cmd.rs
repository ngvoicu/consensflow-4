//! Single host-managed ConsensFlow Browser interface on the command line and over MCP (`BCU-08`).
//!
//! `cf4 browser …` and the single `browser` MCP tool read what they
//! are given here into the same Protocol 24 `BoardCall::BrowserRun` / `BoardCall::BrowserDiagnose`
//! variants with the same strict validation. Every refusal uses fixed words and NEVER echoes
//! untrusted input, unknown keys, URLs, or `fill` values.

use std::fmt::Write as _;
use std::path::Path;

use base64::Engine as _;
use cf_host::browser::sanitize::{validate_login_request_url, MAX_LOGIN_REASON_CHARS, MAX_LOGIN_URL_BYTES};
use cf_proto::capabilities::{MAX_BROWSER_SCROLL_PIXELS, MAX_BROWSER_UPLOAD_FILES};
use cf_proto::{
    BoardCall, BrowserAction, BrowserActionResult, BrowserDiagnosticKind, BrowserDiagnosticResult, BrowserFillField,
    BrowserFillFieldStatus, BrowserScrollDirection, BrowserTarget,
};
use serde_json::{json, Map, Value};

use crate::args::Command;
use crate::catalog::CatalogError;
use crate::command_line::{no_more_private, one, Line, Shape, TextSource};
use crate::tool_args::type_of;

/// Maximum accepted URL length (matching `cf-host`'s `sanitize::MAX_URL_BYTES`).
const MAX_URL_BYTES: usize = 4096;
/// Maximum accepted tab reference length.
const MAX_TAB_REF_BYTES: usize = 64;
/// Maximum accepted wait text length.
const MAX_WAIT_TEXT_BYTES: usize = 1024;
/// Maximum accepted CSS selector length.
const MAX_SELECTOR_BYTES: usize = 512;

/// Every `cf4 browser` subcommand, as named back in fixed-word CLI errors.
pub(crate) const BROWSER_COMMANDS: &[&str] = &[
    "browser open",
    "browser inspect",
    "browser screenshot",
    "browser click",
    "browser hover",
    "browser scroll",
    "browser fill",
    "browser fill-fields",
    "browser upload",
    "browser download",
    "browser press",
    "browser wait",
    "browser select-tab",
    "browser close-tab",
    "browser close-session",
    "browser request-login",
    "browser diagnose",
];

/// Every MCP `browser` action enum word (matching Protocol 25+ camelCase).
const MCP_ACTIONS: &[&str] = &[
    "open",
    "inspect",
    "screenshot",
    "click",
    "hover",
    "scroll",
    "fill",
    "fillFields",
    "upload",
    "download",
    "press",
    "wait",
    "selectTab",
    "closeTab",
    "closeSession",
    "requestLogin",
    "diagnose",
];

/// Every top-level field accepted by the MCP `browser` tool schema.
const MCP_FIELDS: &[&str] = &[
    "action",
    "target",
    "url",
    "viewport",
    "colorScheme",
    "fullPage",
    "elementRef",
    "direction",
    "amount",
    "value",
    "fields",
    "paths",
    "key",
    "text",
    "selector",
    "timeoutMs",
    "tabRef",
    "reason",
    "diagnosticKind",
];

// ---------------------------------------------------------------------------------------------
// Shared no-echo validators (CLI and MCP).
// ---------------------------------------------------------------------------------------------

pub(crate) fn target_of(raw: &str) -> Result<BrowserTarget, String> {
    match raw.trim() {
        "isolated" => Ok(BrowserTarget::Isolated),
        "authenticated" => Ok(BrowserTarget::Authenticated),
        _ => Err("a browser target is isolated or authenticated".to_owned()),
    }
}

pub(crate) fn url_of(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("URL must not be empty".to_owned());
    }
    if trimmed.len() > MAX_URL_BYTES {
        return Err(format!("URL exceeds maximum length of {MAX_URL_BYTES} bytes"));
    }
    if trimmed.bytes().any(|b| b < 0x21 || b == 0x7f) {
        return Err("URL must not contain whitespace or control characters".to_owned());
    }
    let authority = http_authority_of(trimmed).ok_or("only http:// and https:// URLs are allowed")?;
    let host_part = authority.rsplit('@').next().unwrap_or("");
    if host_part.is_empty() || host_part == ":" || host_part.starts_with(':') {
        return Err("URL must include a non-empty host".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// The authority (`[user@]host[:port]`) of an `http://` or `https://` URL; `None` for any other.
fn http_authority_of(url: &str) -> Option<&str> {
    let scheme_len = ["http://", "https://"]
        .into_iter()
        .find(|scheme| url.get(..scheme.len()).is_some_and(|head| head.eq_ignore_ascii_case(scheme)))?
        .len();
    url[scheme_len..].split(['/', '?', '#']).next()
}

/// The page an owner signs in on for `request-login`: exactly what the host takes for a sign-in
/// handover (`validate_login_request_url`), refused here in fixed words so nothing given is said
/// back.
pub(crate) fn login_url_of(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("a sign-in URL must not be empty".to_owned());
    }
    if trimmed.len() > MAX_LOGIN_URL_BYTES {
        return Err(format!("a sign-in URL exceeds maximum length of {MAX_LOGIN_URL_BYTES} bytes"));
    }
    if trimmed.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("a sign-in URL must not contain whitespace or control characters".to_owned());
    }
    let authority = http_authority_of(trimmed).ok_or("only http:// and https:// URLs are allowed")?;
    if authority.contains('@') {
        return Err("a sign-in URL must not carry credentials (no user@ before the host)".to_owned());
    }
    validate_login_request_url(trimmed)
        .map(|(url, _origin)| url)
        .map_err(|_| "a sign-in URL needs a valid host, and a port from 1 to 65535 if it names one".to_owned())
}

/// Why the owner's sign-in is needed, as `request-login` sends it: plain text on one line.
pub(crate) fn login_reason_of(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return Err("a sign-in reason must be non-empty plain text on one line, without control characters".to_owned());
    }
    if trimmed.chars().count() > MAX_LOGIN_REASON_CHARS {
        return Err(format!("a sign-in reason must be at most {MAX_LOGIN_REASON_CHARS} characters"));
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn viewport_of(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim().to_ascii_lowercase();
    if matches!(trimmed.as_str(), "desktop" | "tablet" | "mobile") {
        return Ok(trimmed);
    }
    let valid_dimensions = trimmed.split_once('x').and_then(|(w, h)| {
        let digits = |s: &str| (3..=4).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit());
        if !digits(w) || !digits(h) {
            return None;
        }
        let width: u32 = w.parse().ok()?;
        let height: u32 = h.parse().ok()?;
        ((240..=3840).contains(&width) && (240..=2160).contains(&height)).then(|| format!("{width}x{height}"))
    });
    valid_dimensions
        .ok_or_else(|| "a viewport must be desktop, tablet, mobile, or <W>x<H> (240x240 to 3840x2160)".to_owned())
}

pub(crate) fn color_scheme_of(raw: &str) -> Result<String, String> {
    match raw.trim() {
        "light" => Ok("light".to_owned()),
        "dark" => Ok("dark".to_owned()),
        _ => Err("a color scheme must be light or dark".to_owned()),
    }
}

pub(crate) fn element_ref_of(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    cf_proto::capabilities::validate_browser_element_ref(trimmed)?;
    Ok(trimmed.to_owned())
}

/// Strictly decodes a JSON array of `{ elementRef, value }` entries for `fillFields` without
/// echoing any raw field key, ref, or value. When `allow_snake_alias` is true (CLI JSON input),
/// accepts `element_ref` as an alias for `elementRef` (never both on the same object).
fn parse_fill_fields_value(raw: &Value, allow_snake_alias: bool) -> Result<Vec<BrowserFillField>, String> {
    let items = raw.as_array().ok_or_else(|| {
        "fields must be a JSON array of { \"elementRef\": \"...\", \"value\": \"...\" } objects".to_owned()
    })?;
    if items.is_empty() {
        return Err("fillFields requires at least 1 field".to_owned());
    }
    if items.len() > cf_proto::capabilities::MAX_BROWSER_FILL_FIELDS {
        return Err(format!(
            "fillFields accepts at most {} fields per call",
            cf_proto::capabilities::MAX_BROWSER_FILL_FIELDS
        ));
    }
    let mut fields = Vec::with_capacity(items.len());
    for (idx, item) in items.iter().enumerate() {
        let obj = item.as_object().ok_or_else(|| format!("field[{idx}] must be an object"))?;
        let mut ref_val: Option<&str> = None;
        let mut value_val: Option<&str> = None;
        for (k, v) in obj {
            match k.as_str() {
                "elementRef" => {
                    if ref_val.is_some() {
                        return Err(format!("field[{idx}]: pass elementRef once, not both elementRef and element_ref"));
                    }
                    let s = v.as_str().ok_or_else(|| format!("field[{idx}].elementRef must be a string"))?;
                    ref_val = Some(s);
                }
                "element_ref" if allow_snake_alias => {
                    if ref_val.is_some() {
                        return Err(format!("field[{idx}]: pass elementRef once, not both elementRef and element_ref"));
                    }
                    let s = v.as_str().ok_or_else(|| format!("field[{idx}].element_ref must be a string"))?;
                    ref_val = Some(s);
                }
                "value" => {
                    let s = v.as_str().ok_or_else(|| format!("field[{idx}].value must be a string"))?;
                    value_val = Some(s);
                }
                _ => {
                    return Err(format!("field[{idx}] contains an unknown property"));
                }
            }
        }
        let raw_ref = ref_val.ok_or_else(|| format!("field[{idx}] is missing elementRef"))?;
        let value = value_val.ok_or_else(|| format!("field[{idx}] is missing value"))?;
        let element_ref = element_ref_of(raw_ref).map_err(|why| format!("field[{idx}]: {why}"))?;
        fields.push(BrowserFillField { element_ref, value: value.to_owned() });
    }
    cf_proto::capabilities::validate_browser_fill_fields(&fields)?;
    Ok(fields)
}

/// Strictly parses CLI `--fields` / `--file` JSON for `cf4 browser fill-fields` without echoing
/// untrusted input (`elementRef` canonical, `element_ref` accepted as alias).
pub(crate) fn cli_fill_fields_of(raw_json: &str) -> Result<Vec<BrowserFillField>, String> {
    let parsed: Value = serde_json::from_str(raw_json).map_err(|_| {
        "fields must be a valid JSON array of { \"elementRef\": \"...\", \"value\": \"...\" } objects".to_owned()
    })?;
    parse_fill_fields_value(&parsed, true)
}

pub(crate) fn scroll_direction_of(raw: &str) -> Result<BrowserScrollDirection, String> {
    BrowserScrollDirection::from_word(raw.trim())
        .ok_or_else(|| "a scroll direction is up, down, left, or right".to_owned())
}

pub(crate) fn scroll_amount_of(raw: &str) -> Result<u32, String> {
    // What is not a number is as far out of range as 0.
    let amount = raw.trim().parse().unwrap_or(0);
    cf_proto::capabilities::validate_browser_scroll_amount(amount).map(|()| amount)
}

/// Upload paths as written on the command line, made whole from the folder `cf4` runs in.
pub(crate) fn cli_upload_paths_of(raw: &[String], cwd: &Path) -> Result<Vec<String>, String> {
    if raw.iter().any(String::is_empty) {
        return Err("an upload path must not be empty".to_owned());
    }
    let paths: Vec<String> = raw.iter().map(|path| cwd.join(path).to_string_lossy().into_owned()).collect();
    cf_proto::capabilities::validate_browser_upload_paths(&paths)?;
    Ok(paths)
}

pub(crate) fn tab_ref_of(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_TAB_REF_BYTES || trimmed.bytes().any(|b| b < 0x21 || b == 0x7f) {
        return Err("a tab reference must be non-empty without spaces or control characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

/// The key `press` sends, validated via the shared `cf_proto` chord validator (`m-5820`) so CLI,
/// MCP, and host enforce identical modifier-only chord rules (including rejecting `Shift+Shift`).
pub(crate) fn key_of(raw: &str) -> Result<String, String> {
    cf_proto::capabilities::canonicalize_browser_press_key(raw)
}

pub(crate) fn wait_text_of(raw: &str) -> Result<String, String> {
    if raw.trim().is_empty() || raw.len() > MAX_WAIT_TEXT_BYTES || raw.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("wait text must be non-empty without control characters".to_owned());
    }
    Ok(raw.to_owned())
}

pub(crate) fn selector_of(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > MAX_SELECTOR_BYTES || trimmed.bytes().any(|b| b < 0x20 || b == 0x7f) {
        return Err("a CSS selector must be non-empty without control characters".to_owned());
    }
    Ok(trimmed.to_owned())
}

pub(crate) fn timeout_ms_of(raw: &str) -> Result<u32, String> {
    raw.trim()
        .parse::<u32>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| "a timeout must be a positive integer in milliseconds".to_owned())
}

pub(crate) fn cli_diagnostic_kind_of(raw: &str) -> Result<BrowserDiagnosticKind, String> {
    match raw.trim() {
        "lighthouse" => Ok(BrowserDiagnosticKind::LighthousePerformanceSeo),
        "trace-metrics" => Ok(BrowserDiagnosticKind::InternalTraceMetrics),
        _ => Err("a browser diagnostic kind is lighthouse or trace-metrics".to_owned()),
    }
}

fn mcp_diagnostic_kind_of(raw: &str) -> Result<BrowserDiagnosticKind, String> {
    match raw.trim() {
        "lighthousePerformanceSeo" => Ok(BrowserDiagnosticKind::LighthousePerformanceSeo),
        "internalTraceMetrics" => Ok(BrowserDiagnosticKind::InternalTraceMetrics),
        _ => Err("must be lighthousePerformanceSeo or internalTraceMetrics".to_owned()),
    }
}

// ---------------------------------------------------------------------------------------------
// Single `browser` MCP tool schema and strict no-echo decoder.
// ---------------------------------------------------------------------------------------------

/// The JSON schema for the single `browser` MCP tool (`additionalProperties: false`).
pub(crate) fn tool_schema() -> Value {
    json!({
        "name": "browser",
        "description": "Control the host-managed ConsensFlow browser or run allowlisted browser diagnostics. Use it instead of your harness's own browser tools. Uses an isolated browser by default (`target: \"isolated\"`); pass `target: \"authenticated\"` only for owner-signed-in persistent sessions (actions only; diagnostics always use `isolated`), where you see and control only the tabs you opened. When an authenticated site needs the owner to sign in, call `requestLogin` with `url` and `reason`: it asks the owner to sign in in the CF4 browser and returns at once, and a board note follows when sign-in completes, is dismissed, or expires (then verify the intended page is accessible via `open` and `inspect` before reporting success). `press` sends navigation and page-level keys (Escape, Tab, Arrow keys, Home, End, PageUp, PageDown) without a control target; an activating key (Enter, NumpadEnter, or Space sent as key \" \") needs a verified focus target: pass `elementRef` from `inspect`, or keep focus unchanged on the control you last inspected. Otherwise `press` refuses without sending the key and asks you to run `inspect`. Never runs arbitrary scripts.",
        "inputSchema": {
            "type": "object",
            "additionalProperties": false,
            "properties": {
                "action": {
                    "type": "string",
                    "enum": MCP_ACTIONS,
                    "description": "Browser operation to run. inspect lists the page's controls and, on the isolated browser, its text; screenshot returns a picture with password and other sensitive fields covered; upload gives local files to a file input or to the button that opens a file chooser; download clicks an element and saves the file it downloads on this host"
                },
                "target": {
                    "type": "string",
                    "enum": ["isolated", "authenticated"],
                    "description": "Browser session target (default \"isolated\"). \"authenticated\" reuses the host's owner-signed-in CF4 browser session (not allowed for diagnose or fillFields; requestLogin always uses it)"
                },
                "url": {
                    "type": "string",
                    "description": "http:// or https:// URL (required for open and requestLogin; optional for diagnose, defaulting to the active isolated tab URL). For requestLogin: the page to sign in on, without credentials, at most 2048 bytes"
                },
                "viewport": {
                    "type": "string",
                    "description": "Optional viewport preset or dimensions for open: \"desktop\", \"tablet\", \"mobile\", or \"<W>x<H>\" (e.g. \"1280x720\")"
                },
                "colorScheme": {
                    "type": "string",
                    "enum": ["light", "dark"],
                    "description": "Optional color scheme emulation for open: \"light\" or \"dark\""
                },
                "fullPage": {
                    "type": "boolean",
                    "description": "Capture the whole page instead of what is in view (screenshot action only). A long page is scaled down, so scroll and capture again to read details"
                },
                "elementRef": {
                    "type": "string",
                    "description": "Element reference returned by inspect (required for click, hover, fill, upload, and download). Optional for scroll: the element to scroll over, when it is not the page itself. Optional for press: the control an activating key (Enter, NumpadEnter, or Space as \" \") acts on; leave it out to act on unchanged focus from your last inspect"
                },
                "direction": {
                    "type": "string",
                    "enum": BrowserScrollDirection::ALL.map(BrowserScrollDirection::word),
                    "description": "Which way to scroll (required for scroll)"
                },
                "amount": {
                    "type": "integer",
                    "minimum": 1,
                    "maximum": MAX_BROWSER_SCROLL_PIXELS,
                    "description": "Optional scroll distance in pixels (scroll action only; most of one screen by default)"
                },
                "value": {
                    "type": "string",
                    "description": "Text value to enter into the element (required for fill)"
                },
                "paths": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": MAX_BROWSER_UPLOAD_FILES,
                    "items": { "type": "string" },
                    "description": "Absolute paths of the local files to give to the page (required for upload)"
                },
                "fields": {
                    "type": "array",
                    "minItems": 1,
                    "maxItems": 16,
                    "items": {
                        "type": "object",
                        "additionalProperties": false,
                        "properties": {
                            "elementRef": {
                                "type": "string",
                                "description": "Fillable element reference returned by inspect"
                            },
                            "value": {
                                "type": "string",
                                "description": "Text value to enter into the element"
                            }
                        },
                        "required": ["elementRef", "value"]
                    },
                    "description": "Ordered list of 1 to 16 unique fields to fill in one batch (required for fillFields; isolated target only; total UTF-8 value bytes at most 16384; pre-validated before mutating any field)"
                },
                "key": {
                    "type": "string",
                    "description": "Keyboard key name to press (required for press), such as \"Escape\", \"Tab\", \"ArrowDown\", or \"Enter\"; a single space \" \" presses Space. A chord may hold only Shift, Control, Alt, Meta, or ControlOrMeta before its last key, joined by + (e.g. \"Shift+Tab\"). Navigation and page-level keys need no control target. Activating keys (Enter, NumpadEnter, \" \") need elementRef or unchanged focus on the control you last inspected, or press refuses and asks you to run inspect"
                },
                "text": {
                    "type": "string",
                    "description": "Optional visible text to wait for (wait action only)"
                },
                "selector": {
                    "type": "string",
                    "description": "Optional CSS selector to wait for (wait action only)"
                },
                "timeoutMs": {
                    "type": "integer",
                    "minimum": 1,
                    "description": "Optional wait timeout in milliseconds (positive integer; wait action only)"
                },
                "tabRef": {
                    "type": "string",
                    "description": "Tab reference returned by open or inspect (required for selectTab and closeTab)"
                },
                "reason": {
                    "type": "string",
                    "description": "Why the owner's sign-in is needed: plain text on one line, at most 200 characters (required for requestLogin)"
                },
                "diagnosticKind": {
                    "type": "string",
                    "enum": ["lighthousePerformanceSeo", "internalTraceMetrics"],
                    "description": "Allowlisted diagnostic to run (required for diagnose): \"lighthousePerformanceSeo\" or \"internalTraceMetrics\""
                }
            },
            "required": ["action"]
        }
    })
}

fn positive_u32(value: &Value) -> Option<u32> {
    value.as_u64().and_then(|n| u32::try_from(n).ok()).filter(|n| *n > 0)
}

/// Strict no-echo reader for the `browser` MCP tool arguments.
struct BrowserArgs<'a> {
    fields: &'a Map<String, Value>,
}

impl<'a> BrowserArgs<'a> {
    fn of(given: &'a Value) -> Result<Self, CatalogError> {
        let fields = match given {
            Value::Null => return Err(CatalogError::new(CatalogError::MISSING_ARGUMENT, "browser needs action")),
            Value::Object(fields) => fields,
            other => {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!("browser's arguments must be an object, not {}. Nothing was done.", type_of(other)),
                ));
            }
        };
        if fields.keys().any(|key| !MCP_FIELDS.contains(&key.as_str())) {
            return Err(CatalogError::new(
                CatalogError::INVALID_ARGUMENT,
                "browser takes no field outside its schema: an unknown field was given. Nothing was done.",
            ));
        }
        Ok(Self { fields })
    }

    fn invalid(&self, key: &str, why: &str) -> CatalogError {
        CatalogError::new(CatalogError::INVALID_ARGUMENT, format!("browser's {key}: {why}. Nothing was done."))
    }

    fn wrong_type(&self, key: &str, wanted: &str, given: &Value) -> CatalogError {
        let leave_out = if given.is_null() { " (leave it out for none)" } else { "" };
        self.invalid(key, &format!("must be {wanted}, not {}{leave_out}", type_of(given)))
    }

    fn missing(&self, key: &str) -> CatalogError {
        CatalogError::new(CatalogError::MISSING_ARGUMENT, format!("browser needs {key}"))
    }

    fn require_only(&self, action: &str, allowed: &[&str]) -> Result<(), CatalogError> {
        for key in self.fields.keys() {
            let k = key.as_str();
            if k != "action" && k != "target" && !allowed.contains(&k) {
                return Err(CatalogError::new(
                    CatalogError::INVALID_ARGUMENT,
                    format!("browser's {k} is not allowed for action {action}. Nothing was done."),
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

    fn flag(&self, key: &str) -> Result<bool, CatalogError> {
        match self.fields.get(key) {
            None => Ok(false),
            Some(Value::Bool(on)) => Ok(*on),
            Some(other) => Err(self.wrong_type(key, "a boolean", other)),
        }
    }

    fn upload_paths(&self) -> Result<Vec<String>, CatalogError> {
        let given = self.fields.get("paths").ok_or_else(|| self.missing("paths"))?;
        let paths: Option<Vec<String>> =
            given.as_array().and_then(|items| items.iter().map(|item| item.as_str().map(str::to_owned)).collect());
        let paths = paths.ok_or_else(|| self.invalid("paths", "must be an array of strings"))?;
        cf_proto::capabilities::validate_browser_upload_paths(&paths).map_err(|why| self.invalid("paths", &why))?;
        Ok(paths)
    }

    fn opt_positive_u32(&self, key: &str) -> Result<Option<u32>, CatalogError> {
        match self.fields.get(key) {
            None => Ok(None),
            Some(Value::Null) => Err(self.wrong_type(key, "a positive integer", &Value::Null)),
            Some(val) => positive_u32(val).map(Some).ok_or_else(|| {
                if val.is_number() {
                    self.invalid(key, "must be a positive integer")
                } else {
                    self.wrong_type(key, "a positive integer", val)
                }
            }),
        }
    }
}

/// Strictly decodes MCP `browser` tool arguments into `BoardCall::BrowserRun` or
/// `BoardCall::BrowserDiagnose`. Caller has already verified role & `browser_use` gating.
pub(crate) fn call_for(given: &Value) -> Result<BoardCall, CatalogError> {
    let args = BrowserArgs::of(given)?;
    let action_word = match args.fields.get("action") {
        None => return Err(args.missing("action")),
        Some(Value::String(s)) => s.as_str(),
        Some(other) => return Err(args.wrong_type("action", "a string", other)),
    };
    if !MCP_ACTIONS.contains(&action_word) {
        return Err(args.invalid("action", &format!("must be one of {}", MCP_ACTIONS.join(", "))));
    }

    let allowed: &[&str] = match action_word {
        "open" => &["url", "viewport", "colorScheme"],
        "inspect" | "closeSession" => &[],
        "screenshot" => &["fullPage"],
        "click" | "hover" | "download" => &["elementRef"],
        "scroll" => &["direction", "amount", "elementRef"],
        "upload" => &["elementRef", "paths"],
        "fill" => &["elementRef", "value"],
        "fillFields" => &["fields"],
        "press" => &["key", "elementRef"],
        "wait" => &["text", "selector", "timeoutMs"],
        "selectTab" | "closeTab" => &["tabRef"],
        "requestLogin" => &["url", "reason"],
        "diagnose" => &["diagnosticKind", "url"],
        _ => unreachable!("checked against MCP_ACTIONS"),
    };
    args.require_only(action_word, allowed)?;

    let given_target = args.opt_parsed("target", target_of)?;
    let target = given_target.unwrap_or(BrowserTarget::Isolated);

    match action_word {
        "open" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::Open {
                url: args.req_parsed("url", url_of)?,
                viewport: args.opt_parsed("viewport", viewport_of)?,
                color_scheme: args.opt_parsed("colorScheme", color_scheme_of)?,
            },
        }),
        "inspect" => Ok(BoardCall::BrowserRun { target, action: BrowserAction::Inspect }),
        "screenshot" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::Screenshot { full_page: args.flag("fullPage")? },
        }),
        "click" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::Click { element_ref: args.req_parsed("elementRef", element_ref_of)? },
        }),
        "hover" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::Hover { element_ref: args.req_parsed("elementRef", element_ref_of)? },
        }),
        "scroll" => {
            let amount = args.opt_positive_u32("amount")?;
            amount
                .map_or(Ok(()), cf_proto::capabilities::validate_browser_scroll_amount)
                .map_err(|why| args.invalid("amount", &why))?;
            Ok(BoardCall::BrowserRun {
                target,
                action: BrowserAction::Scroll {
                    direction: args.req_parsed("direction", scroll_direction_of)?,
                    amount,
                    element_ref: args.opt_parsed("elementRef", element_ref_of)?,
                },
            })
        }
        "upload" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::Upload {
                element_ref: args.req_parsed("elementRef", element_ref_of)?,
                paths: args.upload_paths()?,
            },
        }),
        "download" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::Download { element_ref: args.req_parsed("elementRef", element_ref_of)? },
        }),
        "fill" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::Fill {
                element_ref: args.req_parsed("elementRef", element_ref_of)?,
                value: args.req_str("value")?.to_owned(),
            },
        }),
        "fillFields" => {
            if target == BrowserTarget::Authenticated {
                return Err(args.invalid(
                    "target",
                    "fillFields is only supported on isolated browser sessions; use single-field fill on authenticated sessions",
                ));
            }
            let raw_fields = args.fields.get("fields").ok_or_else(|| args.missing("fields"))?;
            let fields = parse_fill_fields_value(raw_fields, false).map_err(|why| args.invalid("fields", &why))?;
            Ok(BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::FillFields { fields } })
        }
        "press" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::Press {
                key: args.req_parsed("key", key_of)?,
                element_ref: args.opt_parsed("elementRef", element_ref_of)?,
            },
        }),
        "wait" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::Wait {
                text: args.opt_parsed("text", wait_text_of)?,
                selector: args.opt_parsed("selector", selector_of)?,
                timeout_ms: args.opt_positive_u32("timeoutMs")?,
            },
        }),
        "selectTab" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::SelectTab { tab_ref: args.req_parsed("tabRef", tab_ref_of)? },
        }),
        "closeTab" => Ok(BoardCall::BrowserRun {
            target,
            action: BrowserAction::CloseTab { tab_ref: args.req_parsed("tabRef", tab_ref_of)? },
        }),
        "closeSession" => Ok(BoardCall::BrowserRun { target, action: BrowserAction::CloseSession }),
        "requestLogin" => {
            if given_target == Some(BrowserTarget::Isolated) {
                return Err(args.invalid("target", "requestLogin only applies to authenticated sessions"));
            }
            Ok(BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::RequestLogin {
                    url: args.req_parsed("url", login_url_of)?,
                    reason: args.req_parsed("reason", login_reason_of)?,
                },
            })
        }
        "diagnose" => Ok(BoardCall::BrowserDiagnose {
            target,
            kind: args.req_parsed("diagnosticKind", mcp_diagnostic_kind_of)?,
            url: args.opt_parsed("url", url_of)?,
        }),
        _ => unreachable!("checked against MCP_ACTIONS"),
    }
}

// ---------------------------------------------------------------------------------------------
// `cf4 browser …`.
// ---------------------------------------------------------------------------------------------

/// What `cf4 browser <command>` takes. Named back as written only when it is one of
/// [`BROWSER_COMMANDS`]; as `browser` otherwise, so no input word is echoed.
pub(crate) fn shape(verb: &[&str]) -> Shape {
    let written = verb.join(" ");
    let said_as = BROWSER_COMMANDS.iter().copied().find(|command| *command == written).unwrap_or("browser");
    let shape = match said_as {
        "browser open" => Shape { values: &["--target", "--viewport", "--color-scheme"], ..Shape::default() },
        "browser fill" => Shape { values: &["--target", "--value"], ..Shape::default() },
        "browser fill-fields" => Shape { values: &["--target", "--fields", "--file"], ..Shape::default() },
        "browser press" => Shape { values: &["--target", "--element-ref"], ..Shape::default() },
        "browser wait" => Shape { values: &["--target", "--text", "--selector", "--timeout-ms"], ..Shape::default() },
        "browser diagnose" => Shape { values: &["--target", "--url"], ..Shape::default() },
        "browser request-login" => Shape { values: &["--url", "--reason"], ..Shape::default() },
        "browser screenshot" => {
            Shape { values: &["--target"], switches: &["--full-page", "--png"], ..Shape::default() }
        }
        "browser scroll" => Shape { values: &["--target", "--amount", "--element-ref"], ..Shape::default() },
        "browser inspect"
        | "browser click"
        | "browser hover"
        | "browser upload"
        | "browser download"
        | "browser select-tab"
        | "browser close-tab"
        | "browser close-session" => Shape { values: &["--target"], ..Shape::default() },
        _ => Shape::default(),
    };
    Shape { said_as: Some(said_as), ..shape }
}

/// What `cf4 browser` takes after its name.
fn browser_commands() -> String {
    let commands = BROWSER_COMMANDS.iter().map(|command| command.trim_start_matches("browser "));
    commands.collect::<Vec<_>>().join(", ")
}

/// The session a command is for: isolated unless `--target` says otherwise.
fn target_option(line: &mut Line) -> Result<BrowserTarget, String> {
    Ok(line.option_as("--target", target_of)?.unwrap_or_default())
}

/// `cf4 browser …`, given in the folder `cwd`; `json` when its reply is to be JSON.
pub(crate) fn parse(line: &mut Line, verb: &[&str], cwd: &Path, json: bool) -> Result<Command, String> {
    Ok(match verb {
        ["browser"] => return Err(format!("cf4 browser takes one of: {}", browser_commands())),
        ["browser", "open"] => {
            no_more_private(&line.all, 3, &line.written)?;
            let target = target_option(line)?;
            let viewport = line.option_as("--viewport", viewport_of)?;
            let color_scheme = line.option_as("--color-scheme", color_scheme_of)?;
            let url = url_of(one(&line.all, 2, "the URL")?)?;
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Open { url, viewport, color_scheme } })
        }
        ["browser", "inspect"] => {
            no_more_private(&line.all, 2, &line.written)?;
            let target = target_option(line)?;
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Inspect })
        }
        ["browser", "screenshot"] => {
            no_more_private(&line.all, 2, &line.written)?;
            let target = target_option(line)?;
            let call = BoardCall::BrowserRun {
                target,
                action: BrowserAction::Screenshot { full_page: line.switch("--full-page") },
            };
            match (line.switch("--png"), json) {
                (true, true) => return Err("cf4 browser screenshot takes --png or --json, not both".to_owned()),
                (true, false) => Command::Png(call),
                (false, true) => Command::Call(call),
                (false, false) => {
                    return Err("cf4 browser screenshot needs --png (binary PNG to a file or a pipe) or the reply as \
                                JSON: cf4 --json browser screenshot"
                        .to_owned())
                }
            }
        }
        ["browser", "click" | "hover" | "download"] => {
            no_more_private(&line.all, 3, &line.written)?;
            let target = target_option(line)?;
            let element_ref = element_ref_of(one(&line.all, 2, "the element reference")?)?;
            let action = match verb[1] {
                "click" => BrowserAction::Click { element_ref },
                "hover" => BrowserAction::Hover { element_ref },
                _ => BrowserAction::Download { element_ref },
            };
            Command::Call(BoardCall::BrowserRun { target, action })
        }
        ["browser", "scroll"] => {
            no_more_private(&line.all, 3, &line.written)?;
            let target = target_option(line)?;
            let amount = line.option_as("--amount", scroll_amount_of)?;
            let element_ref = line.option_as("--element-ref", element_ref_of)?;
            let direction = scroll_direction_of(one(&line.all, 2, "the scroll direction")?)?;
            Command::Call(BoardCall::BrowserRun {
                target,
                action: BrowserAction::Scroll { direction, amount, element_ref },
            })
        }
        ["browser", "upload"] => {
            let target = target_option(line)?;
            let element_ref = element_ref_of(one(&line.all, 2, "the element reference")?)?;
            one(&line.all, 3, "the file to upload")?;
            let paths = cli_upload_paths_of(&line.all[3..], cwd)?;
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Upload { element_ref, paths } })
        }
        ["browser", "fill"] => {
            let target = target_option(line)?;
            let value_opt = line.option("--value");
            let element_ref = element_ref_of(one(&line.all, 2, "the element reference")?)?;
            let value = if let Some(val) = value_opt {
                if line.all.len() > 3 {
                    return Err("pass the fill value positionally or with --value, not both".to_owned());
                }
                if val == "-" {
                    line.text_source = Some(TextSource::Stdin);
                    String::new()
                } else {
                    val
                }
            } else {
                no_more_private(&line.all, 4, &line.written)?;
                if line.words.len() == 4 && line.after.is_empty() && line.words[3] == "-" {
                    line.text_source = Some(TextSource::Stdin);
                    String::new()
                } else if let Some(val) = line.all.get(3) {
                    val.clone()
                } else {
                    return Err("the value to fill is missing".to_owned());
                }
            };
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Fill { element_ref, value } })
        }
        ["browser", "fill-fields"] => {
            no_more_private(&line.all, 2, &line.written)?;
            let target = target_option(line)?;
            if target == BrowserTarget::Authenticated {
                return Err(
                    "fill-fields is only supported on isolated browser sessions; use single-field browser fill on \
                     authenticated sessions"
                        .to_owned(),
                );
            }
            let fields = match line.text_option("--fields")? {
                Some(raw_json) => cli_fill_fields_of(&raw_json)?,
                None if line.text_source.is_some() => Vec::new(),
                None => return Err("pass --fields '<json>', --fields -, or --file <path>".to_owned()),
            };
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::FillFields { fields } })
        }
        ["browser", "press"] => {
            no_more_private(&line.all, 3, &line.written)?;
            let target = target_option(line)?;
            let element_ref = line.option_as("--element-ref", element_ref_of)?;
            let key = key_of(one(&line.all, 2, "the key")?)?;
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Press { key, element_ref } })
        }
        ["browser", "wait"] => {
            no_more_private(&line.all, 2, &line.written)?;
            let target = target_option(line)?;
            let text = line.option_as("--text", wait_text_of)?;
            let selector = line.option_as("--selector", selector_of)?;
            let timeout_ms = line.option_as("--timeout-ms", timeout_ms_of)?;
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::Wait { text, selector, timeout_ms } })
        }
        ["browser", "select-tab" | "close-tab"] => {
            no_more_private(&line.all, 3, &line.written)?;
            let target = target_option(line)?;
            let tab_ref = tab_ref_of(one(&line.all, 2, "the tab reference")?)?;
            let action = if verb[1] == "select-tab" {
                BrowserAction::SelectTab { tab_ref }
            } else {
                BrowserAction::CloseTab { tab_ref }
            };
            Command::Call(BoardCall::BrowserRun { target, action })
        }
        ["browser", "close-session"] => {
            no_more_private(&line.all, 2, &line.written)?;
            let target = target_option(line)?;
            Command::Call(BoardCall::BrowserRun { target, action: BrowserAction::CloseSession })
        }
        ["browser", "request-login"] => {
            no_more_private(&line.all, 2, &line.written)?;
            let url = login_url_of(&line.option("--url").ok_or("--url <url> is missing")?)?;
            let reason = login_reason_of(&line.option("--reason").ok_or("--reason \"<text>\" is missing")?)?;
            Command::Call(BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::RequestLogin { url, reason },
            })
        }
        ["browser", "diagnose"] => {
            no_more_private(&line.all, 3, &line.written)?;
            let target = target_option(line)?;
            let url = line.option_as("--url", url_of)?;
            let kind = cli_diagnostic_kind_of(one(&line.all, 2, "the diagnostic kind (lighthouse or trace-metrics)")?)?;
            Command::Call(BoardCall::BrowserDiagnose { target, kind, url })
        }
        _ => return Err(format!("cf4 browser has no such command. It takes one of: {}", browser_commands())),
    })
}

// ---------------------------------------------------------------------------------------------
// Concise human-readable reply rendering (CLI and MCP).
// ---------------------------------------------------------------------------------------------

fn target_word(target: BrowserTarget) -> &'static str {
    match target {
        BrowserTarget::Isolated => "isolated",
        BrowserTarget::Authenticated => "authenticated",
    }
}

fn diagnostic_kind_label(kind: BrowserDiagnosticKind) -> &'static str {
    match kind {
        BrowserDiagnosticKind::LighthousePerformanceSeo => "lighthouse (performance/SEO)",
        BrowserDiagnosticKind::InternalTraceMetrics => "trace-metrics (internal)",
    }
}

/// Refuses `cf4 browser screenshot --png` to a terminal before anything is asked of the host.
pub(crate) const PNG_TO_TERMINAL_REFUSED: &str =
    "cf4 browser screenshot --png writes binary PNG, not for a terminal: redirect it to a file or a pipe, or use \
     cf4 --json browser screenshot";

/// The PNG bytes of a successful screenshot, and the receipt said beside them on stderr.
pub(crate) fn png_of(result: &BrowserActionResult) -> Result<(Vec<u8>, String), &'static str> {
    const HEADER: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    let image = result.image.as_ref().ok_or("the host's screenshot reply carried no image")?;
    let bytes = base64::engine::general_purpose::STANDARD.decode(&image.data_base64).unwrap_or_default();
    let edges = bytes.strip_prefix(HEADER).and_then(|rest| rest.first_chunk::<8>());
    let [w1, w2, w3, w4, height @ ..] = *edges.ok_or("the host's screenshot image is not a PNG that can be read")?;
    let (width, height) = (u32::from_be_bytes([w1, w2, w3, w4]), u32::from_be_bytes(height));
    let receipt = format!("Picture: {width}x{height} PNG, {} bytes\n", bytes.len());
    Ok((bytes, receipt))
}

/// Renders a `BoardReply::BrowserAction { result }` concisely with status, target, tab/tabs,
/// URL, title, observation, and structured failure diagnostics when present.
pub fn render_browser_action(result: &BrowserActionResult) -> String {
    let mut out = String::new();
    let status = if result.ok { "ok" } else { "failed" };
    let _ = write!(out, "Browser [{status} · {}", target_word(result.target));
    if let Some(tab) = result.tab_ref.as_deref().filter(|t| !t.trim().is_empty()) {
        let _ = write!(out, " · tab {tab}");
        if result.open_tabs.len() > 1 {
            let _ = write!(out, " (open: {})", result.open_tabs.join(", "));
        }
    } else if !result.open_tabs.is_empty() {
        let _ = write!(out, " · tabs: {}", result.open_tabs.join(", "));
    }
    let _ = writeln!(out, "]");

    if let Some(url) = result.url.as_deref().filter(|u| !u.trim().is_empty()) {
        let _ = writeln!(out, "URL: {url}");
    }
    if let Some(title) = result.title.as_deref().filter(|t| !t.trim().is_empty()) {
        let _ = writeln!(out, "Title: {title}");
    }
    if result.completed_count.is_some()
        || result.failed_index.is_some()
        || result.failed_ref.is_some()
        || result.field_results.is_some()
    {
        let completed = result.completed_count.unwrap_or(0);
        let total = result.field_results.as_ref().map_or(completed, |items| items.len() as u32);
        if result.ok {
            let _ = writeln!(out, "Filled: {completed} field(s)");
        } else {
            let _ = write!(out, "Batch: filled {completed}/{total}");
            if let Some(idx) = result.failed_index {
                let _ = write!(out, ", failed at field[{idx}]");
                if let Some(fref) = result.failed_ref.as_deref().filter(|r| !r.trim().is_empty()) {
                    let _ = write!(out, " ({fref})");
                }
            }
            let _ = writeln!(out);
            if let Some(items) = &result.field_results {
                for item in items {
                    let status_word = match item.status {
                        BrowserFillFieldStatus::Filled => "filled",
                        BrowserFillFieldStatus::Failed => "failed",
                        BrowserFillFieldStatus::Skipped => "skipped",
                    };
                    if let Some(reason) = item.reason.as_deref().filter(|r| !r.trim().is_empty()) {
                        let _ = writeln!(out, "  - [{}] {}: {status_word} ({reason})", item.index, item.element_ref);
                    } else {
                        let _ = writeln!(out, "  - [{}] {}: {status_word}", item.index, item.element_ref);
                    }
                }
            }
        }
    }
    if !result.observation.trim().is_empty() {
        let _ = writeln!(out, "{}", result.observation.trim_end());
    }
    if let Ok((_, receipt)) = png_of(result) {
        out.push_str(&receipt);
    }
    if let Some(download) = &result.download {
        let _ = writeln!(out, "Downloaded: {} ({} bytes)", download.file_name, download.size_bytes);
        let _ = writeln!(out, "Saved to: {}", download.path);
    }
    if let Some(failure) = &result.failure {
        let step = if failure.failing_step.trim().is_empty() { "unknown" } else { failure.failing_step.trim() };
        let _ = writeln!(out, "Failed step: {step}");
        if !failure.console_errors.is_empty() {
            let _ = writeln!(out, "Console errors:");
            for item in &failure.console_errors {
                let _ = writeln!(out, "  - {item}");
            }
        }
        if !failure.failed_requests.is_empty() {
            let _ = writeln!(out, "Failed requests:");
            for item in &failure.failed_requests {
                let _ = writeln!(out, "  - {item}");
            }
        }
        if !failure.dom_changes.is_empty() {
            let _ = writeln!(out, "DOM changes:");
            for item in &failure.dom_changes {
                let _ = writeln!(out, "  - {item}");
            }
        }
    }
    out
}

/// Renders a `BoardReply::BrowserDiagnostic { result }` concisely with kind, status, URL,
/// performance/SEO/accessibility/best-practices scores, LCP, summary, and issues.
pub fn render_browser_diagnostic(result: &BrowserDiagnosticResult) -> String {
    let mut out = String::new();
    let status = if result.ok { "ok" } else { "failed" };
    let _ = writeln!(out, "Browser diagnostic [{status} · {}]", diagnostic_kind_label(result.kind));
    if let Some(url) = result.url.as_deref().filter(|u| !u.trim().is_empty()) {
        let _ = writeln!(out, "URL: {url}");
    }
    let mut metrics = Vec::new();
    if let Some(score) = result.performance_score {
        metrics.push(format!("performance {score}/100"));
    }
    if let Some(score) = result.seo_score {
        metrics.push(format!("seo {score}/100"));
    }
    if let Some(score) = result.accessibility_score {
        metrics.push(format!("accessibility {score}/100"));
    }
    if let Some(score) = result.best_practices_score {
        metrics.push(format!("best-practices {score}/100"));
    }
    if let Some(lcp) = result.lcp_ms {
        metrics.push(format!("LCP {lcp}ms"));
    }
    if !metrics.is_empty() {
        let _ = writeln!(out, "Metrics: {}", metrics.join(" · "));
    }
    if !result.summary.trim().is_empty() {
        let _ = writeln!(out, "Summary: {}", result.summary.trim_end());
    }
    if !result.issues.is_empty() {
        let _ = writeln!(out, "Issues:");
        for issue in &result.issues {
            let _ = writeln!(out, "  - {issue}");
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use cf_proto::BrowserFailureDiagnostics;

    use super::*;
    use cf_proto::{BrowserDownload, DesktopImage, DesktopImageMime};

    fn whole_path(name: &str) -> String {
        std::env::temp_dir().join(name).to_string_lossy().into_owned()
    }

    #[test]
    fn a_picture_and_a_download_are_said_in_words_and_the_picture_never_as_text() {
        const PNG: &str =
            "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";
        let picture = |data: &str| BrowserActionResult {
            ok: true,
            observation: "Screenshot: Checkout".to_owned(),
            image: Some(DesktopImage { mime_type: DesktopImageMime::ImagePng, data_base64: data.to_owned() }),
            ..BrowserActionResult::default()
        };
        let said = render_browser_action(&picture(PNG));
        assert!(said.contains("Picture: 1x1 PNG, 70 bytes") && !said.contains(PNG), "{said}");
        let (bytes, receipt) = png_of(&picture(PNG)).unwrap();
        assert_eq!((bytes.len(), receipt.as_str()), (70, "Picture: 1x1 PNG, 70 bytes\n"));
        for unread in [picture("CANARY"), picture("Q0FOQVJZ"), BrowserActionResult::default()] {
            assert!(!png_of(&unread).unwrap_err().contains("CANARY"));
        }

        let said = render_browser_action(&BrowserActionResult {
            ok: true,
            download: Some(BrowserDownload {
                file_name: "report.csv".to_owned(),
                path: "/browser/downloads/1/report.csv".to_owned(),
                size_bytes: 1234,
            }),
            ..BrowserActionResult::default()
        });
        assert!(
            said.contains("Downloaded: report.csv (1234 bytes)\nSaved to: /browser/downloads/1/report.csv\n"),
            "{said}"
        );
    }

    #[test]
    fn mcp_schema_is_strict_and_mentions_no_cli_flags() {
        let schema = tool_schema();
        assert_eq!(schema["name"], "browser");
        assert_eq!(schema["inputSchema"]["type"], "object");
        assert_eq!(schema["inputSchema"]["additionalProperties"], false);
        assert_eq!(schema["inputSchema"]["required"], json!(["action"]));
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
    fn mcp_schema_discloses_when_press_needs_a_focus_target() {
        let schema = tool_schema();
        let props = &schema["inputSchema"]["properties"];
        let described = |text: &Value| text.as_str().unwrap().split_whitespace().collect::<Vec<_>>().join(" ");
        let tool = described(&schema["description"]);
        for says in [
            "navigation and page-level keys (Escape, Tab, Arrow keys, Home, End, PageUp, PageDown) without a control target",
            "an activating key (Enter, NumpadEnter, or Space sent as key \" \") needs a verified focus target",
            "pass `elementRef` from `inspect`, or keep focus unchanged on the control you last inspected",
            "`press` refuses without sending the key and asks you to run `inspect`",
        ] {
            assert!(tool.contains(says), "tool description lacks {says:?}: {tool}");
        }
        let key = described(&props["key"]["description"]);
        for says in [
            "a single space \" \" presses Space",
            "A chord may hold only Shift, Control, Alt, Meta, or ControlOrMeta before its last key, joined by + (e.g. \"Shift+Tab\")",
            "Navigation and page-level keys need no control target",
            "Activating keys (Enter, NumpadEnter, \" \") need elementRef or unchanged focus",
            "press refuses and asks you to run inspect",
        ] {
            assert!(key.contains(says), "key description lacks {says:?}: {key}");
        }
        let element_ref = described(&props["elementRef"]["description"]);
        for says in [
            "required for click, hover, fill, upload, and download",
            "Optional for press: the control an activating key (Enter, NumpadEnter, or Space as \" \") acts on",
        ] {
            assert!(element_ref.contains(says), "elementRef description lacks {says:?}: {element_ref}");
        }
    }

    #[test]
    fn key_takes_a_name_or_a_modifier_chord_and_never_echoes() {
        for (raw, taken) in [
            ("Enter", "Enter"),
            ("NumpadEnter", "NumpadEnter"),
            ("Escape", "Escape"),
            ("a", "a"),
            ("F5", "F5"),
            (" ", " "),
            ("+", "+"),
            ("Shift+Tab", "Shift+Tab"),
            ("Shift+Enter", "Shift+Enter"),
            ("Shift+ ", "Shift+ "),
            ("Control+Shift+Enter", "Control+Shift+Enter"),
            ("Control++", "Control++"),
            ("ControlOrMeta+a", "ControlOrMeta+a"),
            ("control+enter", "Control+enter"),
            ("ALT+meta+controlormeta+F5", "Alt+Meta+ControlOrMeta+F5"),
        ] {
            assert_eq!(key_of(raw).as_deref(), Ok(taken), "{raw:?}");
        }
        assert_eq!(
            key_of(&"k".repeat(cf_proto::capabilities::MAX_BROWSER_PRESS_KEY_BYTES)),
            Ok("k".repeat(cf_proto::capabilities::MAX_BROWSER_PRESS_KEY_BYTES))
        );

        // Playwright holds down every key before the last, so only the five modifiers may come
        // first: `Enter+Tab` would fire `Enter` on whatever has focus before pressing `Tab`.
        const CANARY: &str = "KEY_CANARY_31";
        let refused = key_of("Enter+Tab").unwrap_err();
        for raw in [
            "Enter+Tab".to_owned(),
            "Space+Escape".to_owned(),
            "Tab+Enter".to_owned(),
            "Shift+Enter+Tab".to_owned(),
            "Foo+Enter".to_owned(),
            "a+b".to_owned(),
            "Shift+".to_owned(),
            "Control+".to_owned(),
            "+Enter".to_owned(),
            "+ ".to_owned(),
            "++".to_owned(),
            "+++".to_owned(),
            "Shift++Enter".to_owned(),
            "Shift+Shift+Enter".to_owned(),
            "control+Control+Enter".to_owned(),
            "Enter Tab".to_owned(),
            "Shift+ Enter".to_owned(),
            "Shift +Enter".to_owned(),
            " Escape ".to_owned(),
            " Enter".to_owned(),
            "Shift+  ".to_owned(),
            String::new(),
            "  ".to_owned(),
            "\t".to_owned(),
            "\n".to_owned(),
            " \u{a0}".to_owned(),
            format!("{CANARY}+Enter"),
            format!("Shift+{CANARY}+Tab"),
            format!("Enter {CANARY}"),
            format!("{CANARY}\n"),
            format!("\t{CANARY}"),
            format!("{CANARY}\u{1b}[31m"),
            format!("{CANARY}\u{7f}"),
            format!("{CANARY}\u{85}"),
            format!("{CANARY}{}", "k".repeat(cf_proto::capabilities::MAX_BROWSER_PRESS_KEY_BYTES)),
            format!("Shift+{}", "k".repeat(cf_proto::capabilities::MAX_BROWSER_PRESS_KEY_BYTES)),
            "Shift+Shift".to_owned(),
            "Control+control".to_owned(),
        ] {
            assert_eq!(key_of(&raw), Err(refused.clone()), "{raw:?}");
        }
        assert!(!refused.contains(CANARY) && !refused.contains("Enter+Tab"), "{refused}");
    }

    #[test]
    fn mcp_decoder_maps_all_actions_cleanly() {
        assert_eq!(
            call_for(&json!({
                "action": "open",
                "url": "http://127.0.0.1:3000/login",
                "viewport": "1280x720",
                "colorScheme": "dark",
                "target": "authenticated"
            }))
            .unwrap(),
            BoardCall::BrowserRun {
                target: BrowserTarget::Authenticated,
                action: BrowserAction::Open {
                    url: "http://127.0.0.1:3000/login".to_owned(),
                    viewport: Some("1280x720".to_owned()),
                    color_scheme: Some("dark".to_owned()),
                },
            }
        );
        assert_eq!(
            call_for(&json!({ "action": "inspect" })).unwrap(),
            BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect }
        );
        assert_eq!(
            call_for(&json!({ "action": "click", "elementRef": "el-4" })).unwrap(),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Click { element_ref: "el-4".to_owned() },
            }
        );
        let element_ref = || "el-4".to_owned();
        for (args, action) in [
            (json!({ "action": "screenshot" }), BrowserAction::Screenshot { full_page: false }),
            (json!({ "action": "screenshot", "fullPage": true }), BrowserAction::Screenshot { full_page: true }),
            (json!({ "action": "hover", "elementRef": "el-4" }), BrowserAction::Hover { element_ref: element_ref() }),
            (
                json!({ "action": "scroll", "direction": "up" }),
                BrowserAction::Scroll { direction: BrowserScrollDirection::Up, amount: None, element_ref: None },
            ),
            (
                json!({ "action": "scroll", "direction": "right", "amount": 40, "elementRef": "el-4" }),
                BrowserAction::Scroll {
                    direction: BrowserScrollDirection::Right,
                    amount: Some(40),
                    element_ref: Some(element_ref()),
                },
            ),
            (
                json!({ "action": "upload", "elementRef": "el-4", "paths": [whole_path("a.csv")] }),
                BrowserAction::Upload { element_ref: element_ref(), paths: vec![whole_path("a.csv")] },
            ),
            (
                json!({ "action": "download", "elementRef": "el-4" }),
                BrowserAction::Download { element_ref: element_ref() },
            ),
        ] {
            let call = BoardCall::BrowserRun { target: BrowserTarget::Isolated, action };
            assert_eq!(call_for(&args).unwrap(), call, "{args}");
        }
        assert_eq!(
            call_for(&json!({ "action": "fill", "elementRef": "el-5", "value": "" })).unwrap(),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Fill { element_ref: "el-5".to_owned(), value: String::new() },
            }
        );
        for (args, key, element_ref) in [
            (json!({ "action": "press", "key": "Enter" }), "Enter", None),
            (json!({ "action": "press", "key": " " }), " ", None),
            (json!({ "action": "press", "key": "Enter", "elementRef": "el-1-2" }), "Enter", Some("el-1-2")),
            (json!({ "action": "press", "key": " ", "elementRef": " el-1-2 " }), " ", Some("el-1-2")),
            (json!({ "action": "press", "key": "+" }), "+", None),
            (json!({ "action": "press", "key": "Shift+Tab" }), "Shift+Tab", None),
            (json!({ "action": "press", "key": "Shift+ ", "elementRef": "el-1-2" }), "Shift+ ", Some("el-1-2")),
            (json!({ "action": "press", "key": "Control++" }), "Control++", None),
            (json!({ "action": "press", "key": "control+enter" }), "Control+enter", None),
        ] {
            assert_eq!(
                call_for(&args).unwrap(),
                BoardCall::BrowserRun {
                    target: BrowserTarget::Isolated,
                    action: BrowserAction::Press { key: key.to_owned(), element_ref: element_ref.map(str::to_owned) },
                },
                "{args}"
            );
        }
        assert_eq!(
            call_for(&json!({ "action": "wait", "text": "Saved", "selector": "#ok", "timeoutMs": 2500 })).unwrap(),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::Wait {
                    text: Some("Saved".to_owned()),
                    selector: Some("#ok".to_owned()),
                    timeout_ms: Some(2500),
                },
            }
        );
        assert_eq!(
            call_for(&json!({ "action": "selectTab", "tabRef": "tab-2" })).unwrap(),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::SelectTab { tab_ref: "tab-2".to_owned() },
            }
        );
        assert_eq!(
            call_for(&json!({ "action": "closeTab", "tabRef": "tab-2" })).unwrap(),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::CloseTab { tab_ref: "tab-2".to_owned() },
            }
        );
        assert_eq!(
            call_for(&json!({ "action": "closeSession" })).unwrap(),
            BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::CloseSession }
        );
        // `requestLogin` always runs on the authenticated browser, whether `target` is left out or named.
        let request_login = BoardCall::BrowserRun {
            target: BrowserTarget::Authenticated,
            action: BrowserAction::RequestLogin {
                url: "https://staging.example.com/login?next=%2Fhome".to_owned(),
                reason: "Need staging sign-in".to_owned(),
            },
        };
        for args in [
            json!({
                "action": "requestLogin",
                "url": "https://staging.example.com/login?next=%2Fhome",
                "reason": "  Need staging sign-in "
            }),
            json!({
                "action": "requestLogin",
                "target": "authenticated",
                "url": "https://staging.example.com/login?next=%2Fhome",
                "reason": "Need staging sign-in"
            }),
        ] {
            assert_eq!(call_for(&args).unwrap(), request_login, "{args}");
        }
        assert_eq!(
            call_for(&json!({
                "action": "diagnose",
                "diagnosticKind": "lighthousePerformanceSeo",
                "url": "https://example.com"
            }))
            .unwrap(),
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
                url: Some("https://example.com".to_owned()),
            }
        );
        assert_eq!(
            call_for(&json!({ "action": "diagnose", "diagnosticKind": "internalTraceMetrics" })).unwrap(),
            BoardCall::BrowserDiagnose {
                target: BrowserTarget::Isolated,
                kind: BrowserDiagnosticKind::InternalTraceMetrics,
                url: None,
            }
        );
    }

    #[test]
    fn mcp_decoder_rejects_unknown_keys_nulls_mismatched_fields_and_never_echoes() {
        const CANARY: &str = "SECRET_CANARY_991";
        let assert_err = |args: Value, expected_code: &str| {
            let err = call_for(&args).unwrap_err();
            assert_eq!(err.code, expected_code, "{args}: {err:?}");
            assert!(!err.message.contains(CANARY), "leaked canary for {args}: {}", err.message);
            assert!(!err.message.contains("PRIVATE_KEY"), "leaked key for {args}: {}", err.message);
        };

        // Missing required arguments.
        for args in [
            Value::Null,
            json!({}),
            json!({ "action": "open" }),
            json!({ "action": "click" }),
            json!({ "action": "hover" }),
            json!({ "action": "scroll" }),
            json!({ "action": "upload", "paths": [whole_path(CANARY)] }),
            json!({ "action": "upload", "elementRef": "el-1" }),
            json!({ "action": "download" }),
            json!({ "action": "fill", "elementRef": "el-1" }),
            json!({ "action": "fill", "value": CANARY }),
            json!({ "action": "press" }),
            json!({ "action": "selectTab" }),
            json!({ "action": "closeTab" }),
            json!({ "action": "diagnose" }),
            json!({ "action": "requestLogin" }),
            json!({ "action": "requestLogin", "reason": CANARY }),
            json!({ "action": "requestLogin", "url": "https://example.com/login" }),
        ] {
            assert_err(args, CatalogError::MISSING_ARGUMENT);
        }

        // Unknown keys, non-object args, explicit nulls, cross-action mismatches, and invalid values.
        for args in [
            json!([CANARY]),
            json!(CANARY),
            json!({ "action": "inspect", "PRIVATE_KEY": CANARY }),
            json!({ "action": "fill", "elementRef": "el-1", "value": CANARY, "PRIVATE_KEY": 1 }),
            json!({ "action": null }),
            json!({ "action": CANARY }),
            json!({ "action": "select-tab", "tabRef": "tab-1" }),
            json!({ "action": "inspect", "target": null }),
            json!({ "action": "screenshot", "fullPage": CANARY }),
            json!({ "action": "inspect", "fullPage": true }),
            json!({ "action": "scroll", "direction": CANARY }),
            json!({ "action": "scroll", "direction": "down", "amount": 0 }),
            json!({ "action": "scroll", "direction": "down", "amount": MAX_BROWSER_SCROLL_PIXELS + 1 }),
            json!({ "action": "upload", "elementRef": "el-1", "paths": [] }),
            json!({ "action": "upload", "elementRef": "el-1", "paths": CANARY }),
            json!({ "action": "upload", "elementRef": "el-1", "paths": [CANARY] }),
            json!({ "action": "upload", "elementRef": "el-1", "paths": [whole_path(CANARY), 7] }),
            json!({ "action": "inspect", "target": CANARY }),
            json!({ "action": "open", "url": "http://127.0.0.1:3000", "viewport": null }),
            json!({ "action": "open", "url": "http://127.0.0.1:3000", "colorScheme": null }),
            json!({ "action": "open", "url": null }),
            json!({ "action": "open", "url": format!("javascript:{CANARY}") }),
            json!({ "action": "open", "url": format!("file:///{CANARY}") }),
            json!({ "action": "open", "url": "http://127.0.0.1:3000", "viewport": CANARY }),
            json!({ "action": "open", "url": "http://127.0.0.1:3000", "colorScheme": CANARY }),
            json!({ "action": "fill", "elementRef": "el-1", "value": null }),
            json!({ "action": "fill", "elementRef": "el-1", "value": [CANARY] }),
            json!({ "action": "fill", "elementRef": "el-1", "value": { "pw": CANARY } }),
            json!({ "action": "fill", "elementRef": "el-1", "value": 42 }),
            json!({ "action": "fill", "elementRef": format!("bad {CANARY}"), "value": CANARY }),
            json!({ "action": "wait", "text": null }),
            json!({ "action": "wait", "selector": null }),
            json!({ "action": "wait", "timeoutMs": null }),
            json!({ "action": "wait", "timeoutMs": 0 }),
            json!({ "action": "wait", "timeoutMs": -5 }),
            json!({ "action": "wait", "timeoutMs": CANARY }),
            json!({ "action": "diagnose", "diagnosticKind": null }),
            json!({ "action": "diagnose", "diagnosticKind": CANARY }),
            json!({ "action": "diagnose", "diagnosticKind": "lighthousePerformanceSeo", "url": null }),
            // Cross-action mismatched fields:
            json!({ "action": "inspect", "value": CANARY }),
            json!({ "action": "open", "url": "http://127.0.0.1:3000", "diagnosticKind": "internalTraceMetrics" }),
            json!({ "action": "click", "elementRef": "el-1", "value": CANARY }),
            json!({ "action": "fill", "elementRef": "el-1", "value": CANARY, "url": "http://127.0.0.1:3000" }),
            json!({ "action": "press", "key": "Enter", "selector": "#ok" }),
            json!({ "action": "press", "key": "Enter", "value": CANARY }),
            json!({ "action": "press", "key": "Enter", "tabRef": CANARY }),
            json!({ "action": "press", "key": "Enter", "url": format!("https://{CANARY}.example.com") }),
            // press's own values:
            json!({ "action": "press", "key": null }),
            json!({ "action": "press", "key": "" }),
            json!({ "action": "press", "key": "  " }),
            json!({ "action": "press", "key": "\t" }),
            json!({ "action": "press", "key": format!("{CANARY}\n") }),
            json!({ "action": "press", "key": format!("{CANARY}\u{7}") }),
            json!({ "action": "press", "key": "Enter+Tab", "elementRef": "el-1" }),
            json!({ "action": "press", "key": "Space+Escape" }),
            json!({ "action": "press", "key": "Shift+Enter+Tab" }),
            json!({ "action": "press", "key": "Shift+" }),
            json!({ "action": "press", "key": "+Enter" }),
            json!({ "action": "press", "key": "Shift+Shift+Enter" }),
            json!({ "action": "press", "key": "Enter Tab" }),
            json!({ "action": "press", "key": format!("{CANARY}+Enter") }),
            json!({ "action": "press", "key": format!("Shift+{CANARY}+Tab") }),
            json!({ "action": "press", "key": format!("Enter {CANARY}") }),
            json!({ "action": "press", "key": format!("{CANARY}{}", "k".repeat(64)) }),
            json!({ "action": "press", "key": "Enter", "elementRef": null }),
            json!({ "action": "press", "key": "Enter", "elementRef": "" }),
            json!({ "action": "press", "key": "Enter", "elementRef": [CANARY] }),
            json!({ "action": "press", "key": "Enter", "elementRef": format!("bad {CANARY}") }),
            json!({ "action": "press", "key": "Enter", "elementRef": format!("{CANARY}{}", "e".repeat(128)) }),
            json!({ "action": "wait", "elementRef": "el-1" }),
            json!({ "action": "selectTab", "tabRef": "tab-1", "url": "http://127.0.0.1:3000" }),
            json!({ "action": "closeTab", "tabRef": "tab-1", "key": "Escape" }),
            json!({ "action": "closeSession", "tabRef": "tab-1" }),
            json!({ "action": "diagnose", "diagnosticKind": "internalTraceMetrics", "elementRef": "el-1" }),
            json!({ "action": "requestLogin", "url": "https://example.com", "reason": "x", "elementRef": "el-1" }),
            json!({ "action": "requestLogin", "url": "https://example.com", "reason": "x", "PRIVATE_KEY": CANARY }),
            json!({ "action": "open", "url": "http://127.0.0.1:3000", "reason": CANARY }),
            // requestLogin's own values:
            json!({ "action": "requestLogin", "url": null, "reason": "x" }),
            json!({ "action": "requestLogin", "url": "https://example.com", "reason": null }),
            json!({ "action": "requestLogin", "url": "https://example.com", "reason": [CANARY] }),
            json!({ "action": "requestLogin", "url": format!("javascript:{CANARY}"), "reason": "x" }),
            json!({ "action": "requestLogin", "url": format!("file:///{CANARY}"), "reason": "x" }),
            json!({ "action": "requestLogin", "url": format!("https://user:{CANARY}@example.com/"), "reason": "x" }),
            json!({ "action": "requestLogin", "url": format!("https://example.com/{CANARY}\u{7}"), "reason": "x" }),
            json!({ "action": "requestLogin", "url": format!("https://example.com/{}", "a".repeat(2048)), "reason": "x" }),
            json!({ "action": "requestLogin", "url": "https://example.com", "reason": format!("{CANARY}\nmore") }),
            json!({ "action": "requestLogin", "url": "https://example.com", "reason": format!("{CANARY}{}", "r".repeat(200)) }),
            json!({ "action": "requestLogin", "url": "https://example.com", "reason": "   " }),
        ] {
            assert_err(args, CatalogError::INVALID_ARGUMENT);
        }

        // `target: "isolated"` on requestLogin is refused in the brief's fixed words.
        let isolated = call_for(&json!({
            "action": "requestLogin",
            "target": "isolated",
            "url": "https://example.com/login",
            "reason": CANARY
        }))
        .unwrap_err();
        assert_eq!(isolated.code, CatalogError::INVALID_ARGUMENT);
        assert_eq!(
            isolated.message,
            "browser's target: requestLogin only applies to authenticated sessions. Nothing was done."
        );
    }

    #[test]
    fn login_url_and_reason_take_what_the_host_takes_and_never_echo() {
        for (raw, taken) in [
            ("https://example.com", "https://example.com"),
            (" HTTP://Example.COM:8443/login?next=/a#top ", "HTTP://Example.COM:8443/login?next=/a#top"),
            ("http://127.0.0.1:3000/", "http://127.0.0.1:3000/"),
            ("http://[::1]:8080/login", "http://[::1]:8080/login"),
            ("https://sso.staging.example.co.uk/auth", "https://sso.staging.example.co.uk/auth"),
        ] {
            assert_eq!(login_url_of(raw).as_deref(), Ok(taken), "{raw}");
        }
        let at_limit =
            format!("https://example.com/{}", "a".repeat(MAX_LOGIN_URL_BYTES - "https://example.com/".len()));
        assert_eq!(login_url_of(&at_limit), Ok(at_limit.clone()));

        const CANARY: &str = "LOGIN_CANARY_77";
        for raw in [
            String::new(),
            "   ".to_owned(),
            format!("{at_limit}a"),
            format!("javascript:{CANARY}"),
            format!("file:///{CANARY}"),
            format!("ftp://{CANARY}.example.com/"),
            format!("{CANARY}.example.com/login"),
            format!("https://user:{CANARY}@example.com/"),
            format!("https://{CANARY}@example.com/"),
            format!("https://example.com/{CANARY} more"),
            format!("https://example.com/{CANARY}\u{0}"),
            format!("https://example.com/{CANARY}\u{a0}page"),
            format!("https://{CANARY}\\evil.com/"),
            format!("https:///{CANARY}"),
            format!("https://:443/{CANARY}"),
            format!("https://-{CANARY}.com/"),
            format!("https://{CANARY}_x.com/"),
            format!("https://{CANARY}.com:0/"),
            format!("https://{CANARY}.com:65536/"),
            format!("https://{CANARY}.com:port/"),
            format!("https://[{CANARY}]/"),
            format!("https://{CANARY}.com./"),
            format!("https://{CANARY}.123/"),
        ] {
            let why = login_url_of(&raw).unwrap_err();
            assert!(!why.contains(CANARY), "{raw:?} echoed: {why}");
            // Whatever `cf4` takes, the host takes too; what `cf4` refuses never reaches the host.
            assert!(why.starts_with("a sign-in URL") || why.starts_with("only http"), "{raw:?}: {why}");
        }

        let max_reason = "é".repeat(MAX_LOGIN_REASON_CHARS);
        assert_eq!(login_reason_of(&max_reason), Ok(max_reason.clone()));
        assert_eq!(login_reason_of("  Check the billing page  ").as_deref(), Ok("Check the billing page"));
        for raw in [
            String::new(),
            " \t ".to_owned(),
            format!("{max_reason}é"),
            format!("{CANARY}\nsecond line"),
            format!("{CANARY}\tcolumn"),
            format!("{CANARY}\u{1b}[31m"),
        ] {
            let why = login_reason_of(&raw).unwrap_err();
            assert!(!why.contains(CANARY) && !why.contains('é'), "{raw:?} echoed: {why}");
        }
    }

    #[test]
    fn renders_action_failure_and_diagnostic_concisely() {
        let failed = BrowserActionResult {
            ok: false,
            target: BrowserTarget::Isolated,
            tab_ref: Some("tab-1".to_owned()),
            open_tabs: vec!["tab-1".to_owned(), "tab-2".to_owned()],
            url: Some("http://127.0.0.1:3000/login".to_owned()),
            title: Some("Sign in".to_owned()),
            observation: "Element not clickable.".to_owned(),
            failure: Some(BrowserFailureDiagnostics {
                failing_step: "click(el-9)".to_owned(),
                console_errors: vec!["TypeError: boom".to_owned()],
                failed_requests: vec!["500 POST http://127.0.0.1:3000/api/login".to_owned()],
                dom_changes: vec!["added .alert".to_owned()],
            }),
            ..BrowserActionResult::default()
        };
        let rendered = render_browser_action(&failed);
        for snippet in [
            "Browser [failed · isolated · tab tab-1 (open: tab-1, tab-2)]",
            "URL: http://127.0.0.1:3000/login",
            "Title: Sign in",
            "Element not clickable.",
            "Failed step: click(el-9)",
            "Console errors:\n  - TypeError: boom",
            "Failed requests:\n  - 500 POST http://127.0.0.1:3000/api/login",
            "DOM changes:\n  - added .alert",
        ] {
            assert!(rendered.contains(snippet), "missing {snippet:?} in:\n{rendered}");
        }

        let diag = BrowserDiagnosticResult {
            kind: BrowserDiagnosticKind::LighthousePerformanceSeo,
            ok: true,
            url: Some("http://127.0.0.1:3000/".to_owned()),
            performance_score: Some(98),
            seo_score: Some(100),
            accessibility_score: Some(95),
            best_practices_score: Some(96),
            lcp_ms: Some(180),
            summary: "Lighthouse completed cleanly.".to_owned(),
            issues: vec!["Missing meta description".to_owned()],
        };
        let rendered_diag = render_browser_diagnostic(&diag);
        for snippet in [
            "Browser diagnostic [ok · lighthouse (performance/SEO)]",
            "URL: http://127.0.0.1:3000/",
            "Metrics: performance 98/100 · seo 100/100 · accessibility 95/100 · best-practices 96/100 · LCP 180ms",
            "Summary: Lighthouse completed cleanly.",
            "Issues:\n  - Missing meta description",
        ] {
            assert!(rendered_diag.contains(snippet), "missing {snippet:?} in:\n{rendered_diag}");
        }
    }

    #[test]
    fn fill_fields_mcp_cli_decoders_and_batch_rendering_enforce_bounds_and_no_echo() {
        use cf_proto::BrowserFillFieldResult;

        const CANARY: &str = "FILL_SECRET_CANARY_404";

        // MCP canonical camelCase happy path
        assert_eq!(
            call_for(&json!({
                "action": "fillFields",
                "fields": [
                    { "elementRef": "el-1-1", "value": "Alice" },
                    { "elementRef": " el-1-2 ", "value": "" }
                ]
            }))
            .unwrap(),
            BoardCall::BrowserRun {
                target: BrowserTarget::Isolated,
                action: BrowserAction::FillFields {
                    fields: vec![
                        BrowserFillField { element_ref: "el-1-1".to_owned(), value: "Alice".to_owned() },
                        BrowserFillField { element_ref: "el-1-2".to_owned(), value: String::new() },
                    ],
                },
            }
        );

        // MCP rejects authenticated target, snake_case item keys, duplicates, >16, >16 KiB, and never echoes.
        let auth_err = call_for(&json!({
            "action": "fillFields",
            "target": "authenticated",
            "fields": [{ "elementRef": "el-1-1", "value": CANARY }]
        }))
        .unwrap_err();
        assert_eq!(auth_err.code, CatalogError::INVALID_ARGUMENT);
        assert!(auth_err.message.contains("isolated") && !auth_err.message.contains(CANARY), "{auth_err:?}");

        let snake_err = call_for(&json!({
            "action": "fillFields",
            "fields": [{ "element_ref": "el-1-1", "value": CANARY }]
        }))
        .unwrap_err();
        assert_eq!(snake_err.code, CatalogError::INVALID_ARGUMENT);
        assert!(!snake_err.message.contains(CANARY), "{snake_err:?}");

        let dup_err = call_for(&json!({
            "action": "fillFields",
            "fields": [
                { "elementRef": "el-1-1", "value": CANARY },
                { "elementRef": "el-1-1", "value": "two" }
            ]
        }))
        .unwrap_err();
        assert_eq!(dup_err.code, CatalogError::INVALID_ARGUMENT);
        assert!(dup_err.message.contains("duplicate") && !dup_err.message.contains(CANARY), "{dup_err:?}");

        let too_many: Vec<Value> =
            (0..17).map(|i| json!({ "elementRef": format!("el-1-{i}"), "value": "x" })).collect();
        let many_err = call_for(&json!({ "action": "fillFields", "fields": too_many })).unwrap_err();
        assert_eq!(many_err.code, CatalogError::INVALID_ARGUMENT);
        assert!(many_err.message.contains("16"), "{many_err:?}");

        let over_bytes_err = call_for(&json!({
            "action": "fillFields",
            "fields": [
                { "elementRef": "el-1-1", "value": "a".repeat(16 * 1024) },
                { "elementRef": "el-1-2", "value": "b" }
            ]
        }))
        .unwrap_err();
        assert_eq!(over_bytes_err.code, CatalogError::INVALID_ARGUMENT);
        assert!(over_bytes_err.message.contains("16384"), "{over_bytes_err:?}");

        // CLI JSON parser accepts both elementRef and element_ref alias, rejects both together and invalid JSON without echo.
        let cli_ok =
            cli_fill_fields_of(r#"[{"elementRef":"el-1-1","value":"Alice"},{"element_ref":"el-1-2","value":"Bob"}]"#)
                .unwrap();
        assert_eq!(cli_ok.len(), 2);
        assert_eq!(cli_ok[1].element_ref, "el-1-2");

        for bad in [
            format!("not json {CANARY}"),
            format!(r#"[{{"elementRef":"el-1-1","element_ref":"el-1-1","value":"{CANARY}"}}]"#),
            format!(r#"[{{"elementRef":"el-1-1","value":"{CANARY}","extra":1}}]"#),
            format!(r#"[{{"elementRef":" ","value":"{CANARY}"}}]"#),
            "[]".to_owned(),
        ] {
            let err = cli_fill_fields_of(&bad).unwrap_err();
            assert!(!err.contains(CANARY), "{bad:?} echoed canary: {err}");
        }

        // Batch rendering: success and partial failure.
        let ok_batch = BrowserActionResult {
            ok: true,
            target: BrowserTarget::Isolated,
            tab_ref: Some("tab-1".to_owned()),
            open_tabs: vec!["tab-1".to_owned()],
            url: Some("http://127.0.0.1:3000/form".to_owned()),
            title: Some("Form".to_owned()),
            observation: "Page ready.".to_owned(),
            failure: None,
            completed_count: Some(2),
            failed_index: None,
            failed_ref: None,
            field_results: Some(vec![
                BrowserFillFieldResult {
                    index: 0,
                    element_ref: "el-1-1".to_owned(),
                    status: BrowserFillFieldStatus::Filled,
                    reason: None,
                },
                BrowserFillFieldResult {
                    index: 1,
                    element_ref: "el-1-2".to_owned(),
                    status: BrowserFillFieldStatus::Filled,
                    reason: None,
                },
            ]),
            ..BrowserActionResult::default()
        };
        let ok_text = render_browser_action(&ok_batch);
        assert!(ok_text.contains("Filled: 2 field(s)"), "{ok_text}");

        let partial_batch = BrowserActionResult {
            ok: false,
            completed_count: Some(1),
            failed_index: Some(1),
            failed_ref: Some("el-1-2".to_owned()),
            field_results: Some(vec![
                BrowserFillFieldResult {
                    index: 0,
                    element_ref: "el-1-1".to_owned(),
                    status: BrowserFillFieldStatus::Filled,
                    reason: None,
                },
                BrowserFillFieldResult {
                    index: 1,
                    element_ref: "el-1-2".to_owned(),
                    status: BrowserFillFieldStatus::Failed,
                    reason: Some("element_disabled".to_owned()),
                },
                BrowserFillFieldResult {
                    index: 2,
                    element_ref: "el-1-3".to_owned(),
                    status: BrowserFillFieldStatus::Skipped,
                    reason: None,
                },
            ]),
            ..ok_batch
        };
        let fail_text = render_browser_action(&partial_batch);
        for snippet in [
            "Batch: filled 1/3, failed at field[1] (el-1-2)",
            "  - [0] el-1-1: filled",
            "  - [1] el-1-2: failed (element_disabled)",
            "  - [2] el-1-3: skipped",
        ] {
            assert!(fail_text.contains(snippet), "missing {snippet:?} in:\n{fail_text}");
        }
    }
}
