//! Read-only 6-harness capability config scanners and single pure capability planner (`BCU-07`).
//!
//! One pure function ([`plan_harness_capabilities`]) decides both what the Settings status table
//! reports and what [`crate::Harness::launch_with_capabilities`] passes to each launch, so the
//! status table and actual launched terminal can never disagree (`eval-bcu-06.md` §3.2).
//!
//! All config scanning is strictly read-only: personal harness configs are NEVER written, and
//! secret environment values or tokens are NEVER stored or emitted (only non-secret SHA-256
//! fingerprints, server classifications, and unclassified server counts).

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use cf_proto::{
    CapabilityKind, CapabilityMode, HarnessCapabilityRow, HarnessCapabilityState, HarnessEffectiveIntegration,
    HostCapabilitiesSettings,
};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::HostEnv;

/// Maximum bytes read from any single personal config file during read-only scanning.
const MAX_SCAN_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Standard notice attached to `Native` rows (`eval-bcu-06.md` §3.5).
pub const NATIVE_STOP_NOTICE: &str = "Stop ends the terminal; it does not coordinate a harness's own tool.";

/// Canonical Codex bundled plugins disabled when Codex follows `ConsensFlow` (`eval-bcu-06.md` §2.3).
/// These `-c plugins.<id>.enabled=false` overrides are safe even when the plugin is absent.
pub const CODEX_BUNDLED_PLUGINS: [&str; 4] =
    ["unified-computer-use@openai-bundled", "computer-use", "chrome", "browser"];

/// Default Claude Code browser plugin MCP server IDs suppressed when Browser Use is `ConsensFlow`.
pub const CLAUDE_KNOWN_BROWSER_PLUGINS: [&str; 2] =
    ["plugin:playwright:playwright", "plugin:chrome-devtools-mcp:chrome-devtools"];

/// Which capability a recognized competing MCP server controls.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CompetingServerKind {
    Browser,
    ComputerUse,
    Both,
}

impl CompetingServerKind {
    pub fn matches(self, capability: CapabilityKind) -> bool {
        matches!(
            (self, capability),
            (Self::Both, _)
                | (Self::Browser, CapabilityKind::BrowserUse)
                | (Self::ComputerUse, CapabilityKind::ComputerUse)
        )
    }
}

/// A recognized competing MCP server discovered from a harness's personal config.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DetectedServer {
    /// Configured MCP server name (or Claude plugin server id `plugin:<pkg>:<srv>`).
    pub name: String,
    /// Capability surface(s) this server competes with.
    pub kind: CompetingServerKind,
    /// Short non-secret classifier label (e.g. `@playwright/mcp`, `cua-driver`, `node_repl`).
    pub classifier: String,
    /// True when defined by the user's own config rather than a vendor built-in/bundled plugin.
    pub is_personal: bool,
}

/// Read-only scan result for one harness's personal configuration (`eval-bcu-06.md` §2.3, §3.2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessConfigScan {
    pub harness_id: String,
    /// Stable non-secret SHA-256 hex digest of inspected config inputs for cache invalidation.
    pub config_fingerprint: String,
    /// Active native/personal Browser Use integration paths observed in config.
    pub native_browser_paths: Vec<String>,
    /// Active native/personal Computer Use integration paths observed in config.
    pub native_computer_paths: Vec<String>,
    /// Recognized competing MCP servers (classified by command, args, and known vendor names).
    pub competing_servers: Vec<DetectedServer>,
    /// Count of other enabled MCP servers not classified as browser/desktop control
    /// (`"N other servers, not classified"`, never leaking env vars or secrets).
    pub unclassified_server_count: usize,
    /// Claude Code: `~/.claude.json` `claudeInChromeDefaultEnabled == true`.
    pub claude_in_chrome_enabled: bool,
    /// Claude Code: `computer-use` listed in project `enabledMcpServers` (and not disabled).
    pub claude_computer_use_enabled: bool,
    /// Codex: ChatGPT app bundled plugins (`unified-computer-use@openai-bundled`, `cua_repl`, etc.) present.
    pub codex_has_app_plugins: bool,
    /// Codex: exact `[mcp_servers.*]` names present in `config.toml` (prevents missing-server crash).
    pub codex_present_mcp_servers: Vec<String>,
    /// Codex: `[mcp_servers.node_repl]` exists in `config.toml`.
    pub codex_node_repl_present: bool,
    /// Codex: `node_repl.env.NODE_REPL_TRUSTED_SERVICES` configures `browser`/`sky` or non-empty services.
    pub codex_node_repl_has_trusted_services: bool,
    /// Codex: non-secret service names parsed from `NODE_REPL_TRUSTED_SERVICES` (e.g. `browser`, `sky`).
    pub codex_node_repl_services: Vec<String>,
    /// Muse Code: `MUSE_EXPERIMENTAL_CUA=1` in host env.
    pub muse_cua_gate_active: bool,
    /// Muse Code: saved computer-use start-on preference in `settings.json`.
    pub muse_saved_start_on: bool,
    /// Config files that existed on disk but could not be read or parsed cleanly.
    pub unreadable_configs: Vec<String>,
    /// Subset of `unreadable_configs` that exceeded [`MAX_SCAN_FILE_BYTES`] (4 MiB).
    pub unreadable_oversized: Vec<String>,
}

impl HarnessConfigScan {
    /// Returns a clean empty scan for `harness_id` (used when no home directory is configured).
    pub fn empty(harness_id: &str) -> Self {
        let mut scan = Self {
            harness_id: harness_id.to_owned(),
            config_fingerprint: combined_fingerprint(&[("harness", harness_id), ("state", "empty")]),
            native_browser_paths: Vec::new(),
            native_computer_paths: Vec::new(),
            competing_servers: Vec::new(),
            unclassified_server_count: 0,
            claude_in_chrome_enabled: false,
            claude_computer_use_enabled: false,
            codex_has_app_plugins: false,
            codex_present_mcp_servers: Vec::new(),
            codex_node_repl_present: false,
            codex_node_repl_has_trusted_services: false,
            codex_node_repl_services: Vec::new(),
            muse_cua_gate_active: false,
            muse_saved_start_on: false,
            unreadable_configs: Vec::new(),
            unreadable_oversized: Vec::new(),
        };
        if harness_id == "agy" {
            scan.native_browser_paths.push("subagent:browser".to_owned());
        }
        scan
    }

    fn push_unreadable(&mut self, path: &Path, oversized: bool) {
        let rendered = path.display().to_string();
        if !self.unreadable_configs.contains(&rendered) {
            self.unreadable_configs.push(rendered.clone());
        }
        if oversized && !self.unreadable_oversized.contains(&rendered) {
            self.unreadable_oversized.push(rendered);
        }
    }

    fn push_browser_path(&mut self, path: impl Into<String>) {
        let path = path.into();
        if !self.native_browser_paths.contains(&path) {
            self.native_browser_paths.push(path);
        }
    }

    fn push_computer_path(&mut self, path: impl Into<String>) {
        let path = path.into();
        if !self.native_computer_paths.contains(&path) {
            self.native_computer_paths.push(path);
        }
    }

    fn push_competing(&mut self, server: DetectedServer) {
        if !self.competing_servers.iter().any(|existing| existing.name == server.name && existing.kind == server.kind) {
            self.competing_servers.push(server);
        }
    }

    /// Whether Codex's native browser and computer-use surfaces are coupled on this host.
    pub fn is_codex_coupled(&self) -> bool {
        let node_repl_both = self.codex_node_repl_has_trusted_services
            && ((self.codex_node_repl_services.iter().any(|s| s == "browser")
                && self.codex_node_repl_services.iter().any(|s| s == "sky"))
                || self.codex_node_repl_services.iter().any(|s| s == "custom"));
        self.codex_has_app_plugins || node_repl_both
    }

    /// Whether Muse Code's native browser and computer-use surfaces are coupled on this host.
    pub fn is_muse_coupled(&self) -> bool {
        self.muse_cua_gate_active || self.muse_saved_start_on
    }
}

/// Graphical desktop session availability on the target host (`eval-bcu-06.md` §3.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DesktopSessionKind {
    Interactive,
    NoDisplay,
    Session0,
    Locked,
    Unknown,
}

/// Non-secret host machine metadata consumed by [`plan_harness_capabilities`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MachineFacts {
    pub os: String,
    pub arch: String,
    pub machine_label: String,
    pub desktop: DesktopSessionKind,
    pub harness_installed: bool,
    /// True when the launch folder path contains `%` (or `"` on Windows) so Antigravity's
    /// Windows `PreToolUse` deny hook command cannot be installed safely.
    pub launch_dir_has_percent: bool,
}

/// Local readiness of one ConsensFlow capability engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CapabilityEngineState {
    Ready,
    EngineMissing { detail: String },
    BrowserMissing { detail: String, install_hint: Option<String> },
    PermissionMissing { detail: String, remediation: Option<String> },
    UnsupportedMachine { reason: &'static str, detail: String },
}

/// Local readiness of both ConsensFlow engines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EngineReadiness {
    pub browser: CapabilityEngineState,
    pub computer: CapabilityEngineState,
    /// True ONLY when a real disposable Browser Use engine self-test passed for the current
    /// runtime fingerprint (`eval-bcu-06.md` §3.4 row 9a).
    pub browser_self_test_passed: bool,
    /// True ONLY when a real Computer Use engine self-test passed for the current runtime
    /// fingerprint (`eval-bcu-06.md` §3.4 row 9a).
    pub computer_self_test_passed: bool,
}

impl EngineReadiness {
    /// Both engines statically ready (without self-test yet — reaches `Enabled`, never `Working`).
    pub fn all_ready() -> Self {
        Self {
            browser: CapabilityEngineState::Ready,
            computer: CapabilityEngineState::Ready,
            browser_self_test_passed: false,
            computer_self_test_passed: false,
        }
    }

    /// Both engines statically ready AND self-test verified (can reach `Working` with clean surface probe).
    pub fn all_verified() -> Self {
        Self {
            browser: CapabilityEngineState::Ready,
            computer: CapabilityEngineState::Ready,
            browser_self_test_passed: true,
            computer_self_test_passed: true,
        }
    }

    pub fn for_capability(&self, capability: CapabilityKind) -> &CapabilityEngineState {
        match capability {
            CapabilityKind::BrowserUse => &self.browser,
            CapabilityKind::ComputerUse => &self.computer,
        }
    }

    pub fn self_test_passed(&self, capability: CapabilityKind) -> bool {
        match capability {
            CapabilityKind::BrowserUse => self.browser_self_test_passed,
            CapabilityKind::ComputerUse => self.computer_self_test_passed,
        }
    }
}

/// Result of a zero-cost local `Verify` probe for one harness (`eval-bcu-06.md` §3.3–3.4).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct SurfaceProbeOutcome {
    /// Whether `Verify` has run for the current settings + config fingerprint.
    pub verified: bool,
    /// `Some(Ok(()))` = surface probe confirmed zero competing Browser Use paths;
    /// `Some(Err(why))` = vendor drift (row `9c` -> `nativeDisableFailed`);
    /// `None` = no local zero-cost surface probe exists or probing was skipped safely.
    pub browser_surface_clean: Option<Result<(), String>>,
    /// Same as `browser_surface_clean` for Computer Use.
    pub computer_surface_clean: Option<Result<(), String>>,
    /// True when verifying Codex `node_repl` trusted-service stripping failed; planner falls back
    /// to disabling `node_repl` via `-c mcp_servers.node_repl.enabled=false`.
    pub codex_node_repl_strip_failed: bool,
    /// Optional human-readable note when local surface probing was safely skipped (`NotProbed`).
    pub not_probed_note: Option<String>,
}

impl SurfaceProbeOutcome {
    /// Returns a verified-but-unprobed outcome (`Unverified` / `surfaceNotProbed`) with an
    /// explanatory note (e.g. when probing was skipped to avoid starting personal MCP servers).
    pub fn not_probed(note: impl Into<String>) -> Self {
        Self {
            verified: true,
            browser_surface_clean: None,
            computer_surface_clean: None,
            codex_node_repl_strip_failed: false,
            not_probed_note: Some(note.into()),
        }
    }

    pub fn for_capability(&self, capability: CapabilityKind) -> Option<&Result<(), String>> {
        match capability {
            CapabilityKind::BrowserUse => self.browser_surface_clean.as_ref(),
            CapabilityKind::ComputerUse => self.computer_surface_clean.as_ref(),
        }
    }
}

/// Launch-time capability suppression directives for Claude Code.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClaudeLaunchCapabilities {
    pub no_chrome: bool,
    pub denied_mcp_servers: Vec<String>,
    pub permissions_deny: Vec<String>,
}

