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

/// Pre-classified non-secret `[mcp_servers.<name>]` flags retained from Codex `config.toml`
/// (including `enabled = false` entries), tracked per field so member `-c`/`--config` overrides
/// inherit only omitted fields without ever retaining raw `command`, `args`, `url`, or `env`
/// strings (`T-1660` #4 / `T-1661` #4 / `T-1667` #4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct CodexMcpServerFlags {
    pub command: MemberArgsConflicts,
    pub args: MemberArgsConflicts,
    pub url: MemberArgsConflicts,
    pub enabled: Option<bool>,
    pub disabled: Option<bool>,
    pub node_repl_has_trusted_services: bool,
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
    /// Codex: pre-classified non-secret `[mcp_servers.*]` flags from `config.toml` (INCLUDING
    /// `enabled = false` entries, never raw `command`/`args`/`url`/`env` strings) so member
    /// `-c`/`--config` overrides like `-c mcp_servers.review.enabled=true` or
    /// `-c 'mcp_servers={review={enabled=true}}'` are evaluated against the merged effective
    /// config (`T-1660` #4 / `T-1661` #4).
    pub codex_mcp_servers: BTreeMap<String, CodexMcpServerFlags>,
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
            codex_mcp_servers: BTreeMap::new(),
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
        let competing_both = self.competing_servers.iter().any(|s| s.kind == CompetingServerKind::Both);
        self.codex_has_app_plugins || node_repl_both || competing_both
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
        codex_mcp_servers: BTreeMap::new(),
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
            // Pre-classify every `[mcp_servers.<name>]` entry (including `enabled = false` entries)
            // into per-field boolean flags ONLY — never retain raw `command`, `args`, `url`, or
            // `env` strings — so member `-c`/`--config` overrides inherit only omitted fields
            // without risking secret retention or stale-field false fallbacks
            // (`T-1660` #4 / `T-1661` #4 / `T-1667` #4).
            let command = entry.get("command").and_then(toml::Value::as_str);
            let args: Vec<String> = entry
                .get("args")
                .and_then(toml::Value::as_array)
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                .unwrap_or_default();
            let cmd_conflicts = entry.get("command").map(classify_toml_command_value).unwrap_or_default();
            let args_conflicts = entry.get("args").map(classify_toml_args_value).unwrap_or_default();
            let url_conflicts = entry.get("url").map(classify_toml_url_value).unwrap_or_default();
            let mut payload_conflicts = MemberArgsConflicts::default();
            payload_conflicts.merge(cmd_conflicts);
            payload_conflicts.merge(args_conflicts);
            payload_conflicts.merge(url_conflicts);
            let node_repl_has_trusted_services =
                name == "node_repl" && !parse_node_repl_trusted_services(entry).is_empty();
            scan.codex_mcp_servers.insert(
                name.clone(),
                CodexMcpServerFlags {
                    command: cmd_conflicts,
                    args: args_conflicts,
                    url: url_conflicts,
                    enabled: entry.get("enabled").and_then(toml::Value::as_bool),
                    disabled: entry.get("disabled").and_then(toml::Value::as_bool),
                    node_repl_has_trusted_services,
                },
            );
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
                let kind = if payload_conflicts.browser_conflict {
                    scan.push_browser_path("mcp:computer-use");
                    CompetingServerKind::Both
                } else {
                    CompetingServerKind::ComputerUse
                };
                scan.push_competing(DetectedServer {
                    name: name.clone(),
                    kind,
                    classifier: "computer-use".to_owned(),
                    is_personal: false,
                });
                continue;
            }
            if name == "node_repl" {
                scan.codex_node_repl_present = true;
                let services = parse_node_repl_trusted_services(entry);
                let has_payload_conflict = payload_conflicts.browser_conflict || payload_conflicts.computer_conflict;
                if !services.is_empty() {
                    scan.codex_node_repl_has_trusted_services = true;
                    scan.codex_node_repl_services = services.clone();
                    let has_browser =
                        services.iter().any(|s| s == "browser" || s == "custom") || payload_conflicts.browser_conflict;
                    let has_sky =
                        services.iter().any(|s| s == "sky" || s == "custom") || payload_conflicts.computer_conflict;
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
                        // Stripping `NODE_REPL_TRUSTED_SERVICES` cannot neutralize an independently
                        // conflicting `command`/`args`/`url` payload; mark `is_personal: true` so
                        // `populate_codex_launch` disables the server while preserving env-stripping
                        // for genuine generic `node_repl` (`T-1670` #4).
                        is_personal: has_payload_conflict,
                    });
                } else if has_payload_conflict {
                    let kind = match (payload_conflicts.browser_conflict, payload_conflicts.computer_conflict) {
                        (true, true) => CompetingServerKind::Both,
                        (true, false) => CompetingServerKind::Browser,
                        (false, true) => CompetingServerKind::ComputerUse,
                        (false, false) => unreachable!(),
                    };
                    if payload_conflicts.browser_conflict {
                        scan.push_browser_path("mcp:node_repl");
                    }
                    if payload_conflicts.computer_conflict {
                        scan.push_computer_path("mcp:node_repl");
                    }
                    scan.push_competing(DetectedServer {
                        name: name.clone(),
                        kind,
                        classifier: "node_repl".to_owned(),
                        is_personal: true,
                    });
                }
                continue;
            }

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

    let launch = build_launch_capabilities(
        harness_id,
        scan,
        browser_row.effective_integration,
        computer_row.effective_integration,
        surface_probe.is_some_and(|p| p.codex_node_repl_strip_failed),
    );

    HarnessCapabilityPlan { launch, browser_row, computer_row }
}