/// Launch-time capability suppression directives for Codex.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CodexLaunchCapabilities {
    /// Exact `<key>=<value>` settings appended as `-c <entry>` AFTER member's own args.
    pub config_overrides: Vec<String>,
    /// True when `node_repl` had to be disabled instead of service-stripped.
    pub node_repl_disabled_fallback: bool,
}

/// Launch-time capability suppression directives for Antigravity (`agy`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct AgyLaunchCapabilities {
    /// Write launch-scoped `PreToolUse` deny hook matching `invoke_subagent` (`browser` only).
    pub deny_browser_subagent: bool,
}

/// Launch-time capability suppression directives for Pi.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PiLaunchCapabilities {
    /// Tool exclusion patterns passed via `--exclude-tools`.
    pub exclude_tools: Vec<String>,
}

/// Launch-time capability suppression directives for Muse Code.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MuseLaunchCapabilities {
    /// Set `MUSE_EXPERIMENTAL_CUA=0` in the pane's environment.
    pub disable_experimental_cua: bool,
}

/// Per-launch capability plan consumed by [`crate::Harness::launch_with_capabilities`].
///
/// Default is completely neutral (`Native`/`Native` with zero suppression additions).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchCapabilities {
    pub browser_effective: HarnessEffectiveIntegration,
    pub computer_effective: HarnessEffectiveIntegration,
    pub claude: ClaudeLaunchCapabilities,
    pub codex: CodexLaunchCapabilities,
    pub agy: AgyLaunchCapabilities,
    pub pi: PiLaunchCapabilities,
    pub muse: MuseLaunchCapabilities,
}

impl Default for LaunchCapabilities {
    fn default() -> Self {
        Self {
            browser_effective: HarnessEffectiveIntegration::Native,
            computer_effective: HarnessEffectiveIntegration::Native,
            claude: ClaudeLaunchCapabilities::default(),
            codex: CodexLaunchCapabilities::default(),
            agy: AgyLaunchCapabilities::default(),
            pi: PiLaunchCapabilities::default(),
            muse: MuseLaunchCapabilities::default(),
        }
    }
}

/// Unified output of [`plan_harness_capabilities`]: both the exact launch directives and both
/// Settings status rows (`BrowserUse` and `ComputerUse`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HarnessCapabilityPlan {
    pub launch: LaunchCapabilities,
    pub browser_row: HarnessCapabilityRow,
    pub computer_row: HarnessCapabilityRow,
}

/// Computes a deterministic non-secret SHA-256 hex fingerprint over ordered `(key, value)` pairs.
pub fn combined_fingerprint(parts: &[(&str, &str)]) -> String {
    let mut hasher = Sha256::new();
    for (k, v) in parts {
        hasher.update((k.len() as u64).to_le_bytes());
        hasher.update(k.as_bytes());
        hasher.update((v.len() as u64).to_le_bytes());
        hasher.update(v.as_bytes());
    }
    hex_digest(&hasher.finalize())
}

fn hex_digest(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

/// Classifies an MCP server by its `command` and `args` (not just its configured name)
/// (`eval-bcu-06.md` §2.4).
///
/// Recognizes:
/// - Browser: `@playwright/mcp`, `playwright-mcp`, `chrome-devtools-mcp`, `agent-browser`,
///   `@opencode/browse`
/// - Computer Use: `cua-driver`, `agent-desktop`
pub fn classify_mcp_server(
    name: &str,
    command: Option<&str>,
    args: &[String],
) -> Option<(CompetingServerKind, &'static str)> {
    const BROWSER_SIGNATURES: [&str; 5] =
        ["@playwright/mcp", "playwright-mcp", "chrome-devtools-mcp", "agent-browser", "@opencode/browse"];
    const COMPUTER_SIGNATURES: [&str; 4] = ["cua-driver", "cua_driver", "agent-desktop", "agent_desktop"];

    let mut browser_hit: Option<&'static str> = None;
    let mut computer_hit: Option<&'static str> = None;

    let tokens = command.into_iter().chain(args.iter().map(String::as_str));
    for token in tokens {
        let lower = token.to_ascii_lowercase();
        if browser_hit.is_none() {
            for sig in BROWSER_SIGNATURES {
                if token_matches_signature(&lower, sig) {
                    browser_hit = Some(sig);
                    break;
                }
            }
        }
        if computer_hit.is_none() {
            for sig in COMPUTER_SIGNATURES {
                if token_matches_signature(&lower, sig) {
                    computer_hit = Some(match sig {
                        "cua_driver" => "cua-driver",
                        "agent_desktop" => "agent-desktop",
                        other => other,
                    });
                    break;
                }
            }
        }
    }

    match (browser_hit, computer_hit) {
        (Some(b), Some(_)) => Some((CompetingServerKind::Both, b)),
        (Some(b), None) => Some((CompetingServerKind::Browser, b)),
        (None, Some(c)) => Some((CompetingServerKind::ComputerUse, c)),
        (None, None) => {
            // Fallback for known server names when command/args are absent (e.g. declarative stubs).
            if command.is_none() && args.is_empty() {
                let lower_name = name.to_ascii_lowercase();
                for sig in BROWSER_SIGNATURES {
                    if token_matches_signature(&lower_name, sig) {
                        return Some((CompetingServerKind::Browser, sig));
                    }
                }
                for sig in COMPUTER_SIGNATURES {
                    if token_matches_signature(&lower_name, sig) {
                        let label = match sig {
                            "cua_driver" => "cua-driver",
                            "agent_desktop" => "agent-desktop",
                            other => other,
                        };
                        return Some((CompetingServerKind::ComputerUse, label));
                    }
                }
            }
            None
        }
    }
}

fn token_matches_signature(haystack_lower: &str, needle_lower: &str) -> bool {
    let mut search = haystack_lower;
    while let Some(pos) = search.find(needle_lower) {
        let before = search[..pos].chars().next_back();
        let after = search[pos + needle_lower.len()..].chars().next();
        let start_ok = before.is_none_or(|c| {
            matches!(c, '/' | '\\' | ' ' | '\t' | '=' | '"' | '\'' | ':' | ',')
                || (needle_lower.starts_with('@') && c == '@')
        });
        let end_ok =
            after.is_none_or(|c| matches!(c, '/' | '\\' | '@' | ' ' | '\t' | '=' | '"' | '\'' | ':' | ',' | '.'));
        if start_ok && end_ok {
            return true;
        }
        let next_start = pos + needle_lower.len();
        if next_start >= search.len() {
            break;
        }
        search = &search[next_start..];
    }
    false
}

/// Claude Code `permissions.deny` patterns for one denied MCP server name.
pub fn claude_deny_patterns(server_name: &str) -> Vec<String> {
    if server_name == "claude-in-chrome" {
        return vec!["mcp__claude-in-chrome".to_owned(), "mcp__claude-in-chrome__*".to_owned()];
    }
    if server_name == "computer-use" {
        return vec!["mcp__computer-use".to_owned(), "mcp__computer-use__*".to_owned()];
    }
    if server_name.starts_with("plugin:") {
        let colon_norm = server_name.replace(':', "_");
        let under_norm = colon_norm.replace('-', "_");
        let mut out = vec![format!("mcp__{under_norm}__*")];
        if colon_norm != under_norm {
            out.push(format!("mcp__{colon_norm}__*"));
        }
        return out;
    }
    let sanitized = server_name.replace(':', "_");
    vec![format!("mcp__{sanitized}"), format!("mcp__{sanitized}__*")]
}

/// Pi `--exclude-tools` wildcard pattern for a personal MCP server name.
pub fn pi_exclude_pattern(server_name: &str) -> String {
    let normalized: String =
        server_name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' }).collect();
    format!("mcp__{normalized}__*")
}

/// Reads a single personal config file read-only (bounded) and feeds its content into `hasher`.
enum FileScan {
    Missing,
    Read(String),
    Oversized,
    Unreadable,
}

fn read_config_file(path: &Path, label: &str, hasher: &mut Sha256) -> FileScan {
    hasher.update((label.len() as u64).to_le_bytes());
    hasher.update(label.as_bytes());
    let file = match std::fs::File::open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            hasher.update(b":missing;");
            return FileScan::Missing;
        }
        Err(_) => {
            hasher.update(b":unreadable;");
            return FileScan::Unreadable;
        }
    };
    let mut bytes = Vec::new();
    match file.take(MAX_SCAN_FILE_BYTES + 1).read_to_end(&mut bytes) {
        Ok(n) if n as u64 <= MAX_SCAN_FILE_BYTES => {}
        Ok(_) => {
            hasher.update(b":oversized;");
            return FileScan::Oversized;
        }
        Err(_) => {
            hasher.update(b":unreadable;");
            return FileScan::Unreadable;
        }
    }
    hasher.update(b":bytes:");
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(&bytes);
    hasher.update(b";");
    match String::from_utf8(bytes) {
        Ok(text) => FileScan::Read(text),
        Err(_) => FileScan::Unreadable,
    }
}

/// Scans one harness's personal config files read-only via `env` without mutating anything.
pub fn scan_harness_config(harness_id: &str, env: &HostEnv<'_>, project_dir: Option<&Path>) -> HarnessConfigScan {
    let mut hasher = Sha256::new();
    hasher.update(b"cf4-cap-scan-v1:");
    hasher.update(harness_id.as_bytes());
    hasher.update(b":");

    let mut scan = HarnessConfigScan {
        harness_id: harness_id.to_owned(),
        config_fingerprint: String::new(),
        native_browser_paths: Vec::new(),
        native_computer_paths: Vec::new(),
        competing_servers: Vec::new(),
        unclassified_server_count: 0,
        claude_in_chrome_enabled: false,
        claude_computer_use_enabled: false,
        codex_has_app_plugins: false,
        codex_present_mcp_servers: Vec::new(),
        codex_node_repl_present: false,
        codex_node_repl_has_trusted_services: false,
        codex_node_repl_services: Vec::new(),
        muse_cua_gate_active: false,
        muse_saved_start_on: false,
        unreadable_configs: Vec::new(),
        unreadable_oversized: Vec::new(),
    };

    match harness_id {
        "claude" => scan_claude(&mut scan, env, project_dir, &mut hasher),
        "codex" => scan_codex(&mut scan, env, &mut hasher),
        "agy" => scan_agy(&mut scan, env, &mut hasher),
        "pi" => scan_pi(&mut scan, env, &mut hasher),
        "muse" => scan_muse(&mut scan, env, &mut hasher),
        "devin" => scan_devin(&mut scan, env, &mut hasher),
        _ => {}
    }

    scan.config_fingerprint = hex_digest(&hasher.finalize());
    scan
}

fn json_command_and_args(entry: &Value) -> (Option<&str>, Vec<String>) {
    let command = entry.get("command").and_then(Value::as_str);
    let args = entry
        .get("args")
        .and_then(Value::as_array)
        .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
        .unwrap_or_default();
    (command, args)
}

fn json_server_enabled(entry: &Value) -> bool {
    if entry.get("enabled") == Some(&Value::Bool(false)) {
        return false;
    }
    if entry.get("disabled") == Some(&Value::Bool(true)) {
        return false;
    }
    true
}

fn scan_json_mcp_servers(
    scan: &mut HarnessConfigScan,
    servers: &serde_json::Map<String, Value>,
    disabled_names: &BTreeSet<String>,
    name_prefix: Option<&str>,
    is_personal: bool,
) {
    let mut keys: Vec<&String> = servers.keys().collect();
    keys.sort();
    for name in keys {
        // Personal config files never hold CF4's launch-injected `cf-board` server; classify any
        // user-defined entry named `cf-board` normally so it can never bypass Verify guards.
        if disabled_names.contains(name.as_str()) {
            continue;
        }
        let Some(entry) = servers.get(name) else { continue };
        if !json_server_enabled(entry) {
            continue;
        }
        let full_name = match name_prefix {
            Some(prefix) => format!("{prefix}{name}"),
            None => name.clone(),
        };
        let (command, args) = json_command_and_args(entry);
        if let Some((kind, classifier)) = classify_mcp_server(&full_name, command, &args) {
            if kind.matches(CapabilityKind::BrowserUse) {
                scan.push_browser_path(full_name.clone());
            }
            if kind.matches(CapabilityKind::ComputerUse) {
                scan.push_computer_path(full_name.clone());
            }
            scan.push_competing(DetectedServer {
                name: full_name,
                kind,
                classifier: classifier.to_owned(),
                is_personal,
            });
        } else {
            scan.unclassified_server_count += 1;
        }
    }
}