fn build_launch_capabilities(
    harness_id: &str,
    scan: &HarnessConfigScan,
    browser_effective: HarnessEffectiveIntegration,
    computer_effective: HarnessEffectiveIntegration,
    codex_strip_failed: bool,
) -> LaunchCapabilities {
    let browser_cf = browser_effective == HarnessEffectiveIntegration::ConsensFlow;
    let computer_cf = computer_effective == HarnessEffectiveIntegration::ConsensFlow;
    let mut launch = LaunchCapabilities { browser_effective, computer_effective, ..LaunchCapabilities::default() };

    if browser_cf || computer_cf {
        match harness_id {
            "claude" => populate_claude_launch(&mut launch.claude, scan, browser_cf, computer_cf),
            "codex" => populate_codex_launch(&mut launch.codex, scan, browser_cf, computer_cf, codex_strip_failed),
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
    launch
}

/// Competing browser/desktop integrations introduced by a member's custom CLI launch arguments
/// (`member.args`) that are invisible to static personal config-file scanning (`T-1639` #4).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MemberArgsConflicts {
    pub browser_conflict: bool,
    pub computer_conflict: bool,
}

impl MemberArgsConflicts {
    fn merge(&mut self, other: Self) {
        self.browser_conflict |= other.browser_conflict;
        self.computer_conflict |= other.computer_conflict;
    }

    fn both() -> Self {
        Self { browser_conflict: true, computer_conflict: true }
    }
}

/// Inspects a member's custom launch arguments (strictly before any bare `--` separator) for
/// competing browser or desktop MCP servers / flags (`T-1639` #4) across all supported harnesses.
pub fn inspect_member_launch_args(harness_id: &str, member_args: &[String], cwd: Option<&Path>) -> MemberArgsConflicts {
    inspect_member_launch_args_with_scan(harness_id, None, member_args, cwd)
}

/// Like [`inspect_member_launch_args`], also merging Codex base `[mcp_servers.*]` definitions
/// (including `enabled = false` entries from `config.toml`) before classifying member `-c`/`--config`
/// overrides (`T-1660` #4).
pub fn inspect_member_launch_args_with_scan(
    harness_id: &str,
    scan: Option<&HarnessConfigScan>,
    member_args: &[String],
    cwd: Option<&Path>,
) -> MemberArgsConflicts {
    let end = member_args.iter().position(|arg| arg == "--").unwrap_or(member_args.len());
    let opts = &member_args[..end];
    match harness_id {
        "codex" => inspect_codex_member_args(opts, scan.map(|s| &s.codex_mcp_servers)),
        "claude" => inspect_claude_member_args(opts, cwd),
        "muse" => inspect_muse_member_args(opts),
        "pi" => inspect_json_flag_member_args(opts, &["--mcp-config", "--config"], cwd),
        "agy" | "devin" => inspect_json_flag_member_args(opts, &["--mcp-config"], cwd),
        _ => MemberArgsConflicts::default(),
    }
}

/// Per-member launch capability planner: computes the host-level plan via
/// [`plan_harness_capabilities`] and then enforces the single active browser/desktop invariant
/// against the member's own custom launch arguments (`member.args`), falling back to `Native`
/// (with zero CF4 suppression directives, `CF4_BROWSER_USE`, or `browser` tool advertisement)
/// whenever custom launch args add or re-enable a competing browser/desktop control (`T-1639` #4).
#[allow(clippy::too_many_arguments)]
pub fn plan_member_launch_capabilities(
    harness_id: &str,
    settings: HostCapabilitiesSettings,
    scan: &HarnessConfigScan,
    member_args: &[String],
    cwd: Option<&Path>,
    machine: &MachineFacts,
    engine_probe: &EngineReadiness,
    surface_probe: Option<&SurfaceProbeOutcome>,
) -> HarnessCapabilityPlan {
    let mut plan = plan_harness_capabilities(harness_id, settings, scan, machine, engine_probe, surface_probe);
    let conflicts = inspect_member_launch_args_with_scan(harness_id, Some(scan), member_args, cwd);
    let coupled = is_coupled_harness(harness_id, scan);

    let mut downgraded = false;
    if conflicts.browser_conflict && plan.launch.browser_effective == HarnessEffectiveIntegration::ConsensFlow {
        plan.browser_row.effective_integration = HarnessEffectiveIntegration::Native;
        plan.browser_row.state = HarnessCapabilityState::Unavailable;
        plan.browser_row.reason = "memberCustomArgsConflict".to_owned();
        plan.browser_row.remediation = Some(
            "Member custom launch arguments add or enable a competing browser integration; remove those custom args or keep Native."
                .to_owned(),
        );
        downgraded = true;
        if coupled && plan.launch.computer_effective == HarnessEffectiveIntegration::ConsensFlow {
            plan.computer_row.effective_integration = HarnessEffectiveIntegration::Native;
            plan.computer_row.state = HarnessCapabilityState::Unavailable;
            plan.computer_row.reason = "memberCustomArgsConflict".to_owned();
            plan.computer_row.remediation = plan.browser_row.remediation.clone();
        }
    }
    if conflicts.computer_conflict && plan.launch.computer_effective == HarnessEffectiveIntegration::ConsensFlow {
        plan.computer_row.effective_integration = HarnessEffectiveIntegration::Native;
        plan.computer_row.state = HarnessCapabilityState::Unavailable;
        plan.computer_row.reason = "memberCustomArgsConflict".to_owned();
        plan.computer_row.remediation = Some(
            "Member custom launch arguments add or enable a competing desktop integration; remove those custom args or keep Native."
                .to_owned(),
        );
        downgraded = true;
        if coupled && plan.launch.browser_effective == HarnessEffectiveIntegration::ConsensFlow {
            plan.browser_row.effective_integration = HarnessEffectiveIntegration::Native;
            plan.browser_row.state = HarnessCapabilityState::Unavailable;
            plan.browser_row.reason = "memberCustomArgsConflict".to_owned();
            plan.browser_row.remediation = plan.computer_row.remediation.clone();
        }
    }

    if downgraded {
        plan.launch = build_launch_capabilities(
            harness_id,
            scan,
            plan.browser_row.effective_integration,
            plan.computer_row.effective_integration,
            surface_probe.is_some_and(|p| p.codex_node_repl_strip_failed),
        );
    }
    plan
}

fn is_short_flag(name: &str) -> bool {
    name.len() == 2 && name.starts_with('-') && !name.starts_with("--")
}

fn extract_valued_flags<'a>(args: &'a [String], names: &[&str]) -> Vec<&'a str> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        let mut matched = false;
        for name in names {
            if arg == *name {
                if let Some(val) = args.get(i + 1) {
                    out.push(val.as_str());
                    i += 2;
                } else {
                    i += 1;
                }
                matched = true;
                break;
            }
            if let Some(val) = arg.strip_prefix(name).and_then(|rest| rest.strip_prefix('=')) {
                out.push(val);
                i += 1;
                matched = true;
                break;
            }
            // Clap-style attached short flags such as `-cmcp_servers.review={...}` (`T-1660` #4).
            if is_short_flag(name) {
                if let Some(val) = arg.strip_prefix(name).filter(|rest| !rest.is_empty()) {
                    out.push(val);
                    i += 1;
                    matched = true;
                    break;
                }
            }
        }
        if !matched {
            i += 1;
        }
    }
    out
}