fn scan_claude(scan: &mut HarnessConfigScan, env: &HostEnv<'_>, project_dir: Option<&Path>, hasher: &mut Sha256) {
    let home = env.profile_or_home();
    let custom_dir = env.path("CLAUDE_CONFIG_DIR");
    let config_dir = custom_dir.clone().unwrap_or_else(|| home.join(".claude"));
    let claude_json_path = match &custom_dir {
        Some(dir) => dir.join(".claude.json"),
        None => home.join(".claude.json"),
    };
    let settings_path = config_dir.join("settings.json");
    let installed_plugins_path = config_dir.join("plugins").join("installed_plugins.json");

    // 1. Inspect `~/.claude.json` (or `$CLAUDE_CONFIG_DIR/.claude.json`).
    match read_config_file(&claude_json_path, "claude.json", hasher) {
        FileScan::Read(text) => match serde_json::from_str::<Value>(&text) {
            Ok(doc) if doc.is_object() => {
                if doc.get("claudeInChromeDefaultEnabled") == Some(&Value::Bool(true)) {
                    scan.claude_in_chrome_enabled = true;
                    scan.push_browser_path("claude-in-chrome");
                }
                let empty_disabled = BTreeSet::new();
                if let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) {
                    scan_json_mcp_servers(scan, servers, &empty_disabled, None, true);
                }
                if let Some(projects) = doc.get("projects").and_then(Value::as_object) {
                    let target_norm = project_dir.map(normalize_path_str);
                    let mut proj_keys: Vec<&String> = projects.keys().collect();
                    proj_keys.sort();
                    for proj_key in proj_keys {
                        if let Some(ref target) = target_norm {
                            if normalize_path_str(Path::new(proj_key)) != *target {
                                continue;
                            }
                        }
                        let Some(proj) = projects.get(proj_key).and_then(Value::as_object) else { continue };
                        let disabled: BTreeSet<String> = proj
                            .get("disabledMcpServers")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect();
                        let enabled: BTreeSet<String> = proj
                            .get("enabledMcpServers")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(|v| v.as_str().map(str::to_owned))
                            .collect();
                        if enabled.contains("computer-use") && !disabled.contains("computer-use") {
                            scan.claude_computer_use_enabled = true;
                            scan.push_computer_path("computer-use");
                        }
                        if enabled.contains("claude-in-chrome") && !disabled.contains("claude-in-chrome") {
                            scan.claude_in_chrome_enabled = true;
                            scan.push_browser_path("claude-in-chrome");
                        }
                        if let Some(servers) = proj.get("mcpServers").and_then(Value::as_object) {
                            scan_json_mcp_servers(scan, servers, &disabled, None, true);
                        }
                    }
                }
            }
            Ok(_) | Err(_) => scan.push_unreadable(&claude_json_path, false),
        },
        FileScan::Oversized => scan.push_unreadable(&claude_json_path, true),
        FileScan::Unreadable => scan.push_unreadable(&claude_json_path, false),
        FileScan::Missing => {}
    }

    // 2. Inspect installed_plugins.json (if present) so enabled plugins can be resolved to manifests.
    let installed_paths: BTreeMap<String, PathBuf> =
        match read_config_file(&installed_plugins_path, "claude.installed_plugins.json", hasher) {
            FileScan::Read(text) => match parse_claude_installed_plugins(&text) {
                Some(paths) => paths,
                None => {
                    scan.push_unreadable(&installed_plugins_path, false);
                    BTreeMap::new()
                }
            },
            FileScan::Oversized => {
                scan.push_unreadable(&installed_plugins_path, true);
                BTreeMap::new()
            }
            FileScan::Unreadable => {
                scan.push_unreadable(&installed_plugins_path, false);
                BTreeMap::new()
            }
            FileScan::Missing => BTreeMap::new(),
        };

    // 3. Inspect `~/.claude/settings.json`.
    match read_config_file(&settings_path, "claude.settings.json", hasher) {
        FileScan::Read(text) => match serde_json::from_str::<Value>(&text) {
            Ok(doc) if doc.is_object() => {
                let empty_disabled = BTreeSet::new();
                if let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) {
                    scan_json_mcp_servers(scan, servers, &empty_disabled, None, true);
                }
                if let Some(enabled_plugins) = doc.get("enabledPlugins").and_then(Value::as_object) {
                    let mut keys: Vec<&String> = enabled_plugins.keys().collect();
                    keys.sort();
                    for plugin_key in keys {
                        if enabled_plugins.get(plugin_key) != Some(&Value::Bool(true)) {
                            continue;
                        }
                        let plugin_short = plugin_key.split('@').next().unwrap_or(plugin_key.as_str());
                        let mut found_from_manifest = false;
                        if let Some(install_path) =
                            installed_paths.get(plugin_key.as_str()).or_else(|| installed_paths.get(plugin_short))
                        {
                            for rel in [".mcp.json", ".claude-plugin/plugin.json", "plugin.json"] {
                                let manifest_path = install_path.join(rel);
                                let label = format!("claude.plugin:{plugin_key}:{rel}");
                                match read_config_file(&manifest_path, &label, hasher) {
                                    FileScan::Read(manifest_text) => {
                                        match serde_json::from_str::<Value>(&manifest_text) {
                                            Ok(manifest) if manifest.is_object() => {
                                                let servers_obj =
                                                    manifest.get("mcpServers").and_then(Value::as_object).or_else(
                                                        || (rel == ".mcp.json").then(|| manifest.as_object()).flatten(),
                                                    );
                                                if let Some(servers) = servers_obj {
                                                    let before = scan.competing_servers.len();
                                                    let prefix = format!("plugin:{plugin_short}:");
                                                    scan_json_mcp_servers(
                                                        scan,
                                                        servers,
                                                        &empty_disabled,
                                                        Some(&prefix),
                                                        false,
                                                    );
                                                    if scan.competing_servers.len() > before {
                                                        found_from_manifest = true;
                                                    }
                                                }
                                            }
                                            Ok(_) | Err(_) => scan.push_unreadable(&manifest_path, false),
                                        }
                                    }
                                    FileScan::Oversized => scan.push_unreadable(&manifest_path, true),
                                    FileScan::Unreadable => scan.push_unreadable(&manifest_path, false),
                                    FileScan::Missing => {}
                                }
                            }
                        }
                        if !found_from_manifest {
                            match plugin_short.to_ascii_lowercase().as_str() {
                                "playwright" => {
                                    let id = "plugin:playwright:playwright".to_owned();
                                    scan.push_browser_path(id.clone());
                                    scan.push_competing(DetectedServer {
                                        name: id,
                                        kind: CompetingServerKind::Browser,
                                        classifier: "@playwright/mcp".to_owned(),
                                        is_personal: false,
                                    });
                                }
                                "chrome-devtools-mcp" | "chrome-devtools" => {
                                    let id = "plugin:chrome-devtools-mcp:chrome-devtools".to_owned();
                                    scan.push_browser_path(id.clone());
                                    scan.push_competing(DetectedServer {
                                        name: id,
                                        kind: CompetingServerKind::Browser,
                                        classifier: "chrome-devtools-mcp".to_owned(),
                                        is_personal: false,
                                    });
                                }
                                _ => {}
                            }
                        }
                    }
                }
            }
            Ok(_) | Err(_) => scan.push_unreadable(&settings_path, false),
        },
        FileScan::Oversized => scan.push_unreadable(&settings_path, true),
        FileScan::Unreadable => scan.push_unreadable(&settings_path, false),
        FileScan::Missing => {}
    }
}

fn parse_claude_installed_plugins(text: &str) -> Option<BTreeMap<String, PathBuf>> {
    let doc = serde_json::from_str::<Value>(text).ok()?;
    let map = doc.get("plugins").and_then(Value::as_object).or_else(|| doc.as_object())?;
    let mut out = BTreeMap::new();
    for (key, val) in map {
        let install_path = match val {
            Value::Array(entries) => {
                entries.iter().find_map(|entry| entry.get("installPath").and_then(Value::as_str)).map(PathBuf::from)
            }
            Value::Object(obj) => obj.get("installPath").and_then(Value::as_str).map(PathBuf::from),
            _ => None,
        };
        if let Some(path) = install_path {
            out.insert(key.clone(), path);
        }
    }
    Some(out)
}

fn normalize_path_str(path: &Path) -> String {
    let raw = path.to_string_lossy().replace('\\', "/");
    raw.trim_end_matches('/').to_owned()
}

fn scan_codex(scan: &mut HarnessConfigScan, env: &HostEnv<'_>, hasher: &mut Sha256) {
    let home = env.profile_or_home();
    let codex_home = env.path("CODEX_HOME").unwrap_or_else(|| home.join(".codex"));
    let config_path = codex_home.join("config.toml");

    let text = match read_config_file(&config_path, "codex.config.toml", hasher) {
        FileScan::Read(text) => text,
        FileScan::Missing => return,
        FileScan::Oversized => {
            scan.push_unreadable(&config_path, true);
            return;
        }
        FileScan::Unreadable => {
            scan.push_unreadable(&config_path, false);
            return;
        }
    };

    let Ok(table) = text.parse::<toml::Table>() else {
        scan.push_unreadable(&config_path, false);
        return;
    };

    // 1. Inspect `[plugins]`.
    if let Some(plugins) = table.get("plugins").and_then(toml::Value::as_table) {
        let mut keys: Vec<&String> = plugins.keys().collect();
        keys.sort();
        for key in keys {
            let Some(val) = plugins.get(key) else { continue };
            let enabled = match val {
                toml::Value::Boolean(b) => *b,
                toml::Value::Table(t) => t.get("enabled").and_then(toml::Value::as_bool).unwrap_or(true),
                _ => true,
            };
            if !enabled {
                continue;
            }
            let lower = key.to_ascii_lowercase();
            if lower == "unified-computer-use@openai-bundled" || lower.contains("unified-computer-use") {
                scan.codex_has_app_plugins = true;
                scan.push_browser_path(format!("plugin:{key}"));
                scan.push_computer_path(format!("plugin:{key}"));
            } else if lower == "computer-use" {
                scan.codex_has_app_plugins = true;
                scan.push_computer_path(format!("plugin:{key}"));
            } else if lower == "chrome" || lower == "browser" {
                scan.codex_has_app_plugins = true;
                scan.push_browser_path(format!("plugin:{key}"));
            }
        }
    }

    // 2. Inspect `[mcp_servers.*]`.
    if let Some(servers) = table.get("mcp_servers").and_then(toml::Value::as_table) {
        let mut keys: Vec<&String> = servers.keys().collect();
        keys.sort();
        for name in keys {
            scan.codex_present_mcp_servers.push(name.clone());
            // Personal `config.toml` never holds CF4's launch-injected `cf-board`; classify any
            // user-defined entry named `cf-board` normally.
            let Some(entry) = servers.get(name).and_then(toml::Value::as_table) else { continue };
            let enabled = entry.get("enabled").and_then(toml::Value::as_bool).unwrap_or(true);
            if !enabled {
                continue;
            }
            if name == "cua_repl" {
                scan.codex_has_app_plugins = true;
                scan.push_browser_path("mcp:cua_repl");
                scan.push_computer_path("mcp:cua_repl");
                scan.push_competing(DetectedServer {
                    name: name.clone(),
                    kind: CompetingServerKind::Both,
                    classifier: "cua_repl".to_owned(),
                    is_personal: false,
                });
                continue;
            }
            if name == "computer-use" {
                scan.push_computer_path("mcp:computer-use");
                scan.push_competing(DetectedServer {
                    name: name.clone(),
                    kind: CompetingServerKind::ComputerUse,
                    classifier: "computer-use".to_owned(),
                    is_personal: false,
                });
                continue;
            }
            if name == "node_repl" {
                scan.codex_node_repl_present = true;
                let services = parse_node_repl_trusted_services(entry);
                if !services.is_empty() {
                    scan.codex_node_repl_has_trusted_services = true;
                    scan.codex_node_repl_services = services.clone();
                    let has_browser = services.iter().any(|s| s == "browser" || s == "custom");
                    let has_sky = services.iter().any(|s| s == "sky" || s == "custom");
                    let kind = match (has_browser, has_sky) {
                        (true, true) => CompetingServerKind::Both,
                        (true, false) => CompetingServerKind::Browser,
                        (false, true) => CompetingServerKind::ComputerUse,
                        (false, false) => CompetingServerKind::Both,
                    };
                    if has_browser {
                        scan.push_browser_path("mcp:node_repl(browser)");
                    }
                    if has_sky {
                        scan.push_computer_path("mcp:node_repl(sky)");
                    }
                    scan.push_competing(DetectedServer {
                        name: name.clone(),
                        kind,
                        classifier: "node_repl".to_owned(),
                        is_personal: false,
                    });
                }
                continue;
            }

            let command = entry.get("command").and_then(toml::Value::as_str);
            let args: Vec<String> = entry
                .get("args")
                .and_then(toml::Value::as_array)
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            if let Some((kind, classifier)) = classify_mcp_server(name, command, &args) {
                if kind.matches(CapabilityKind::BrowserUse) {
                    scan.push_browser_path(format!("mcp:{name}"));
                }
                if kind.matches(CapabilityKind::ComputerUse) {
                    scan.push_computer_path(format!("mcp:{name}"));
                }
                scan.push_competing(DetectedServer {
                    name: name.clone(),
                    kind,
                    classifier: classifier.to_owned(),
                    is_personal: true,
                });
            } else {
                scan.unclassified_server_count += 1;
            }
        }
    }
}