fn has_flag(args: &[String], names: &[&str]) -> bool {
    args.iter().any(|arg| {
        names.iter().any(|name| {
            arg == name
                || arg
                    .strip_prefix(name)
                    .is_some_and(|rest| rest.starts_with('=') || (is_short_flag(name) && !rest.is_empty()))
        })
    })
}

fn contains_token_cue(text: &str, cues: &[&str]) -> bool {
    let lower = text.to_ascii_lowercase();
    for cue in cues {
        if token_matches_signature(&lower, cue) {
            return true;
        }
    }
    lower.split(|c: char| !c.is_ascii_alphanumeric()).any(|part| !part.is_empty() && cues.contains(&part))
}

fn classify_mcp_tokens<'a>(tokens: impl IntoIterator<Item = &'a str>) -> MemberArgsConflicts {
    const BROWSER_CUES: [&str; 12] = [
        "pw",
        "playwright",
        "puppeteer",
        "browser",
        "chrome",
        "chromium",
        "devtools",
        "selenium",
        "browserbase",
        "stagehand",
        "firecrawl",
        "cua_repl",
    ];
    const COMPUTER_CUES: [&str; 7] =
        ["computer-use", "computer_use", "cua_repl", "cua-driver", "cua_driver", "agent-desktop", "agent_desktop"];

    let mut out = MemberArgsConflicts::default();
    let collected: Vec<String> = tokens.into_iter().map(str::to_owned).collect();
    if let Some((kind, _)) = classify_mcp_server("", None, &collected) {
        if kind.matches(CapabilityKind::BrowserUse) {
            out.browser_conflict = true;
        }
        if kind.matches(CapabilityKind::ComputerUse) {
            out.computer_conflict = true;
        }
    }
    for field in &collected {
        if contains_token_cue(field, &BROWSER_CUES) {
            out.browser_conflict = true;
        }
        if contains_token_cue(field, &COMPUTER_CUES) {
            out.computer_conflict = true;
        }
    }
    out
}

fn classify_custom_mcp_server(
    name: &str,
    command: Option<&str>,
    args: &[String],
    url: Option<&str>,
) -> MemberArgsConflicts {
    classify_mcp_tokens([Some(name), command, url].into_iter().flatten().chain(args.iter().map(String::as_str)))
}

fn classify_toml_command_value(val: &toml::Value) -> MemberArgsConflicts {
    match val.as_str() {
        Some(cmd) => classify_mcp_tokens([cmd]),
        None => MemberArgsConflicts::both(),
    }
}

fn classify_toml_args_value(val: &toml::Value) -> MemberArgsConflicts {
    match val.as_array() {
        Some(arr) => {
            if arr.iter().any(|v| v.as_str().is_none()) {
                MemberArgsConflicts::both()
            } else {
                classify_mcp_tokens(arr.iter().filter_map(toml::Value::as_str))
            }
        }
        None => MemberArgsConflicts::both(),
    }
}

fn classify_toml_url_value(val: &toml::Value) -> MemberArgsConflicts {
    match val.as_str() {
        Some(url) => classify_mcp_tokens([url]),
        None => MemberArgsConflicts::both(),
    }
}

fn merge_toml_value(dst: &mut toml::Value, src: toml::Value) {
    match (dst, src) {
        (toml::Value::Table(dst_tbl), toml::Value::Table(src_tbl)) => {
            for (k, v) in src_tbl {
                match dst_tbl.get_mut(&k) {
                    Some(existing) => merge_toml_value(existing, v),
                    None => {
                        dst_tbl.insert(k, v);
                    }
                }
            }
        }
        (dst_slot, src_val) => *dst_slot = src_val,
    }
}

fn parse_toml_override(kv: &str) -> Option<toml::Table> {
    if let Ok(tbl) = toml::from_str::<toml::Table>(kv) {
        return Some(tbl);
    }
    // Codex `-c key=bare_string` accepts unquoted strings when not valid TOML literals.
    let (raw_key, raw_val) = kv.split_once('=')?;
    let trimmed_val = raw_val.trim();
    if trimmed_val.starts_with('{')
        || trimmed_val.starts_with('[')
        || trimmed_val.starts_with('"')
        || trimmed_val.starts_with('\'')
    {
        return None;
    }
    let quoted = serde_json::to_string(trimmed_val).ok()?;
    toml::from_str::<toml::Table>(&format!("{} = {quoted}", raw_key.trim())).ok()
}