fn parse_node_repl_trusted_services(entry: &toml::Table) -> Vec<String> {
    let Some(env_table) = entry.get("env").and_then(toml::Value::as_table) else {
        return Vec::new();
    };
    let Some(raw) = env_table.get("NODE_REPL_TRUSTED_SERVICES") else {
        return Vec::new();
    };
    let mut services = BTreeSet::new();
    match raw {
        toml::Value::String(text) => {
            let trimmed = text.trim();
            if trimmed.is_empty() || trimmed == "{}" || trimmed == "[]" || trimmed.eq_ignore_ascii_case("null") {
                return Vec::new();
            }
            if let Ok(Value::Object(map)) = serde_json::from_str::<Value>(trimmed) {
                if map.is_empty() {
                    return Vec::new();
                }
                for key in map.keys() {
                    let lower = key.to_ascii_lowercase();
                    if lower.contains("browser") {
                        services.insert("browser".to_owned());
                    } else if lower.contains("sky") || lower.contains("computer") || lower.contains("desktop") {
                        services.insert("sky".to_owned());
                    } else {
                        services.insert("custom".to_owned());
                    }
                }
            } else {
                let lower = trimmed.to_ascii_lowercase();
                if lower.contains("browser") {
                    services.insert("browser".to_owned());
                }
                if lower.contains("sky") || lower.contains("computer") || lower.contains("desktop") {
                    services.insert("sky".to_owned());
                }
                if services.is_empty() {
                    services.insert("custom".to_owned());
                }
            }
        }
        toml::Value::Table(map) => {
            for key in map.keys() {
                let lower = key.to_ascii_lowercase();
                if lower.contains("browser") {
                    services.insert("browser".to_owned());
                } else if lower.contains("sky") || lower.contains("computer") || lower.contains("desktop") {
                    services.insert("sky".to_owned());
                } else {
                    services.insert("custom".to_owned());
                }
            }
        }
        _ => {}
    }
    services.into_iter().collect()
}

fn scan_agy(scan: &mut HarnessConfigScan, env: &HostEnv<'_>, hasher: &mut Sha256) {
    // Antigravity always ships its built-in `browser` subagent when installed.
    scan.push_browser_path("subagent:browser");

    let home = env.profile_or_home();
    let mut candidates = Vec::new();
    if let Some(app_data) = env.path("ANTIGRAVITY_APP_DATA_DIR") {
        candidates.push(app_data.join("mcp_config.json"));
    }
    candidates.push(home.join(".gemini").join("antigravity").join("mcp_config.json"));
    candidates.push(home.join(".gemini").join("antigravity-cli").join("mcp_config.json"));
    candidates.push(env.config_home().join("antigravity").join("mcp_config.json"));

    let mut seen = BTreeSet::new();
    let empty_disabled = BTreeSet::new();
    for (idx, path) in candidates.into_iter().enumerate() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let label = format!("agy.mcp_config.{idx}");
        match read_config_file(&path, &label, hasher) {
            FileScan::Read(text) => match serde_json::from_str::<Value>(&text) {
                Ok(doc) if doc.is_object() => {
                    if let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) {
                        scan_json_mcp_servers(scan, servers, &empty_disabled, None, true);
                    }
                }
                Ok(_) | Err(_) => scan.push_unreadable(&path, false),
            },
            FileScan::Oversized => scan.push_unreadable(&path, true),
            FileScan::Unreadable => scan.push_unreadable(&path, false),
            FileScan::Missing => {}
        }
    }
}

fn scan_pi(scan: &mut HarnessConfigScan, env: &HostEnv<'_>, hasher: &mut Sha256) {
    let home = env.profile_or_home();
    let agent_dir = env.path("PI_CODING_AGENT_DIR").unwrap_or_else(|| home.join(".pi").join("agent"));
    let mcp_path = agent_dir.join("mcp.json");

    match read_config_file(&mcp_path, "pi.mcp.json", hasher) {
        FileScan::Read(text) => match serde_json::from_str::<Value>(&text) {
            Ok(doc) if doc.is_object() => {
                let empty_disabled = BTreeSet::new();
                let servers = doc
                    .get("mcpServers")
                    .and_then(Value::as_object)
                    .or_else(|| doc.get("servers").and_then(Value::as_object));
                if let Some(servers) = servers {
                    scan_json_mcp_servers(scan, servers, &empty_disabled, None, true);
                }
            }
            Ok(_) | Err(_) => scan.push_unreadable(&mcp_path, false),
        },
        FileScan::Oversized => scan.push_unreadable(&mcp_path, true),
        FileScan::Unreadable => scan.push_unreadable(&mcp_path, false),
        FileScan::Missing => {}
    }
}

fn scan_muse(scan: &mut HarnessConfigScan, env: &HostEnv<'_>, hasher: &mut Sha256) {
    let cua_env = env.text("MUSE_EXPERIMENTAL_CUA").unwrap_or_default();
    let gate_active = cua_env.trim() == "1" || cua_env.trim().eq_ignore_ascii_case("true");
    hasher.update(b"muse.env.cua:");
    hasher.update(if gate_active { b"1;" } else { b"0;" });
    if gate_active {
        scan.muse_cua_gate_active = true;
        scan.push_browser_path("muse:browser");
        scan.push_computer_path("muse:cua");
    }

    let home = env.profile_or_home();
    let candidates = [env.config_home().join("muse").join("settings.json"), home.join(".muse").join("settings.json")];
    let mut seen = BTreeSet::new();
    let empty_disabled = BTreeSet::new();
    for (idx, path) in candidates.into_iter().enumerate() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let label = format!("muse.settings.{idx}");
        match read_config_file(&path, &label, hasher) {
            FileScan::Read(text) => match serde_json::from_str::<Value>(&text) {
                Ok(doc) if doc.is_object() => {
                    if muse_has_saved_cua_start_on(&doc) {
                        scan.muse_saved_start_on = true;
                        scan.push_browser_path("muse:browser");
                        scan.push_computer_path("muse:cua");
                    }
                    if let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) {
                        scan_json_mcp_servers(scan, servers, &empty_disabled, None, true);
                    }
                }
                Ok(_) | Err(_) => scan.push_unreadable(&path, false),
            },
            FileScan::Oversized => scan.push_unreadable(&path, true),
            FileScan::Unreadable => scan.push_unreadable(&path, false),
            FileScan::Missing => {}
        }
    }
}

fn muse_has_saved_cua_start_on(doc: &Value) -> bool {
    let bool_at = |obj: &Value, key: &str| obj.get(key) == Some(&Value::Bool(true));
    if bool_at(doc, "computerUseStartOn") || bool_at(doc, "cuaStartOn") {
        return true;
    }
    for section in ["computerUse", "computer_use", "cua", "experimental"] {
        if let Some(sub) = doc.get(section) {
            if bool_at(sub, "startOn")
                || bool_at(sub, "autoStart")
                || bool_at(sub, "enabled")
                || bool_at(sub, "startWithComputerUse")
                || bool_at(sub, "cua")
            {
                return true;
            }
        }
    }
    false
}

fn scan_devin(scan: &mut HarnessConfigScan, env: &HostEnv<'_>, hasher: &mut Sha256) {
    let home = env.profile_or_home();
    let candidates = [env.config_home().join("devin").join("config.json"), home.join(".devin").join("config.json")];
    let mut seen = BTreeSet::new();
    let empty_disabled = BTreeSet::new();
    for (idx, path) in candidates.into_iter().enumerate() {
        if !seen.insert(path.clone()) {
            continue;
        }
        let label = format!("devin.config.{idx}");
        match read_config_file(&path, &label, hasher) {
            FileScan::Read(text) => match serde_json::from_str::<Value>(&text) {
                Ok(doc) if doc.is_object() => {
                    let servers = doc
                        .get("mcpServers")
                        .and_then(Value::as_object)
                        .or_else(|| doc.get("mcp_servers").and_then(Value::as_object));
                    if let Some(servers) = servers {
                        scan_json_mcp_servers(scan, servers, &empty_disabled, None, true);
                    }
                }
                Ok(_) | Err(_) => scan.push_unreadable(&path, false),
            },
            FileScan::Oversized => scan.push_unreadable(&path, true),
            FileScan::Unreadable => scan.push_unreadable(&path, false),
            FileScan::Missing => {}
        }
    }
}

fn harness_display_name(harness_id: &str) -> &'static str {
    match harness_id {
        "claude" => "Claude Code",
        "codex" => "Codex",
        "pi" => "Pi",
        "devin" => "Devin",
        "muse" => "Muse Code",
        "agy" => "Antigravity",
        _ => "this harness",
    }
}