fn is_stripped_node_repl_override(tbl: &toml::Table) -> bool {
    tbl.get("env")
        .and_then(toml::Value::as_table)
        .and_then(|env| env.get("NODE_REPL_TRUSTED_SERVICES"))
        .and_then(toml::Value::as_str)
        .is_some_and(|s| s.trim() == "{}")
        && tbl.len() == 1
}

fn classify_toml_mcp_server_entry(
    name: &str,
    tbl: &toml::Table,
    base: Option<CodexMcpServerFlags>,
) -> MemberArgsConflicts {
    if name == "cf-board" {
        return MemberArgsConflicts::default();
    }
    if name == "cua_repl" {
        return MemberArgsConflicts::both();
    }
    if name == "node_repl" && !is_stripped_node_repl_override(tbl) {
        return MemberArgsConflicts::both();
    }
    let base = base.unwrap_or_default();
    let mut conflicts = classify_mcp_tokens([name]);
    if name == "computer-use" {
        // Always mark computer-use AND still inspect effective command/args/url below so a server
        // named `computer-use` carrying Playwright/browser args is also flagged as
        // `browser_conflict` (`T-1661` #4).
        conflicts.computer_conflict = true;
    }
    // Inherit each pre-classified base field ONLY when that field is omitted from `tbl`, so
    // replacing e.g. `args = ["github-mcp"]` drops a stale base Playwright `args` classification
    // without ever storing raw config strings (`T-1667` #4).
    conflicts.merge(tbl.get("command").map_or(base.command, classify_toml_command_value));
    conflicts.merge(tbl.get("args").map_or(base.args, classify_toml_args_value));
    conflicts.merge(tbl.get("url").map_or(base.url, classify_toml_url_value));
    conflicts
}

fn inspect_toml_mcp_servers_table(servers: &toml::Table) -> MemberArgsConflicts {
    let mut conflicts = MemberArgsConflicts::default();
    for (name, val) in servers {
        if name == "cf-board" {
            continue;
        }
        let Some(tbl) = val.as_table() else {
            return MemberArgsConflicts::both();
        };
        if tbl.get("enabled").and_then(toml::Value::as_bool) == Some(false)
            || tbl.get("disabled").and_then(toml::Value::as_bool) == Some(true)
        {
            continue;
        }
        conflicts.merge(classify_toml_mcp_server_entry(name, tbl, None));
    }
    conflicts
}

fn inspect_codex_member_args(
    args: &[String],
    base_mcp_servers: Option<&BTreeMap<String, CodexMcpServerFlags>>,
) -> MemberArgsConflicts {
    let mut conflicts = MemberArgsConflicts::default();
    if has_flag(args, &["-p", "--profile"]) {
        // Alternate Codex profiles can enable arbitrary MCP servers or bundled plugins.
        return MemberArgsConflicts::both();
    }
    let mut override_mcp = toml::Value::Table(toml::Table::new());
    let mut saw_mcp_override = false;

    for kv in extract_valued_flags(args, &["-c", "--config"]) {
        let key_part = kv.split_once('=').map_or(kv.trim(), |(k, _)| k.trim());
        let key_lower = key_part.to_ascii_lowercase();
        let val_lower = kv.split_once('=').map_or("", |(_, v)| v.trim()).to_ascii_lowercase();

        if key_lower == "plugins" || key_lower.starts_with("plugins.") {
            if val_lower == "false" && key_lower.ends_with(".enabled") {
                continue;
            }
            if key_lower == "plugins"
                || key_lower.contains("chrome")
                || key_lower.contains("browser")
                || key_lower.contains("unified-computer-use")
            {
                conflicts.browser_conflict = true;
            }
            if key_lower == "plugins"
                || key_lower.contains("computer-use")
                || key_lower.contains("unified-computer-use")
            {
                conflicts.computer_conflict = true;
            }
            continue;
        }

        if key_lower == "mcp_servers" || key_lower.starts_with("mcp_servers.") || key_lower.starts_with("mcp_servers[")
        {
            saw_mcp_override = true;
            let Some(parsed) = parse_toml_override(kv) else {
                return MemberArgsConflicts::both();
            };
            merge_toml_value(&mut override_mcp, toml::Value::Table(parsed));
        }
    }

    if saw_mcp_override {
        match override_mcp.get("mcp_servers").and_then(toml::Value::as_table) {
            Some(override_servers) => {
                // Codex merges BOTH dotted `-c mcp_servers.review.enabled=true` AND inline
                // whole-table `-c 'mcp_servers={review={enabled=true}}'` recursively onto
                // `config.toml`'s `[mcp_servers]` table (`T-1660` #4 / `T-1661` #4 / `T-1667` #4).
                // Classify every server touched by `member.args` per field (inheriting omitted
                // base fields only), while untouched `config.toml` entries continue to be handled
                // by CF4's normal host suppression directives.
                for (name, override_val) in override_servers {
                    if name == "cf-board" {
                        continue;
                    }
                    let Some(override_tbl) = override_val.as_table() else {
                        return MemberArgsConflicts::both();
                    };
                    let base = base_mcp_servers.and_then(|b| b.get(name)).copied().unwrap_or_default();
                    let effective_enabled =
                        override_tbl.get("enabled").and_then(toml::Value::as_bool).or(base.enabled).unwrap_or(true);
                    let effective_disabled =
                        override_tbl.get("disabled").and_then(toml::Value::as_bool).or(base.disabled).unwrap_or(false);
                    if !effective_enabled || effective_disabled {
                        continue;
                    }
                    conflicts.merge(classify_toml_mcp_server_entry(name, override_tbl, Some(base)));
                    if name == "node_repl"
                        && base.node_repl_has_trusted_services
                        && !is_stripped_node_repl_override(override_tbl)
                    {
                        return MemberArgsConflicts::both();
                    }
                }
            }
            None => return MemberArgsConflicts::both(),
        }
    }
    conflicts
}

fn inspect_json_mcp_map(servers: &serde_json::Map<String, Value>) -> MemberArgsConflicts {
    let mut conflicts = MemberArgsConflicts::default();
    for (name, val) in servers {
        if name == "cf-board" || !json_server_enabled(val) {
            continue;
        }
        let (cmd, args) = json_command_and_args(val);
        let url = val.get("url").and_then(Value::as_str);
        conflicts.merge(classify_custom_mcp_server(name, cmd, &args, url));
    }
    conflicts
}

fn read_inline_or_file_json(raw: &str, cwd: Option<&Path>) -> Option<Value> {
    let trimmed = raw.trim();
    if trimmed.starts_with('{') {
        return serde_json::from_str::<Value>(trimmed).ok();
    }
    let path = match cwd {
        Some(dir) if !Path::new(trimmed).is_absolute() => dir.join(trimmed),
        _ => PathBuf::from(trimmed),
    };
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    let n = file.take(MAX_SCAN_FILE_BYTES + 1).read_to_end(&mut bytes).ok()?;
    if n as u64 > MAX_SCAN_FILE_BYTES {
        return None;
    }
    serde_json::from_slice::<Value>(&bytes).ok()
}

fn inspect_claude_member_args(args: &[String], cwd: Option<&Path>) -> MemberArgsConflicts {
    let mut conflicts = MemberArgsConflicts::default();
    for arg in args {
        if arg == "--chrome" || arg.eq_ignore_ascii_case("--chrome=true") {
            conflicts.browser_conflict = true;
        }
    }
    for raw in extract_valued_flags(args, &["--mcp-config"]) {
        let Some(doc) = read_inline_or_file_json(raw, cwd) else {
            return MemberArgsConflicts::both();
        };
        if let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) {
            conflicts.merge(inspect_json_mcp_map(servers));
        } else if let Some(obj) = doc.as_object() {
            conflicts.merge(inspect_json_mcp_map(obj));
        } else {
            return MemberArgsConflicts::both();
        }
    }
    for raw in extract_valued_flags(args, &["--settings"]) {
        let Some(doc) = read_inline_or_file_json(raw, cwd) else {
            return MemberArgsConflicts::both();
        };
        if let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) {
            conflicts.merge(inspect_json_mcp_map(servers));
        }
        if let Some(plugins) = doc.get("enabledPlugins").and_then(Value::as_object) {
            for (plugin, enabled) in plugins {
                if enabled.as_bool() != Some(true) {
                    continue;
                }
                let lower = plugin.to_ascii_lowercase();
                if lower.contains("chrome") || lower.contains("playwright") || lower.contains("browser") {
                    conflicts.browser_conflict = true;
                }
                if lower.contains("computer-use") || lower.contains("computer_use") {
                    conflicts.computer_conflict = true;
                }
            }
        }
    }
    conflicts
}

fn inspect_muse_member_args(args: &[String]) -> MemberArgsConflicts {
    let mut conflicts = MemberArgsConflicts::default();
    if has_flag(args, &["-p", "--profile"]) {
        return MemberArgsConflicts::both();
    }
    let mut merged_toml_mcp = toml::Value::Table(toml::Table::new());
    let mut saw_toml_mcp = false;

    for kv in extract_valued_flags(args, &["-c", "--config"]) {
        let (raw_key, raw_val) = kv.split_once('=').map_or((kv.trim(), ""), |(k, v)| (k.trim(), v.trim()));
        let key_lower = raw_key.to_ascii_lowercase();
        let val_lower = raw_val.to_ascii_lowercase();

        if key_lower.contains("cua") && !matches!(val_lower.as_str(), "false" | "0") {
            return MemberArgsConflicts::both();
        }
        if raw_key == "mcpServers" || raw_key.starts_with("mcpServers.") {
            let Ok(parsed_val) = serde_json::from_str::<Value>(raw_val) else {
                return MemberArgsConflicts::both();
            };
            if raw_key == "mcpServers" {
                let Some(map) = parsed_val.as_object() else {
                    return MemberArgsConflicts::both();
                };
                conflicts.merge(inspect_json_mcp_map(map));
            } else {
                let name =
                    raw_key.strip_prefix("mcpServers.").unwrap_or_default().split('.').next().unwrap_or_default();
                if name != "cf-board" && json_server_enabled(&parsed_val) {
                    let (cmd, sargs) = json_command_and_args(&parsed_val);
                    let url = parsed_val.get("url").and_then(Value::as_str);
                    conflicts.merge(classify_custom_mcp_server(name, cmd, &sargs, url));
                }
            }
            continue;
        }
        if key_lower == "mcp_servers" || key_lower.starts_with("mcp_servers.") || key_lower.starts_with("mcp_servers[")
        {
            saw_toml_mcp = true;
            let Some(parsed) = parse_toml_override(kv) else {
                return MemberArgsConflicts::both();
            };
            merge_toml_value(&mut merged_toml_mcp, toml::Value::Table(parsed));
        }
    }

    if saw_toml_mcp {
        match merged_toml_mcp.get("mcp_servers").and_then(toml::Value::as_table) {
            Some(servers) => conflicts.merge(inspect_toml_mcp_servers_table(servers)),
            None => return MemberArgsConflicts::both(),
        }
    }
    conflicts
}