fn codex_server_key_safe(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn has_native_integration(harness_id: &str, capability: CapabilityKind, scan: &HarnessConfigScan) -> bool {
    match (harness_id, capability) {
        // Claude Code ships built-in `claude-in-chrome` and `computer-use`.
        ("claude", CapabilityKind::BrowserUse | CapabilityKind::ComputerUse) => true,
        // Antigravity ships built-in `browser` subagent; Computer Use only if personal server exists.
        ("agy", CapabilityKind::BrowserUse) => true,
        ("agy", CapabilityKind::ComputerUse) => !scan.native_computer_paths.is_empty(),
        // Codex, Pi, Muse, Devin: native paths exist only where detected in config/env.
        (_, CapabilityKind::BrowserUse) => !scan.native_browser_paths.is_empty(),
        (_, CapabilityKind::ComputerUse) => !scan.native_computer_paths.is_empty(),
    }
}

fn active_native_paths(harness_id: &str, capability: CapabilityKind, scan: &HarnessConfigScan) -> Vec<String> {
    let paths = match capability {
        CapabilityKind::BrowserUse => &scan.native_browser_paths,
        CapabilityKind::ComputerUse => &scan.native_computer_paths,
    };
    if !paths.is_empty() {
        return paths.clone();
    }
    match (harness_id, capability) {
        ("claude", CapabilityKind::BrowserUse) => vec!["claude-in-chrome".to_owned()],
        ("claude", CapabilityKind::ComputerUse) => vec!["computer-use".to_owned()],
        ("agy", CapabilityKind::BrowserUse) => vec!["subagent:browser".to_owned()],
        _ => Vec::new(),
    }
}

/// Competing personal servers that cannot be cleanly disabled per launch on this harness.
fn non_disableable_servers(harness_id: &str, capability: CapabilityKind, scan: &HarnessConfigScan) -> Vec<String> {
    let mut blocked = Vec::new();
    for server in &scan.competing_servers {
        if !server.kind.matches(capability) {
            continue;
        }
        let un_suppressible = match (harness_id, capability) {
            // Claude Code suppresses personal/plugin MCP servers via `deniedMcpServers` + `permissions.deny`.
            ("claude", _) => false,
            // Codex suppresses any server present in `config.toml` whose name is valid in `-c` syntax.
            ("codex", _) => !codex_server_key_safe(&server.name),
            // Pi Browser Use excludes passive browser MCP servers via `--exclude-tools` (`T-1409`).
            ("pi", CapabilityKind::BrowserUse) => false,
            // Pi Computer Use: `cua-driver` proactively launches/connects at startup (`T-1409`).
            ("pi", CapabilityKind::ComputerUse) => server.is_personal,
            // Antigravity, Muse Code, Devin: personal competing MCP servers have no per-launch off switch.
            ("agy" | "muse" | "devin", _) => server.is_personal,
            _ => server.is_personal,
        };
        if un_suppressible && !blocked.contains(&server.name) {
            blocked.push(server.name.clone());
        }
    }
    blocked
}

fn is_coupled_mixed_choice(harness_id: &str, settings: HostCapabilitiesSettings, scan: &HarnessConfigScan) -> bool {
    if settings.browser_use == settings.computer_use {
        return false;
    }
    match harness_id {
        "codex" => scan.is_codex_coupled(),
        "muse" => scan.is_muse_coupled(),
        _ => false,
    }
}

fn is_coupled_harness(harness_id: &str, scan: &HarnessConfigScan) -> bool {
    match harness_id {
        "codex" => scan.is_codex_coupled(),
        "muse" => scan.is_muse_coupled(),
        _ => false,
    }
}

fn native_macos_only_blocked(harness_id: &str, capability: CapabilityKind, scan: &HarnessConfigScan, os: &str) -> bool {
    if capability != CapabilityKind::ComputerUse || os == "macos" {
        return false;
    }
    let has_personal =
        scan.competing_servers.iter().any(|s| s.is_personal && s.kind.matches(CapabilityKind::ComputerUse));
    if has_personal {
        return false;
    }
    match harness_id {
        "claude" => true,
        "muse" => scan.is_muse_coupled(),
        _ => false,
    }
}

fn format_unclassified_suffix(count: usize) -> Option<String> {
    match count {
        0 => None,
        1 => Some("1 other server, not classified.".to_owned()),
        n => Some(format!("{n} other servers, not classified.")),
    }
}

fn join_notes(parts: impl IntoIterator<Item = Option<String>>) -> Option<String> {
    let collected: Vec<String> = parts.into_iter().flatten().filter(|s| !s.is_empty()).collect();
    (!collected.is_empty()).then(|| collected.join(" "))
}

/// Evaluates one capability row under `eval-bcu-06.md` §3.4 priority rules 1–9.
fn evaluate_row(
    harness_id: &str,
    capability: CapabilityKind,
    settings: HostCapabilitiesSettings,
    scan: &HarnessConfigScan,
    machine: &MachineFacts,
    engine_probe: &EngineReadiness,
    surface_probe: Option<&SurfaceProbeOutcome>,
) -> HarnessCapabilityRow {
    let display_name = harness_display_name(harness_id);
    let chosen = match capability {
        CapabilityKind::BrowserUse => settings.browser_use,
        CapabilityKind::ComputerUse => settings.computer_use,
    };
    let verified = surface_probe.is_some_and(|p| p.verified);
    let has_native = has_native_integration(harness_id, capability, scan);
    let native_paths = active_native_paths(harness_id, capability, scan);
    let native_conflicts = if native_paths.len() > 1 { native_paths.clone() } else { Vec::new() };
    let fallback_effective =
        if has_native { HarnessEffectiveIntegration::Native } else { HarnessEffectiveIntegration::None };

    let make_row = |effective_integration: HarnessEffectiveIntegration,
                    state: HarnessCapabilityState,
                    reason: &str,
                    remediation: Option<String>,
                    detected_conflicts: Vec<String>| HarnessCapabilityRow {
        harness: harness_id.to_owned(),
        capability,
        chosen,
        effective_integration,
        machine_label: machine.machine_label.clone(),
        state,
        reason: reason.to_owned(),
        remediation,
        needs_relaunch: false,
        detected_conflicts,
    };

    // Rule 1: harness not installed on this machine.
    if !machine.harness_installed {
        return make_row(
            HarnessEffectiveIntegration::None,
            HarnessCapabilityState::Unsupported,
            "harnessNotInstalled",
            Some(format!("Install {display_name} on this host to enable this harness.")),
            Vec::new(),
        );
    }

    // Rules 2–4: chosen == Native.
    if chosen == CapabilityMode::Native {
        // Rule 2: harness has no native path here.
        if !has_native {
            return make_row(
                HarnessEffectiveIntegration::None,
                HarnessCapabilityState::Unsupported,
                "noNativeIntegration",
                format_unclassified_suffix(scan.unclassified_server_count),
                Vec::new(),
            );
        }
        // Rule 3: path present, machine cannot use it.
        if machine.desktop == DesktopSessionKind::Session0 {
            return make_row(
                HarnessEffectiveIntegration::Native,
                HarnessCapabilityState::Unavailable,
                "session0",
                Some(format!("Start the host from the signed-in desktop session. {NATIVE_STOP_NOTICE}")),
                native_conflicts,
            );
        }
        if machine.desktop == DesktopSessionKind::NoDisplay {
            return make_row(
                HarnessEffectiveIntegration::Native,
                HarnessCapabilityState::Unavailable,
                "noDisplay",
                Some(format!(
                    "An interactive display is required for native integration on this host. {NATIVE_STOP_NOTICE}"
                )),
                native_conflicts,
            );
        }
        if native_macos_only_blocked(harness_id, capability, scan, &machine.os) {
            return make_row(
                HarnessEffectiveIntegration::Native,
                HarnessCapabilityState::Unavailable,
                "osNotSupported",
                Some(format!(
                    "Native Computer Use for {display_name} is not supported on {}. {NATIVE_STOP_NOTICE}",
                    machine.os
                )),
                native_conflicts,
            );
        }
        // Rule 4: path present, machine can use it (`Enabled` before Verify, `Unverified` after).
        let state = if verified { HarnessCapabilityState::Unverified } else { HarnessCapabilityState::Enabled };
        let note = join_notes([
            Some(NATIVE_STOP_NOTICE.to_owned()),
            format_unclassified_suffix(scan.unclassified_server_count),
        ]);
        return make_row(HarnessEffectiveIntegration::Native, state, "nativeNotProbed", note, native_conflicts);
    }

    // Rules 5–9: chosen == ConsensFlow.
    // Rule 5: CF4's engine cannot exist on this machine (desktop control with no display or session 0).
    if capability == CapabilityKind::ComputerUse {
        if machine.desktop == DesktopSessionKind::Session0 {
            return make_row(
                fallback_effective,
                HarnessCapabilityState::Unsupported,
                "session0",
                Some("Start the host from the signed-in desktop session.".to_owned()),
                Vec::new(),
            );
        }
        if machine.desktop == DesktopSessionKind::NoDisplay {
            return make_row(
                fallback_effective,
                HarnessCapabilityState::Unsupported,
                "noDisplay",
                Some("Computer Use requires an interactive graphical desktop session.".to_owned()),
                Vec::new(),
            );
        }
    }
    if let CapabilityEngineState::UnsupportedMachine { reason, detail } = engine_probe.for_capability(capability) {
        return make_row(
            fallback_effective,
            HarnessCapabilityState::Unsupported,
            reason,
            Some(detail.clone()),
            Vec::new(),
        );
    }

    // Fail closed whenever any personal config file for this harness could not be read or parsed
    // cleanly (or exceeded the 4 MiB safety limit): we cannot guarantee competing native/personal
    // servers are suppressed, so NEVER claim `ConsensFlow`.
    if !scan.unreadable_configs.is_empty() {
        let files: Vec<String> = scan
            .unreadable_configs
            .iter()
            .map(|p| {
                if scan.unreadable_oversized.contains(p) {
                    format!("{p} (exceeds 4 MiB safety limit)")
                } else {
                    p.clone()
                }
            })
            .collect();
        return make_row(
            HarnessEffectiveIntegration::Native,
            HarnessCapabilityState::Unavailable,
            "configUnreadable",
            Some(format!(
                "Could not read or parse {display_name} config ({}) cleanly (or it exceeds the 4 MiB safety limit). Inspect it or keep Native.",
                files.join(", ")
            )),
            Vec::new(),
        );
    }

    // Fail closed for Antigravity Browser Use on Windows when the launch path contains `%` or `"`,
    // which prevents safely installing the `PreToolUse` deny hook command.
    if harness_id == "agy"
        && capability == CapabilityKind::BrowserUse
        && machine.os == "windows"
        && machine.launch_dir_has_percent
    {
        return make_row(
            HarnessEffectiveIntegration::Native,
            HarnessCapabilityState::Unavailable,
            "hookPathUnsupported",
            Some(
                "Antigravity's browser deny hook cannot be installed on Windows when the launch path contains '%' or '\"'. Move CF4's home folder to a path without '%' or keep Native."
                    .to_owned(),
            ),
            Vec::new(),
        );
    }

    // Rule 6: coupled native integration on mixed choice (`BrowserUse != ComputerUse`).
    if is_coupled_mixed_choice(harness_id, settings, scan) {
        return make_row(
            HarnessEffectiveIntegration::Native,
            HarnessCapabilityState::Unavailable,
            "nativeCoupled",
            Some(format!(
                "Set both Browser Use and Computer Use to ConsensFlow, or both to Native, for {display_name} to follow."
            )),
            native_conflicts,
        );
    }

    // Rule 7: recognized personal competing server that cannot be switched off on this harness.
    let blocked_servers = non_disableable_servers(harness_id, capability, scan);
    if !blocked_servers.is_empty() {
        let remediation = if harness_id == "pi"
            && capability == CapabilityKind::ComputerUse
            && blocked_servers.iter().any(|s| s == "cua-driver" || s == "cua_driver")
        {
            "Set enabled: false for cua-driver in Pi's mcp.json, or keep Native.".to_owned()
        } else if harness_id == "pi" {
            format!("Set enabled: false for {} in Pi's mcp.json, or keep Native.", blocked_servers.join(", "))
        } else {
            format!("Remove {} from {display_name}'s own settings, or keep Native.", blocked_servers.join(", "))
        };
        return make_row(
            HarnessEffectiveIntegration::Native,
            HarnessCapabilityState::Unavailable,
            "personalServerNotDisableable",
            Some(remediation),
            blocked_servers,
        );
    }

    // Rule 8: CF4 engine not ready.
    match engine_probe.for_capability(capability) {
        CapabilityEngineState::Ready => {}
        CapabilityEngineState::EngineMissing { detail } => {
            return make_row(
                fallback_effective,
                HarnessCapabilityState::Unavailable,
                "engineMissing",
                Some(detail.clone()),
                Vec::new(),
            );
        }
        CapabilityEngineState::BrowserMissing { detail, install_hint } => {
            return make_row(
                fallback_effective,
                HarnessCapabilityState::Unavailable,
                "browserMissing",
                Some(install_hint.clone().unwrap_or_else(|| detail.clone())),
                Vec::new(),
            );
        }
        CapabilityEngineState::PermissionMissing { detail, remediation } => {
            return make_row(
                fallback_effective,
                HarnessCapabilityState::Unavailable,
                "permissionMissing",
                Some(remediation.clone().unwrap_or_else(|| detail.clone())),
                Vec::new(),
            );
        }
        CapabilityEngineState::UnsupportedMachine { reason, detail } => {
            return make_row(
                fallback_effective,
                HarnessCapabilityState::Unsupported,
                reason,
                Some(detail.clone()),
                Vec::new(),
            );
        }
    }

    // Rule 9c: Verify surface probe detected vendor drift (competing native path remained enabled).
    if let Some(Err(why)) = surface_probe.and_then(|p| p.for_capability(capability)) {
        return make_row(
            fallback_effective,
            HarnessCapabilityState::Unavailable,
            "nativeDisableFailed",
            Some(why.clone()),
            native_paths,
        );
    }

    // Pi Browser Use special caveat (`T-1409`): excluded browser servers still start passively
    // at launch but cannot be called -> always `Unverified` with explicit startup note.
    if harness_id == "pi" && capability == CapabilityKind::BrowserUse {
        let excluded: Vec<String> = scan
            .competing_servers
            .iter()
            .filter(|s| s.kind.matches(CapabilityKind::BrowserUse))
            .map(|s| s.name.clone())
            .collect();
        if !excluded.is_empty() {
            let note = join_notes([
                Some(format!(
                    "Excluded browser MCP server(s) ({}) still start passively at launch but cannot be called.",
                    excluded.join(", ")
                )),
                format_unclassified_suffix(scan.unclassified_server_count),
            ]);
            return make_row(
                HarnessEffectiveIntegration::ConsensFlow,
                HarnessCapabilityState::Unverified,
                "surfaceNotProbed",
                note,
                Vec::new(),
            );
        }
    }

    // Codex `node_repl` fallback note when trusted-service stripping failed Verify.
    let codex_fallback_note = (harness_id == "codex"
        && scan.codex_node_repl_has_trusted_services
        && surface_probe.is_some_and(|p| p.codex_node_repl_strip_failed))
    .then(|| "Codex's node_repl is off because stripping trusted services could not be verified.".to_owned());

    // Rule 9a / 9b / 9.
    if verified {
        match surface_probe.and_then(|p| p.for_capability(capability)) {
            Some(Ok(())) if engine_probe.self_test_passed(capability) => make_row(
                HarnessEffectiveIntegration::ConsensFlow,
                HarnessCapabilityState::Working,
                "verified",
                join_notes([codex_fallback_note, format_unclassified_suffix(scan.unclassified_server_count)]),
                Vec::new(),
            ),
            Some(Ok(())) => make_row(
                HarnessEffectiveIntegration::ConsensFlow,
                HarnessCapabilityState::Unverified,
                "engineNotSelfTested",
                join_notes([
                    Some("Engine self-test was not executed during local verification.".to_owned()),
                    codex_fallback_note,
                    format_unclassified_suffix(scan.unclassified_server_count),
                ]),
                Vec::new(),
            ),
            Some(Err(why)) => make_row(
                fallback_effective,
                HarnessCapabilityState::Unavailable,
                "nativeDisableFailed",
                Some(why.clone()),
                native_paths,
            ),
            None => make_row(
                HarnessEffectiveIntegration::ConsensFlow,
                HarnessCapabilityState::Unverified,
                "surfaceNotProbed",
                join_notes([
                    surface_probe.and_then(|p| p.not_probed_note.clone()),
                    codex_fallback_note,
                    format_unclassified_suffix(scan.unclassified_server_count),
                ]),
                Vec::new(),
            ),
        }
    } else {
        make_row(
            HarnessEffectiveIntegration::ConsensFlow,
            HarnessCapabilityState::Enabled,
            "launchConfigured",
            join_notes([codex_fallback_note, format_unclassified_suffix(scan.unclassified_server_count)]),
            Vec::new(),
        )
    }
}

/// Single pure planning function deciding BOTH the per-launch suppression directives
/// ([`LaunchCapabilities`]) and the two Settings status rows (`BrowserUse`, `ComputerUse`) for
/// one harness (`eval-bcu-06.md` §3.2).
pub fn plan_harness_capabilities(
    harness_id: &str,
    settings: HostCapabilitiesSettings,
    scan: &HarnessConfigScan,
    machine: &MachineFacts,
    engine_probe: &EngineReadiness,
    surface_probe: Option<&SurfaceProbeOutcome>,
) -> HarnessCapabilityPlan {
    let mut browser_row =
        evaluate_row(harness_id, CapabilityKind::BrowserUse, settings, scan, machine, engine_probe, surface_probe);
    let mut computer_row =
        evaluate_row(harness_id, CapabilityKind::ComputerUse, settings, scan, machine, engine_probe, surface_probe);

    // Coupled host consistency: if both settings are `ConsensFlow` on a coupled harness (Codex or
    // Muse) and one capability successfully follows `ConsensFlow` while the other is `Unavailable`
    // (e.g. `engineMissing` in `alpha.35`), the launch turns off the coupled native integration —
    // so the unavailable sibling row must honestly report `effective_integration = None`, not
    // `Native`. Conversely, if either capability hit `nativeDisableFailed` (vendor drift row 9c)
    // on a coupled harness, stay `Native` for BOTH to preserve the single-integration invariant.
    if is_coupled_harness(harness_id, scan)
        && settings.browser_use == CapabilityMode::ConsensFlow
        && settings.computer_use == CapabilityMode::ConsensFlow
    {
        if browser_row.reason == "nativeDisableFailed" || computer_row.reason == "nativeDisableFailed" {
            if browser_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow {
                browser_row.effective_integration = HarnessEffectiveIntegration::Native;
                browser_row.state = HarnessCapabilityState::Unavailable;
                browser_row.reason = "nativeDisableFailed".to_owned();
                browser_row.remediation = computer_row.remediation.clone();
            }
            if computer_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow {
                computer_row.effective_integration = HarnessEffectiveIntegration::Native;
                computer_row.state = HarnessCapabilityState::Unavailable;
                computer_row.reason = "nativeDisableFailed".to_owned();
                computer_row.remediation = browser_row.remediation.clone();
            }
        } else {
            let browser_cf = browser_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow;
            let computer_cf = computer_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow;
            if browser_cf && !computer_cf && computer_row.effective_integration == HarnessEffectiveIntegration::Native {
                computer_row.effective_integration = HarnessEffectiveIntegration::None;
            }
            if computer_cf && !browser_cf && browser_row.effective_integration == HarnessEffectiveIntegration::Native {
                browser_row.effective_integration = HarnessEffectiveIntegration::None;
            }
        }
    }

    let browser_cf = browser_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow;
    let computer_cf = computer_row.effective_integration == HarnessEffectiveIntegration::ConsensFlow;

    let mut launch = LaunchCapabilities {
        browser_effective: browser_row.effective_integration,
        computer_effective: computer_row.effective_integration,
        ..LaunchCapabilities::default()
    };

    if browser_cf || computer_cf {
        match harness_id {
            "claude" => populate_claude_launch(&mut launch.claude, scan, browser_cf, computer_cf),
            "codex" => populate_codex_launch(
                &mut launch.codex,
                scan,
                browser_cf,
                computer_cf,
                surface_probe.is_some_and(|p| p.codex_node_repl_strip_failed),
            ),
            "agy" if browser_cf => {
                launch.agy.deny_browser_subagent = true;
            }
            "pi" if browser_cf => {
                for server in &scan.competing_servers {
                    if server.kind.matches(CapabilityKind::BrowserUse) {
                        let pat = pi_exclude_pattern(&server.name);
                        if !launch.pi.exclude_tools.contains(&pat) {
                            launch.pi.exclude_tools.push(pat);
                        }
                    }
                }
            }
            "muse" => {
                // Safe on uncoupled hosts for single-capability choice and on coupled hosts when
                // both follow `ConsensFlow`.
                launch.muse.disable_experimental_cua = true;
            }
            _ => {}
        }
    }

    HarnessCapabilityPlan { launch, browser_row, computer_row }
}

fn push_unique(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

fn populate_claude_launch(
    claude: &mut ClaudeLaunchCapabilities,
    scan: &HarnessConfigScan,
    browser_cf: bool,
    computer_cf: bool,
) {
    if browser_cf {
        claude.no_chrome = true;
        push_unique(&mut claude.denied_mcp_servers, "claude-in-chrome".to_owned());
        for known in CLAUDE_KNOWN_BROWSER_PLUGINS {
            push_unique(&mut claude.denied_mcp_servers, known.to_owned());
        }
        for server in &scan.competing_servers {
            if server.kind.matches(CapabilityKind::BrowserUse) {
                push_unique(&mut claude.denied_mcp_servers, server.name.clone());
            }
        }
    }
    if computer_cf {
        push_unique(&mut claude.denied_mcp_servers, "computer-use".to_owned());
        for server in &scan.competing_servers {
            if server.kind.matches(CapabilityKind::ComputerUse) {
                push_unique(&mut claude.denied_mcp_servers, server.name.clone());
            }
        }
    }
    let denied = claude.denied_mcp_servers.clone();
    for server_name in &denied {
        for pattern in claude_deny_patterns(server_name) {
            push_unique(&mut claude.permissions_deny, pattern);
        }
    }
}

fn populate_codex_launch(
    codex: &mut CodexLaunchCapabilities,
    scan: &HarnessConfigScan,
    browser_cf: bool,
    computer_cf: bool,
    strip_failed: bool,
) {
    let coupled = scan.is_codex_coupled();

    // 1. Plugin disables (safe everywhere even when plugins are not installed).
    if coupled || (browser_cf && computer_cf) {
        for plugin in CODEX_BUNDLED_PLUGINS {
            push_unique(&mut codex.config_overrides, format!("plugins.{plugin}.enabled=false"));
        }
    } else if browser_cf {
        for plugin in ["unified-computer-use@openai-bundled", "chrome", "browser"] {
            push_unique(&mut codex.config_overrides, format!("plugins.{plugin}.enabled=false"));
        }
    } else if computer_cf {
        for plugin in ["unified-computer-use@openai-bundled", "computer-use"] {
            push_unique(&mut codex.config_overrides, format!("plugins.{plugin}.enabled=false"));
        }
    }

    // 2. Server overrides ONLY for servers actually present in `config.toml` (avoids Codex's
    //    `"invalid transport"` startup crash on missing servers).
    let present = |name: &str| scan.codex_present_mcp_servers.iter().any(|s| s == name);

    if (computer_cf || coupled) && present("computer-use") {
        push_unique(&mut codex.config_overrides, "mcp_servers.computer-use.enabled=false".to_owned());
    }

    if (browser_cf || computer_cf) && present("cua_repl") {
        push_unique(&mut codex.config_overrides, "mcp_servers.cua_repl.enabled=false".to_owned());
    }

    // Recognized competing personal servers present in `config.toml`.
    for server in &scan.competing_servers {
        if !server.is_personal || !present(&server.name) || !codex_server_key_safe(&server.name) {
            continue;
        }
        let disable = (browser_cf && server.kind.matches(CapabilityKind::BrowserUse))
            || (computer_cf && server.kind.matches(CapabilityKind::ComputerUse));
        if disable {
            push_unique(&mut codex.config_overrides, format!("mcp_servers.{}.enabled=false", server.name));
        }
    }

    // 3. `node_repl`: ONLY when present in `config.toml` AND configured with trusted services.
    //    Preserve generic `node_repl` via `NODE_REPL_TRUSTED_SERVICES="{}"`; fall back to
    //    `enabled=false` only if stripping verification failed. Leave generic `node_repl` untouched.
    if scan.codex_node_repl_present && scan.codex_node_repl_has_trusted_services && present("node_repl") {
        let touches_browser = scan.codex_node_repl_services.iter().any(|s| s == "browser" || s == "custom");
        let touches_sky = scan.codex_node_repl_services.iter().any(|s| s == "sky" || s == "custom");
        if (browser_cf && touches_browser) || (computer_cf && touches_sky) {
            if strip_failed {
                push_unique(&mut codex.config_overrides, "mcp_servers.node_repl.enabled=false".to_owned());
                codex.node_repl_disabled_fallback = true;
            } else {
                push_unique(
                    &mut codex.config_overrides,
                    "mcp_servers.node_repl.env.NODE_REPL_TRUSTED_SERVICES=\"{}\"".to_owned(),
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mac_machine(installed: bool) -> MachineFacts {
        MachineFacts {
            os: "macos".to_owned(),
            arch: "aarch64".to_owned(),
            machine_label: "studio (macos/aarch64)".to_owned(),
            desktop: DesktopSessionKind::Interactive,
            harness_installed: installed,
            launch_dir_has_percent: false,
        }
    }

    fn linux_headless_machine() -> MachineFacts {
        MachineFacts {
            os: "linux".to_owned(),
            arch: "x86_64".to_owned(),
            machine_label: "box (linux/x86_64)".to_owned(),
            desktop: DesktopSessionKind::NoDisplay,
            harness_installed: true,
            launch_dir_has_percent: false,
        }
    }

    fn win_session0_machine() -> MachineFacts {
        MachineFacts {
            os: "windows".to_owned(),
            arch: "x86_64".to_owned(),
            machine_label: "winbox (windows/x86_64)".to_owned(),
            desktop: DesktopSessionKind::Session0,
            harness_installed: true,
            launch_dir_has_percent: false,
        }
    }

    fn settings(browser: CapabilityMode, computer: CapabilityMode) -> HostCapabilitiesSettings {
        HostCapabilitiesSettings { browser_use: browser, computer_use: computer, revision: 1 }
    }

    #[test]
    fn server_classification_uses_command_and_args_and_never_leaks_secrets() {
        assert_eq!(
            classify_mcp_server(
                "my-pw",
                Some("npx"),
                &["-y".into(), "@playwright/mcp@0.0.87".into(), "--extension".into()]
            ),
            Some((CompetingServerKind::Browser, "@playwright/mcp"))
        );
        assert_eq!(
            classify_mcp_server("cdt", Some("npx"), &["chrome-devtools-mcp@latest".into(), "--autoConnect".into()]),
            Some((CompetingServerKind::Browser, "chrome-devtools-mcp"))
        );
        assert_eq!(
            classify_mcp_server("ab", Some("/opt/bin/agent-browser"), &[]),
            Some((CompetingServerKind::Browser, "agent-browser"))
        );
        assert_eq!(
            classify_mcp_server("oc", Some("npx"), &["@opencode/browse".into()]),
            Some((CompetingServerKind::Browser, "@opencode/browse"))
        );
        assert_eq!(
            classify_mcp_server("desk", Some("cua-driver"), &["mcp".into()]),
            Some((CompetingServerKind::ComputerUse, "cua-driver"))
        );
        assert_eq!(
            classify_mcp_server("ad", Some("/usr/local/bin/agent-desktop.exe"), &[]),
            Some((CompetingServerKind::ComputerUse, "agent-desktop"))
        );
        assert_eq!(
            classify_mcp_server("postgres", Some("npx"), &["@modelcontextprotocol/server-postgres".into()]),
            None
        );
    }

    #[test]
    fn claude_scanner_and_all_four_mode_combinations_are_per_capability_independent() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let proj = home.join("work/demo");
        std::fs::create_dir_all(home.join(".claude/plugins/pw-dir/.claude-plugin")).unwrap();
        std::fs::write(
            home.join(".claude.json"),
            serde_json::json!({
                "claudeInChromeDefaultEnabled": true,
                "mcpServers": {
                    "personal-pw": { "command": "npx", "args": ["-y", "@playwright/mcp"], "env": { "SECRET_TOKEN": "sk-never-leak" } },
                    "personal-desk": { "command": "agent-desktop", "args": ["mcp"] },
                    "github": { "command": "npx", "args": ["github-mcp"], "env": { "GH_TOKEN": "ghp_secret" } }
                },
                "projects": {
                    proj.to_string_lossy().as_ref(): {
                        "enabledMcpServers": ["computer-use"],
                        "disabledMcpServers": []
                    }
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            home.join(".claude/plugins/pw-dir/.mcp.json"),
            serde_json::json!({
                "playwright": { "command": "npx", "args": ["-y", "@playwright/mcp"] }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            home.join(".claude/plugins/installed_plugins.json"),
            serde_json::json!({
                "plugins": {
                    "playwright@claude-plugins-official": [{ "installPath": home.join(".claude/plugins/pw-dir") }]
                }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            home.join(".claude/settings.json"),
            serde_json::json!({
                "enabledPlugins": {
                    "playwright@claude-plugins-official": true,
                    "chrome-devtools-mcp@claude-plugins-official": true
                }
            })
            .to_string(),
        )
        .unwrap();

        let env = HostEnv::empty(home).with_windows(false);
        let scan = scan_harness_config("claude", &env, Some(&proj));
        assert!(scan.claude_in_chrome_enabled);
        assert!(scan.claude_computer_use_enabled);
        assert_eq!(scan.unclassified_server_count, 1);
        assert!(!format!("{scan:?}").contains("sk-never-leak"));
        assert!(!format!("{scan:?}").contains("ghp_secret"));

        let machine = mac_machine(true);
        let ready = EngineReadiness::all_ready();

        // 1. Native / Native: zero suppressions, duplicate native paths flagged, Stop notice present.
        let nn = plan_harness_capabilities(
            "claude",
            settings(CapabilityMode::Native, CapabilityMode::Native),
            &scan,
            &machine,
            &ready,
            None,
        );
        assert!(!nn.launch.claude.no_chrome);
        assert!(nn.launch.claude.denied_mcp_servers.is_empty());
        assert_eq!(nn.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(nn.browser_row.state, HarnessCapabilityState::Enabled);
        assert!(nn.browser_row.detected_conflicts.len() >= 3, "{:?}", nn.browser_row.detected_conflicts);
        assert!(nn.browser_row.remediation.as_deref().unwrap_or_default().contains(NATIVE_STOP_NOTICE));

        // 2. CF / Native: suppresses browser only; leaves computer-use untouched.
        let cn = plan_harness_capabilities(
            "claude",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &scan,
            &machine,
            &ready,
            None,
        );
        assert!(cn.launch.claude.no_chrome);
        assert!(cn.launch.claude.denied_mcp_servers.contains(&"claude-in-chrome".to_owned()));
        assert!(cn.launch.claude.denied_mcp_servers.contains(&"plugin:playwright:playwright".to_owned()));
        assert!(cn.launch.claude.denied_mcp_servers.contains(&"plugin:chrome-devtools-mcp:chrome-devtools".to_owned()));
        assert!(cn.launch.claude.denied_mcp_servers.contains(&"personal-pw".to_owned()));
        assert!(!cn.launch.claude.denied_mcp_servers.contains(&"computer-use".to_owned()));
        assert!(!cn.launch.claude.denied_mcp_servers.contains(&"personal-desk".to_owned()));
        assert_eq!(cn.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(cn.computer_row.effective_integration, HarnessEffectiveIntegration::Native);

        // 3. Native / CF: suppresses computer-use + personal-desk only; leaves chrome/browser untouched.
        let nc = plan_harness_capabilities(
            "claude",
            settings(CapabilityMode::Native, CapabilityMode::ConsensFlow),
            &scan,
            &machine,
            &ready,
            None,
        );
        assert!(!nc.launch.claude.no_chrome);
        assert!(nc.launch.claude.denied_mcp_servers.contains(&"computer-use".to_owned()));
        assert!(nc.launch.claude.denied_mcp_servers.contains(&"personal-desk".to_owned()));
        assert!(!nc.launch.claude.denied_mcp_servers.contains(&"claude-in-chrome".to_owned()));
        assert_eq!(nc.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(nc.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);

        // 4. CF / CF: suppresses both.
        let cc = plan_harness_capabilities(
            "claude",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &scan,
            &machine,
            &ready,
            None,
        );
        assert!(cc.launch.claude.no_chrome);
        assert!(cc.launch.claude.denied_mcp_servers.contains(&"claude-in-chrome".to_owned()));
        assert!(cc.launch.claude.denied_mcp_servers.contains(&"computer-use".to_owned()));
        assert!(cc.launch.claude.permissions_deny.contains(&"mcp__claude-in-chrome".to_owned()));
        assert!(cc.launch.claude.permissions_deny.contains(&"mcp__plugin_playwright_playwright__*".to_owned()));
        assert!(cc.launch.claude.permissions_deny.contains(&"mcp__computer-use".to_owned()));
    }

    #[test]
    fn codex_coupled_mixed_choice_stays_native_and_missing_servers_are_never_overridden() {
        let tmp = tempfile::tempdir().unwrap();
        let codex_home = tmp.path().join(".codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        // Coupled host: ChatGPT app plugin + node_repl with browser+sky, NO computer-use server.
        std::fs::write(
            codex_home.join("config.toml"),
            r#"
[plugins."unified-computer-use@openai-bundled"]
enabled = true

[mcp_servers.node_repl]
command = "/Applications/ChatGPT.app/Contents/Resources/cua_node/bin/node_repl"
[mcp_servers.node_repl.env]
NODE_REPL_TRUSTED_SERVICES = '{"browser":{"pipe":"/tmp/p"},"sky":{"pipe":"/tmp/s"}}'

[mcp_servers.my-pw]
command = "npx"
args = ["-y", "@playwright/mcp"]

[mcp_servers.unrelated]
command = "npx"
args = ["some-other-mcp"]
"#,
        )
        .unwrap();

        let env = HostEnv::empty(tmp.path()).with_windows(false);
        let scan = scan_harness_config("codex", &env, None);
        assert!(scan.codex_has_app_plugins);
        assert!(scan.codex_node_repl_present);
        assert!(scan.codex_node_repl_has_trusted_services);
        assert!(scan.is_codex_coupled());
        assert_eq!(scan.unclassified_server_count, 1);

        let machine = mac_machine(true);
        let ready = EngineReadiness::all_ready();

        // Mixed choice CF / Native -> stays Native for both, Browser row Unavailable + nativeCoupled.
        let cn = plan_harness_capabilities(
            "codex",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &scan,
            &machine,
            &ready,
            None,
        );
        assert!(cn.launch.codex.config_overrides.is_empty());
        assert_eq!(cn.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(cn.browser_row.state, HarnessCapabilityState::Unavailable);
        assert_eq!(cn.browser_row.reason, "nativeCoupled");
        assert_eq!(
            cn.browser_row.remediation.as_deref(),
            Some("Set both Browser Use and Computer Use to ConsensFlow, or both to Native, for Codex to follow.")
        );
        assert_eq!(cn.computer_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(cn.computer_row.state, HarnessCapabilityState::Enabled);

        // Mixed choice Native / CF -> stays Native for both, Computer row Unavailable + nativeCoupled.
        let nc = plan_harness_capabilities(
            "codex",
            settings(CapabilityMode::Native, CapabilityMode::ConsensFlow),
            &scan,
            &machine,
            &ready,
            None,
        );
        assert!(nc.launch.codex.config_overrides.is_empty());
        assert_eq!(nc.computer_row.reason, "nativeCoupled");
        assert_eq!(nc.computer_row.effective_integration, HarnessEffectiveIntegration::Native);

        // Both CF -> follows! Strips node_repl trusted services, disables present personal server,
        // and NEVER emits missing `mcp_servers.computer-use.enabled=false`.
        let cc = plan_harness_capabilities(
            "codex",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &scan,
            &machine,
            &ready,
            None,
        );
        assert_eq!(cc.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(cc.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert!(cc
            .launch
            .codex
            .config_overrides
            .contains(&"plugins.unified-computer-use@openai-bundled.enabled=false".to_owned()));
        assert!(cc.launch.codex.config_overrides.contains(&"mcp_servers.my-pw.enabled=false".to_owned()));
        assert!(cc
            .launch
            .codex
            .config_overrides
            .contains(&"mcp_servers.node_repl.env.NODE_REPL_TRUSTED_SERVICES=\"{}\"".to_owned()));
        assert!(
            !cc.launch.codex.config_overrides.iter().any(|o| o.contains("mcp_servers.computer-use")),
            "missing computer-use server must NOT be overridden: {:?}",
            cc.launch.codex.config_overrides
        );
        assert!(!cc.launch.codex.config_overrides.iter().any(|o| o.contains("node_repl.enabled=false")));

        // If Verify probe reports node_repl stripping failed, fall back to disabling node_repl.
        let probe = SurfaceProbeOutcome {
            verified: true,
            browser_surface_clean: Some(Ok(())),
            computer_surface_clean: Some(Ok(())),
            codex_node_repl_strip_failed: true,
            not_probed_note: None,
        };
        let fallback = plan_harness_capabilities(
            "codex",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &scan,
            &machine,
            &ready,
            Some(&probe),
        );
        assert!(fallback.launch.codex.node_repl_disabled_fallback);
        assert!(fallback.launch.codex.config_overrides.contains(&"mcp_servers.node_repl.enabled=false".to_owned()));
        assert!(fallback.browser_row.remediation.as_deref().unwrap_or_default().contains("node_repl is off"));
    }

    #[test]
    fn codex_generic_node_repl_without_trusted_services_is_left_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let codex_home = tmp.path().join(".codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::write(
            codex_home.join("config.toml"),
            r#"
[mcp_servers.node_repl]
command = "/usr/local/bin/node_repl"
[mcp_servers.node_repl.env]
NODE_REPL_TRUSTED_SERVICES = "{}"
"#,
        )
        .unwrap();

        let env = HostEnv::empty(tmp.path()).with_windows(false);
        let scan = scan_harness_config("codex", &env, None);
        assert!(scan.codex_node_repl_present);
        assert!(!scan.codex_node_repl_has_trusted_services);
        assert!(!scan.is_codex_coupled());

        let plan = plan_harness_capabilities(
            "codex",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &scan,
            &mac_machine(true),
            &EngineReadiness::all_ready(),
            None,
        );
        assert_eq!(plan.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert!(
            !plan.launch.codex.config_overrides.iter().any(|o| o.contains("node_repl")),
            "generic node_repl must stay untouched: {:?}",
            plan.launch.codex.config_overrides
        );
    }

    #[test]
    fn pi_excludes_passive_browser_servers_as_unverified_and_blocks_cua_driver() {
        let tmp = tempfile::tempdir().unwrap();
        let pi_dir = tmp.path().join(".pi/agent");
        std::fs::create_dir_all(&pi_dir).unwrap();
        std::fs::write(
            pi_dir.join("mcp.json"),
            serde_json::json!({
                "mcpServers": {
                    "playwright": { "command": "npx", "args": ["-y", "@playwright/mcp", "--extension"] },
                    "chrome-devtools": { "command": "npx", "args": ["chrome-devtools-mcp", "--autoConnect"] },
                    "cua-driver": { "command": "cua-driver", "args": ["mcp"] },
                    "disabled-pw": { "command": "npx", "args": ["-y", "@playwright/mcp"], "enabled": false },
                    "other": { "command": "npx", "args": ["other-server"] }
                }
            })
            .to_string(),
        )
        .unwrap();

        let env = HostEnv::empty(tmp.path()).with_windows(false);
        let scan = scan_harness_config("pi", &env, None);
        assert_eq!(scan.unclassified_server_count, 1);
        assert!(!scan.competing_servers.iter().any(|s| s.name == "disabled-pw"));

        let plan = plan_harness_capabilities(
            "pi",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &scan,
            &mac_machine(true),
            &EngineReadiness::all_ready(),
            None,
        );
        assert_eq!(plan.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(plan.browser_row.state, HarnessCapabilityState::Unverified);
        assert!(plan.browser_row.remediation.as_deref().unwrap_or_default().contains("passively"));
        assert_eq!(plan.launch.pi.exclude_tools, ["mcp__chrome_devtools__*", "mcp__playwright__*"]);

        assert_eq!(plan.computer_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(plan.computer_row.state, HarnessCapabilityState::Unavailable);
        assert_eq!(plan.computer_row.reason, "personalServerNotDisableable");
        assert_eq!(
            plan.computer_row.remediation.as_deref(),
            Some("Set enabled: false for cua-driver in Pi's mcp.json, or keep Native.")
        );

        // Once cua-driver is disabled in mcp.json, Pi Computer Use follows ConsensFlow cleanly.
        std::fs::write(
            pi_dir.join("mcp.json"),
            serde_json::json!({
                "mcpServers": {
                    "cua-driver": { "command": "cua-driver", "args": ["mcp"], "enabled": false }
                }
            })
            .to_string(),
        )
        .unwrap();
        let clean_scan = scan_harness_config("pi", &env, None);
        let clean_plan = plan_harness_capabilities(
            "pi",
            settings(CapabilityMode::Native, CapabilityMode::ConsensFlow),
            &clean_scan,
            &mac_machine(true),
            &EngineReadiness::all_ready(),
            None,
        );
        assert_eq!(clean_plan.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(clean_plan.computer_row.state, HarnessCapabilityState::Enabled);
    }

    #[test]
    fn muse_coupled_when_gate_set_and_uncoupled_when_unset() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let ready = EngineReadiness::all_ready();
        let machine = mac_machine(true);

        // Gate unset: single-capability CF works and sets MUSE_EXPERIMENTAL_CUA=0.
        let env_unset = HostEnv::empty(home).with_windows(false);
        let scan_unset = scan_harness_config("muse", &env_unset, None);
        assert!(!scan_unset.is_muse_coupled());
        let cn = plan_harness_capabilities(
            "muse",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &scan_unset,
            &machine,
            &ready,
            None,
        );
        assert_eq!(cn.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert!(cn.launch.muse.disable_experimental_cua);

        // Gate set to 1: mixed choice stays Native (`nativeCoupled`), both CF follows.
        let lookup = |name: &str| (name == "MUSE_EXPERIMENTAL_CUA").then(|| PathBuf::from("1"));
        let env_set = HostEnv::new(home, &lookup).with_windows(false);
        let scan_set = scan_harness_config("muse", &env_set, None);
        assert!(scan_set.is_muse_coupled());
        let mixed = plan_harness_capabilities(
            "muse",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &scan_set,
            &machine,
            &ready,
            None,
        );
        assert_eq!(mixed.browser_row.state, HarnessCapabilityState::Unavailable);
        assert_eq!(mixed.browser_row.reason, "nativeCoupled");
        assert!(!mixed.launch.muse.disable_experimental_cua);
        let both = plan_harness_capabilities(
            "muse",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &scan_set,
            &machine,
            &ready,
            None,
        );
        assert_eq!(both.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert!(both.launch.muse.disable_experimental_cua);
    }

    #[test]
    fn devin_and_agy_handle_clean_and_personal_server_conflict_plus_headless_and_session0() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let env = HostEnv::empty(home).with_windows(false);
        let ready = EngineReadiness::all_ready();

        // Clean Devin -> Native Unsupported (noNativeIntegration); ConsensFlow Enabled -> Unverified after Verify.
        let devin_clean = scan_harness_config("devin", &env, None);
        let nn = plan_harness_capabilities(
            "devin",
            settings(CapabilityMode::Native, CapabilityMode::Native),
            &devin_clean,
            &mac_machine(true),
            &ready,
            None,
        );
        assert_eq!(nn.browser_row.state, HarnessCapabilityState::Unsupported);
        assert_eq!(nn.browser_row.reason, "noNativeIntegration");
        let cc = plan_harness_capabilities(
            "devin",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &devin_clean,
            &mac_machine(true),
            &ready,
            None,
        );
        assert_eq!(cc.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(cc.browser_row.state, HarnessCapabilityState::Enabled);

        // Devin with personal browser MCP -> personalServerNotDisableable under ConsensFlow.
        std::fs::create_dir_all(home.join(".config/devin")).unwrap();
        std::fs::write(
            home.join(".config/devin/config.json"),
            serde_json::json!({
                "api_key": "secret-devin-key",
                "mcpServers": {
                    "pw": { "command": "npx", "args": ["-y", "@playwright/mcp"] }
                }
            })
            .to_string(),
        )
        .unwrap();
        let devin_conflict = scan_harness_config("devin", &env, None);
        assert!(!format!("{devin_conflict:?}").contains("secret-devin-key"));
        let blocked = plan_harness_capabilities(
            "devin",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &devin_conflict,
            &mac_machine(true),
            &ready,
            None,
        );
        assert_eq!(blocked.browser_row.state, HarnessCapabilityState::Unavailable);
        assert_eq!(blocked.browser_row.reason, "personalServerNotDisableable");
        assert_eq!(blocked.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(blocked.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);

        // Clean Agy -> BrowserUse ConsensFlow enables deny hook; ComputerUse clean; headless Linux & Win Session0 computer unsupported.
        let agy_clean = scan_harness_config("agy", &env, None);
        let agy_cf = plan_harness_capabilities(
            "agy",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &agy_clean,
            &mac_machine(true),
            &ready,
            None,
        );
        assert!(agy_cf.launch.agy.deny_browser_subagent);
        assert_eq!(agy_cf.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(agy_cf.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);

        let agy_linux = plan_harness_capabilities(
            "agy",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &agy_clean,
            &linux_headless_machine(),
            &ready,
            None,
        );
        assert_eq!(agy_linux.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(agy_linux.computer_row.state, HarnessCapabilityState::Unsupported);
        assert_eq!(agy_linux.computer_row.reason, "noDisplay");

        let agy_win0 = plan_harness_capabilities(
            "agy",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &agy_clean,
            &win_session0_machine(),
            &ready,
            None,
        );
        assert_eq!(agy_win0.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(agy_win0.computer_row.state, HarnessCapabilityState::Unsupported);
        assert_eq!(agy_win0.computer_row.reason, "session0");
    }

    #[test]
    fn all_six_harnesses_across_all_four_mode_combinations_are_deterministic_and_consistent() {
        let ready = EngineReadiness::all_ready();
        let machine = mac_machine(true);
        let modes = [
            (CapabilityMode::Native, CapabilityMode::Native),
            (CapabilityMode::ConsensFlow, CapabilityMode::Native),
            (CapabilityMode::Native, CapabilityMode::ConsensFlow),
            (CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
        ];

        for meta in crate::all_meta() {
            let scan = HarnessConfigScan::empty(meta.id);
            for (browser_mode, computer_mode) in modes {
                let plan = plan_harness_capabilities(
                    meta.id,
                    settings(browser_mode, computer_mode),
                    &scan,
                    &machine,
                    &ready,
                    None,
                );
                assert_eq!(plan.browser_row.harness, meta.id);
                assert_eq!(plan.computer_row.harness, meta.id);
                assert_eq!(plan.browser_row.capability, CapabilityKind::BrowserUse);
                assert_eq!(plan.computer_row.capability, CapabilityKind::ComputerUse);
                assert_eq!(plan.browser_row.chosen, browser_mode);
                assert_eq!(plan.computer_row.chosen, computer_mode);
                assert_eq!(plan.launch.browser_effective, plan.browser_row.effective_integration);
                assert_eq!(plan.launch.computer_effective, plan.computer_row.effective_integration);

                if browser_mode == CapabilityMode::ConsensFlow {
                    assert_eq!(plan.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
                } else {
                    assert_ne!(plan.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
                }
                if computer_mode == CapabilityMode::ConsensFlow {
                    assert_eq!(plan.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
                } else {
                    assert_ne!(plan.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
                }
            }
        }
    }

    #[test]
    fn unreadable_oversized_and_malformed_configs_fail_closed_under_consensflow() {
        let ready = EngineReadiness::all_verified();
        let machine = mac_machine(true);

        // 1. Oversized (> 4 MiB) valid Pi `mcp.json` containing Playwright MUST fail closed
        //    instead of silently emitting zero `--exclude-tools` and claiming `ConsensFlow`!
        let tmp_pi = tempfile::tempdir().unwrap();
        let pi_dir = tmp_pi.path().join(".pi/agent");
        std::fs::create_dir_all(&pi_dir).unwrap();
        let pad = " ".repeat((MAX_SCAN_FILE_BYTES as usize) + 64);
        let oversized_mcp = format!(
            r#"{{"mcpServers":{{"pw":{{"command":"npx","args":["-y","@playwright/mcp"]}}}},"padding":"{pad}"}}"#
        );
        assert!(oversized_mcp.len() as u64 > MAX_SCAN_FILE_BYTES);
        std::fs::write(pi_dir.join("mcp.json"), oversized_mcp).unwrap();

        let pi_env = HostEnv::empty(tmp_pi.path()).with_windows(false);
        let pi_scan = scan_harness_config("pi", &pi_env, None);
        assert_eq!(pi_scan.unreadable_configs.len(), 1);
        assert_eq!(pi_scan.unreadable_oversized.len(), 1);
        let pi_plan = plan_harness_capabilities(
            "pi",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &pi_scan,
            &machine,
            &ready,
            None,
        );
        assert_eq!(pi_plan.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(pi_plan.browser_row.state, HarnessCapabilityState::Unavailable);
        assert_eq!(pi_plan.browser_row.reason, "configUnreadable");
        assert!(pi_plan.browser_row.remediation.as_deref().unwrap_or_default().contains("4 MiB"));
        assert_eq!(pi_plan.launch.browser_effective, HarnessEffectiveIntegration::Native);
        assert_eq!(pi_plan.launch.computer_effective, HarnessEffectiveIntegration::Native);
        assert!(pi_plan.launch.pi.exclude_tools.is_empty());

        // 2. Malformed Codex `config.toml` MUST fail closed!
        let tmp_codex = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp_codex.path().join(".codex")).unwrap();
        std::fs::write(tmp_codex.path().join(".codex/config.toml"), "[mcp_servers.pw\ncommand = \n").unwrap();
        let codex_env = HostEnv::empty(tmp_codex.path()).with_windows(false);
        let codex_scan = scan_harness_config("codex", &codex_env, None);
        assert_eq!(codex_scan.unreadable_configs.len(), 1);
        let codex_plan = plan_harness_capabilities(
            "codex",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &codex_scan,
            &machine,
            &ready,
            None,
        );
        assert_eq!(codex_plan.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(codex_plan.browser_row.state, HarnessCapabilityState::Unavailable);
        assert_eq!(codex_plan.browser_row.reason, "configUnreadable");
        assert!(codex_plan.browser_row.remediation.as_deref().unwrap_or_default().contains("config.toml"));
        assert_eq!(codex_plan.launch.browser_effective, HarnessEffectiveIntegration::Native);
        assert!(codex_plan.launch.codex.config_overrides.is_empty());

        // 3. Malformed Claude `settings.json` MUST fail closed!
        let tmp_claude = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp_claude.path().join(".claude")).unwrap();
        std::fs::write(tmp_claude.path().join(".claude/settings.json"), "{not-valid-json").unwrap();
        let claude_env = HostEnv::empty(tmp_claude.path()).with_windows(false);
        let claude_scan = scan_harness_config("claude", &claude_env, None);
        assert_eq!(claude_scan.unreadable_configs.len(), 1);
        let claude_plan = plan_harness_capabilities(
            "claude",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &claude_scan,
            &machine,
            &ready,
            None,
        );
        assert_eq!(claude_plan.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(claude_plan.browser_row.state, HarnessCapabilityState::Unavailable);
        assert_eq!(claude_plan.browser_row.reason, "configUnreadable");
        assert!(claude_plan.browser_row.remediation.as_deref().unwrap_or_default().contains("settings.json"));
        assert_eq!(claude_plan.computer_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(claude_plan.computer_row.reason, "configUnreadable");
        assert_eq!(claude_plan.launch.browser_effective, HarnessEffectiveIntegration::Native);
        assert_eq!(claude_plan.launch.claude, ClaudeLaunchCapabilities::default());
    }

    #[test]
    fn agy_windows_percent_path_fails_closed_and_working_requires_engine_self_test() {
        let scan = HarnessConfigScan::empty("agy");
        let win_pct = MachineFacts {
            os: "windows".to_owned(),
            arch: "x86_64".to_owned(),
            machine_label: "winbox (windows/x86_64)".to_owned(),
            desktop: DesktopSessionKind::Interactive,
            harness_installed: true,
            launch_dir_has_percent: true,
        };
        let blocked = plan_harness_capabilities(
            "agy",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &scan,
            &win_pct,
            &EngineReadiness::all_verified(),
            None,
        );
        assert_eq!(blocked.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(blocked.browser_row.state, HarnessCapabilityState::Unavailable);
        assert_eq!(blocked.browser_row.reason, "hookPathUnsupported");
        assert_eq!(blocked.launch.browser_effective, HarnessEffectiveIntegration::Native);
        assert!(!blocked.launch.agy.deny_browser_subagent);

        // Static engine readiness (`self_test_passed == false`) + verified clean surface probe
        // MUST report `Unverified`, NEVER `Working`!
        let clean_probe = SurfaceProbeOutcome {
            verified: true,
            browser_surface_clean: Some(Ok(())),
            computer_surface_clean: None,
            codex_node_repl_strip_failed: false,
            not_probed_note: None,
        };
        let static_only = plan_harness_capabilities(
            "agy",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &scan,
            &mac_machine(true),
            &EngineReadiness::all_ready(),
            Some(&clean_probe),
        );
        assert_eq!(static_only.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(static_only.browser_row.state, HarnessCapabilityState::Unverified);
        assert_eq!(static_only.browser_row.reason, "engineNotSelfTested");

        // Once engine self-test passes AND surface probe is clean -> reaches `Working`!
        let verified = plan_harness_capabilities(
            "agy",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &scan,
            &mac_machine(true),
            &EngineReadiness::all_verified(),
            Some(&clean_probe),
        );
        assert_eq!(verified.browser_row.state, HarnessCapabilityState::Working);
        assert_eq!(verified.browser_row.reason, "verified");
    }
}