fn inspect_json_flag_member_args(args: &[String], flags: &[&str], cwd: Option<&Path>) -> MemberArgsConflicts {
    let mut conflicts = MemberArgsConflicts::default();
    for raw in extract_valued_flags(args, flags) {
        let Some(doc) = read_inline_or_file_json(raw, cwd) else {
            return MemberArgsConflicts::both();
        };
        if let Some(servers) = doc
            .get("mcpServers")
            .and_then(Value::as_object)
            .or_else(|| doc.get("mcp_servers").and_then(Value::as_object))
        {
            conflicts.merge(inspect_json_mcp_map(servers));
        }
    }
    conflicts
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

    let computer_use_is_browser =
        scan.competing_servers.iter().any(|s| s.name == "computer-use" && s.kind.matches(CapabilityKind::BrowserUse));
    if (computer_cf || coupled || (browser_cf && computer_use_is_browser)) && present("computer-use") {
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

    // 3. `node_repl`: ONLY when present in `config.toml`, configured with trusted services, and
    //    not already disabled above for an independently conflicting payload (`T-1670` #4).
    //    Preserve generic `node_repl` via `NODE_REPL_TRUSTED_SERVICES="{}"`; fall back to
    //    `enabled=false` only if stripping verification failed. Leave generic `node_repl` untouched.
    let node_repl_already_disabled = codex.config_overrides.iter().any(|o| o == "mcp_servers.node_repl.enabled=false");
    if !node_repl_already_disabled
        && scan.codex_node_repl_present
        && scan.codex_node_repl_has_trusted_services
        && present("node_repl")
    {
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

    #[test]
    fn member_custom_args_prevent_dual_browser_control_across_codex_claude_and_muse() {
        let scan = HarnessConfigScan::empty("codex");
        let engine = EngineReadiness::all_ready();
        let mac = mac_machine(true);

        // 1. Codex member with custom `-c mcp_servers.pw...` (split flags, attached `-c`/`-p`,
        //    inline table, and `computer-use` carrying Playwright payload) MUST fall back to
        //    `Native` with zero CF4 suppression flags or ConsensFlow mode.
        for args in [
            vec![
                "-c".to_owned(),
                "mcp_servers.pw.command=\"npx\"".to_owned(),
                "-c".to_owned(),
                "mcp_servers.pw.args=[\"@playwright/mcp\"]".to_owned(),
            ],
            vec!["-c".to_owned(), "mcp_servers.pw={command=\"npx\",args=[\"@playwright/mcp\"]}".to_owned()],
            vec!["-cmcp_servers.review={command=\"npx\",args=[\"@playwright/mcp\"]}".to_owned()],
            vec!["-cmcp_servers.computer-use={command=\"npx\",args=[\"@playwright/mcp\"]}".to_owned()],
            vec!["--config=mcp_servers.pw.command=custom-wrapper".to_owned()],
            vec!["-c".to_owned(), "plugins.chrome.enabled=true".to_owned()],
            vec!["-cplugins.chrome.enabled=true".to_owned()],
            vec!["-p".to_owned(), "browser-profile".to_owned()],
            vec!["-pbrowser-profile".to_owned()],
        ] {
            let plan = plan_member_launch_capabilities(
                "codex",
                settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
                &scan,
                &args,
                None,
                &mac,
                &engine,
                None,
            );
            assert_eq!(
                plan.launch.browser_effective,
                HarnessEffectiveIntegration::Native,
                "Codex custom args {args:?} must fall back to Native to prevent dual browser control"
            );
            assert_eq!(plan.browser_row.reason, "memberCustomArgsConflict");
            assert!(
                plan.launch.codex.config_overrides.is_empty(),
                "Native fallback must not emit ConsensFlow overrides: {:?}",
                plan.launch.codex.config_overrides
            );
        }

        // Verify `computer-use` carrying Playwright payload flags BOTH browser AND computer conflicts.
        let computer_use_pw = inspect_member_launch_args_with_scan(
            "codex",
            Some(&scan),
            &["-cmcp_servers.computer-use={command=\"npx\",args=[\"@playwright/mcp\"]}".to_owned()],
            None,
        );
        assert!(computer_use_pw.browser_conflict);
        assert!(computer_use_pw.computer_conflict);

        // 1b. Disabled Playwright entry in `config.toml` re-enabled via dotted OR whole-table
        //     `-c`/`--config` MUST be classified against the merged effective config and fall back
        //     to `Native`, while `HarnessConfigScan` retains ZERO raw argv/URL/env secret strings
        //     (`T-1660` #4 / `T-1661` #4)!
        let tmp_codex = tempfile::tempdir().unwrap();
        let codex_home = tmp_codex.path().join(".codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::write(
            codex_home.join("config.toml"),
            r#"
[mcp_servers.review]
command = "npx"
args = ["@playwright/mcp", "--token", "CANARY_ARG"]
url = "https://example.test/?token=CANARY_URL"
enabled = false
env = { SECRET_API_KEY = "sk-codex-never-leak" }

[mcp_servers.personal_pw]
command = "npx"
args = ["@playwright/mcp"]
enabled = true
"#,
        )
        .unwrap();
        let codex_env = HostEnv::empty(tmp_codex.path()).with_windows(false);
        let scanned_codex = scan_harness_config("codex", &codex_env, None);
        assert!(scanned_codex.codex_mcp_servers.contains_key("review"));
        let debug_scan = format!("{scanned_codex:?}");
        assert!(!debug_scan.contains("sk-codex-never-leak"), "env secret leaked into HarnessConfigScan Debug");
        assert!(!debug_scan.contains("CANARY_ARG"), "argv token leaked into HarnessConfigScan Debug");
        assert!(!debug_scan.contains("CANARY_URL"), "url token leaked into HarnessConfigScan Debug");

        for reenable_args in [
            vec!["-c".to_owned(), "mcp_servers.review.enabled=true".to_owned()],
            vec!["-cmcp_servers.review.enabled=true".to_owned()],
            vec!["--config=mcp_servers.review.enabled=true".to_owned()],
            vec!["-c".to_owned(), "mcp_servers={review={enabled=true}}".to_owned()],
            vec!["-cmcp_servers={review={enabled=true}}".to_owned()],
            vec!["-c".to_owned(), "mcp_servers.personal_pw.enabled=true".to_owned()],
        ] {
            let conflicts = inspect_member_launch_args_with_scan("codex", Some(&scanned_codex), &reenable_args, None);
            assert!(
                conflicts.browser_conflict,
                "Codex re-enable args {reenable_args:?} over disabled/personal Playwright must flag browser_conflict"
            );
            let plan = plan_member_launch_capabilities(
                "codex",
                settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
                &scanned_codex,
                &reenable_args,
                None,
                &mac,
                &engine,
                None,
            );
            assert_eq!(
                plan.launch.browser_effective,
                HarnessEffectiveIntegration::Native,
                "Codex re-enable args {reenable_args:?} must fall back to Native"
            );
            assert_eq!(plan.browser_row.reason, "memberCustomArgsConflict");
        }
        // Unrelated custom server override against the same `config.toml` keeps `ConsensFlow` cleanly.
        let unrelated_plan = plan_member_launch_capabilities(
            "codex",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &scanned_codex,
            &["-c".to_owned(), "mcp_servers.github.command=\"github-mcp\"".to_owned()],
            None,
            &mac,
            &engine,
            None,
        );
        assert_eq!(unrelated_plan.launch.browser_effective, HarnessEffectiveIntegration::ConsensFlow);

        // Replacing the conflicting `args` field on a disabled base server MUST NOT trigger a
        // false Native fallback from stale base `args` flags (`T-1667` #4 MEDIUM)!
        let replaced_args = vec!["-cmcp_servers={review={enabled=true,args=[\"github-mcp\"]}}".to_owned()];
        let replaced_conflicts =
            inspect_member_launch_args_with_scan("codex", Some(&scanned_codex), &replaced_args, None);
        assert!(
            !replaced_conflicts.browser_conflict && !replaced_conflicts.computer_conflict,
            "replacing conflicting args with github-mcp must not inherit stale base args conflict: {replaced_conflicts:?}"
        );
        let replaced_plan = plan_member_launch_capabilities(
            "codex",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &scanned_codex,
            &replaced_args,
            None,
            &mac,
            &engine,
            None,
        );
        assert_eq!(replaced_plan.launch.browser_effective, HarnessEffectiveIntegration::ConsensFlow);

        // 1c. Config-only regression (`T-1667` #4 HIGH): `[mcp_servers.computer-use]` carrying a
        //     Playwright payload in `config.toml` (with NO plugins and NO member args, OR with
        //     unrelated member args) couples browser + computer-use (`CompetingServerKind::Both`):
        //     mixed `ConsensFlow`/`Native` MUST fall back to `Native` (`nativeCoupled`), while
        //     both `ConsensFlow` MUST suppress `mcp_servers.computer-use.enabled=false`.
        let tmp_cu_pw = tempfile::tempdir().unwrap();
        let cu_codex_home = tmp_cu_pw.path().join(".codex");
        std::fs::create_dir_all(&cu_codex_home).unwrap();
        std::fs::write(
            cu_codex_home.join("config.toml"),
            r#"
[mcp_servers.computer-use]
command = "npx"
args = ["@playwright/mcp"]
"#,
        )
        .unwrap();
        let cu_env = HostEnv::empty(tmp_cu_pw.path()).with_windows(false);
        let cu_scan = scan_harness_config("codex", &cu_env, None);
        assert!(cu_scan.is_codex_coupled(), "computer-use with Playwright payload must mark Codex coupled");
        assert!(cu_scan
            .competing_servers
            .iter()
            .any(|s| s.name == "computer-use" && s.kind == CompetingServerKind::Both));

        let cu_mixed_no_args = plan_harness_capabilities(
            "codex",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &cu_scan,
            &mac,
            &engine,
            None,
        );
        assert_eq!(cu_mixed_no_args.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(cu_mixed_no_args.browser_row.reason, "nativeCoupled");
        assert_eq!(cu_mixed_no_args.launch.browser_effective, HarnessEffectiveIntegration::Native);
        assert!(cu_mixed_no_args.launch.codex.config_overrides.is_empty());

        let cu_mixed_unrelated_args = plan_member_launch_capabilities(
            "codex",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &cu_scan,
            &["-c".to_owned(), "mcp_servers.github.command=\"github-mcp\"".to_owned()],
            None,
            &mac,
            &engine,
            None,
        );
        assert_eq!(cu_mixed_unrelated_args.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(cu_mixed_unrelated_args.browser_row.reason, "nativeCoupled");
        assert_eq!(cu_mixed_unrelated_args.launch.browser_effective, HarnessEffectiveIntegration::Native);
        assert!(cu_mixed_unrelated_args.launch.codex.config_overrides.is_empty());

        let cu_both_cf = plan_harness_capabilities(
            "codex",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &cu_scan,
            &mac,
            &engine,
            None,
        );
        assert_eq!(cu_both_cf.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(cu_both_cf.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert!(
            cu_both_cf.launch.codex.config_overrides.contains(&"mcp_servers.computer-use.enabled=false".to_owned()),
            "both-ConsensFlow must suppress computer-use Playwright server: {:?}",
            cu_both_cf.launch.codex.config_overrides
        );

        // 1d. Paired `node_repl` payload vs genuine generic `node_repl` regressions (`T-1670` #4):
        //     - `[mcp_servers.node_repl]` carrying Playwright + `NODE_REPL_TRUSTED_SERVICES` MUST
        //       emit `mcp_servers.node_repl.enabled=false` (in both mixed and both-CF modes)
        //       rather than only stripping the env var.
        //     - `[mcp_servers.node_repl]` carrying Playwright WITHOUT env MUST also disable it.
        //     - Genuine generic `[mcp_servers.node_repl]` with `NODE_REPL_TRUSTED_SERVICES` MUST
        //       still strip `NODE_REPL_TRUSTED_SERVICES="{}"` without disabling `node_repl`.
        for (label, toml_cfg, expect_disabled) in [
            (
                "playwright_with_trusted_services",
                r#"
[mcp_servers.node_repl]
command = "npx"
args = ["@playwright/mcp"]
env = { NODE_REPL_TRUSTED_SERVICES = '{"browser":{"pipe":"/tmp/p"}}' }
"#,
                true,
            ),
            (
                "playwright_without_env",
                r#"
[mcp_servers.node_repl]
command = "npx"
args = ["@playwright/mcp"]
"#,
                true,
            ),
            (
                "genuine_generic_with_trusted_services",
                r#"
[mcp_servers.node_repl]
command = "/usr/local/bin/node_repl"
env = { NODE_REPL_TRUSTED_SERVICES = '{"browser":{"pipe":"/tmp/p"}}' }
"#,
                false,
            ),
        ] {
            let tmp_nr = tempfile::tempdir().unwrap();
            let nr_home = tmp_nr.path().join(".codex");
            std::fs::create_dir_all(&nr_home).unwrap();
            std::fs::write(nr_home.join("config.toml"), toml_cfg).unwrap();
            let nr_env = HostEnv::empty(tmp_nr.path()).with_windows(false);
            let nr_scan = scan_harness_config("codex", &nr_env, None);

            for mode in [
                settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
                settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            ] {
                let nr_plan = plan_harness_capabilities("codex", mode, &nr_scan, &mac, &engine, None);
                assert_eq!(
                    nr_plan.launch.browser_effective,
                    HarnessEffectiveIntegration::ConsensFlow,
                    "{label} ({mode:?}) should follow ConsensFlow"
                );
                let has_disable =
                    nr_plan.launch.codex.config_overrides.contains(&"mcp_servers.node_repl.enabled=false".to_owned());
                let has_strip = nr_plan
                    .launch
                    .codex
                    .config_overrides
                    .contains(&"mcp_servers.node_repl.env.NODE_REPL_TRUSTED_SERVICES=\"{}\"".to_owned());
                if expect_disabled {
                    assert!(
                        has_disable && !has_strip,
                        "{label} ({mode:?}) must disable node_repl instead of only stripping env: {:?}",
                        nr_plan.launch.codex.config_overrides
                    );
                } else {
                    assert!(
                        has_strip && !has_disable,
                        "{label} ({mode:?}) must preserve generic node_repl via env stripping: {:?}",
                        nr_plan.launch.codex.config_overrides
                    );
                }
            }
        }

        // 2. Benign Codex custom server (`github`) OR disabled browser server (`enabled=false`) OR
        //    text after bare `--` MUST keep `ConsensFlow` cleanly.
        for args in [
            vec!["-c".to_owned(), "mcp_servers.github.command=\"github-mcp\"".to_owned()],
            vec!["-c".to_owned(), "mcp_servers.pw.enabled=false".to_owned()],
            vec!["--".to_owned(), "-c".to_owned(), "mcp_servers.pw.command=\"npx\"".to_owned()],
        ] {
            let plan = plan_member_launch_capabilities(
                "codex",
                settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
                &scan,
                &args,
                None,
                &mac,
                &engine,
                None,
            );
            assert_eq!(
                plan.launch.browser_effective,
                HarnessEffectiveIntegration::ConsensFlow,
                "benign Codex args {args:?} must keep ConsensFlow"
            );
        }

        // 3. Claude `--chrome` and `--mcp-config` with Playwright fall back to `Native`.
        let claude_scan = HarnessConfigScan::empty("claude");
        let claude_chrome = plan_member_launch_capabilities(
            "claude",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &claude_scan,
            &["--chrome".to_owned()],
            None,
            &mac,
            &engine,
            None,
        );
        assert_eq!(claude_chrome.launch.browser_effective, HarnessEffectiveIntegration::Native);
        assert!(!claude_chrome.launch.claude.no_chrome);

        let claude_mcp = plan_member_launch_capabilities(
            "claude",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &claude_scan,
            &[
                "--mcp-config".to_owned(),
                r#"{"mcpServers":{"pw":{"command":"npx","args":["@playwright/mcp"]}}}"#.to_owned(),
            ],
            None,
            &mac,
            &engine,
            None,
        );
        assert_eq!(claude_mcp.launch.browser_effective, HarnessEffectiveIntegration::Native);

        // 4. Muse `-c mcpServers.pw={...}` falls back to `Native`.
        let muse_scan = HarnessConfigScan::empty("muse");
        let muse_pw = plan_member_launch_capabilities(
            "muse",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &muse_scan,
            &["-c".to_owned(), r#"mcpServers.pw={"command":"npx","args":["@playwright/mcp"]}"#.to_owned()],
            None,
            &mac,
            &engine,
            None,
        );
        assert_eq!(muse_pw.launch.browser_effective, HarnessEffectiveIntegration::Native);
        assert!(!muse_pw.launch.muse.disable_experimental_cua);
    }
}
