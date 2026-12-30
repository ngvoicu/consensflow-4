//! Read-only harness config scanners and single pure capability planner (`BCU-07`).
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
    HarnessNativeSource, HostCapabilitiesSettings, NativeConfigSource, NativeSourceKind, NativeSwitchBehavior,
};
use serde_json::Value;
use sha2::{Digest as _, Sha256};

use crate::{HostEnv, OwnRead};

/// Maximum bytes read from any single personal config file during read-only scanning.
const MAX_SCAN_FILE_BYTES: u64 = 4 * 1024 * 1024;

/// Standard notice attached to `Native` rows (`eval-bcu-06.md` §3.5).
pub const NATIVE_STOP_NOTICE: &str = "Stop ends the terminal; it does not coordinate a harness's own tool.";

/// Canonical Codex plugin IDs that drive the browser (`codex 0.178.0`, `T-1810`).
const CODEX_BROWSER_PLUGINS: [&str; 5] = [
    "browser@openai-bundled",
    "browser@openai-curated-remote",
    "chrome@openai-bundled",
    "chrome-dev@openai-bundled",
    "chrome-internal@openai-bundled",
];

/// Canonical Codex plugin IDs that drive the desktop.
const CODEX_COMPUTER_PLUGINS: [&str; 1] = ["computer-use@openai-bundled"];

/// Canonical Codex plugin IDs that drive both, so Codex can switch them off only together (Rule 6).
const CODEX_COUPLED_PLUGINS: [&str; 1] = ["unified-computer-use@openai-bundled"];

/// Codex plugin families by the native surface they drive.
///
/// A Codex launch that follows `ConsensFlow` disables each canonical ID of a family, its bare
/// legacy name (the text before `@`) and every matching key found in `config.toml` with
/// `-c plugins.<id>.enabled=false`, which is safe even when the plugin is absent.
const CODEX_PLUGIN_FAMILIES: [(CompetingServerKind, &[&str]); 3] = [
    (CompetingServerKind::Browser, &CODEX_BROWSER_PLUGINS),
    (CompetingServerKind::ComputerUse, &CODEX_COMPUTER_PLUGINS),
    (CompetingServerKind::Both, &CODEX_COUPLED_PLUGINS),
];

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
    pub config_source: NativeConfigSource,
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
    /// Claude Code: Chrome enabled globally or by a matching project.
    pub claude_in_chrome_enabled: bool,
    pub claude_in_chrome_default_enabled: bool,
    pub claude_in_chrome_project_enabled: bool,
    /// Claude Code: `computer-use` listed in project `enabledMcpServers` (and not disabled).
    pub claude_computer_use_enabled: bool,
    /// Codex: enabled `[plugins]` entries that drive the browser or desktop, keyed by their exact
    /// `config.toml` key and classified by base name (`unified-computer-use` drives both).
    pub codex_plugins: BTreeMap<String, CompetingServerKind>,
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
    /// Devin: a launch cannot carry the person's `config.json`, and so cannot switch off Devin's
    /// own browser and computer tools ([`crate::devin::config::can_be_carried`]).
    pub devin_config_not_carried: bool,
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
            claude_in_chrome_default_enabled: false,
            claude_in_chrome_project_enabled: false,
            claude_computer_use_enabled: false,
            codex_plugins: BTreeMap::new(),
            codex_present_mcp_servers: Vec::new(),
            codex_mcp_servers: BTreeMap::new(),
            codex_node_repl_present: false,
            codex_node_repl_has_trusted_services: false,
            codex_node_repl_services: Vec::new(),
            muse_cua_gate_active: false,
            muse_saved_start_on: false,
            devin_config_not_carried: false,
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
        if !self.competing_servers.contains(&server) {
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
        let coupled_plugin = self.codex_plugins.values().any(|kind| *kind == CompetingServerKind::Both);
        coupled_plugin || node_repl_both || competing_both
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

/// Grok denies each server's tools, but the server process can still start.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct GrokLaunchCapabilities {
    pub deny_servers: Vec<String>,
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
    pub grok: GrokLaunchCapabilities,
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
            grok: GrokLaunchCapabilities::default(),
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

/// Package signatures of competing browser MCP servers, matched within any command or argument.
/// The unscoped `opencode-browse` is not one: it counts only where it is run (see
/// [`browse_executable`]), never as a path segment, plain argument or server name.
const BROWSER_SIGNATURES: [&str; 5] =
    ["@playwright/mcp", "playwright-mcp", "chrome-devtools-mcp", "agent-browser", "@opencode/browse"];

/// Package signatures of competing desktop MCP servers, with the classifier label each reports.
const COMPUTER_SIGNATURES: [(&str, &str); 4] = [
    ("cua-driver", "cua-driver"),
    ("cua_driver", "cua-driver"),
    ("agent-desktop", "agent-desktop"),
    ("agent_desktop", "agent-desktop"),
];

/// Executables of the native Browse CLI, whose `browse mcp` serves a competing browser MCP server.
const BROWSE_EXECUTABLES: [&str; 2] = ["browse", "opencode-browse"];

/// The npm package of the Browse CLI, run through package runners (`npx -y opencode-browse mcp`).
const BROWSE_PACKAGE: &str = "opencode-browse";

/// POSIX reserved words that may open a simple command (`if browse mcp; then …`, `do browse mcp`,
/// `{ browse mcp; }`, `! browse mcp`); the program follows them.
const SHELL_KEYWORDS: [&str; 9] = ["if", "then", "elif", "else", "while", "until", "do", "!", "{"];

/// How many nested wrapper scripts (`sh -c "env … sh -c …"`, `env -S '…'`) are followed to find
/// the program.
const MAX_WRAPPER_DEPTH: usize = 8;

/// Classifies an MCP server by its `command` and `args` (not just its configured name)
/// (`eval-bcu-06.md` §2.4).
///
/// Recognizes:
/// - Browser: `@playwright/mcp`, `playwright-mcp`, `chrome-devtools-mcp`, `agent-browser`,
///   `@opencode/browse`, and the native Browse CLI (`browse mcp`, `opencode-browse mcp`,
///   `npx -y opencode-browse mcp`) when it is the program the command line finally runs (see
///   [`browse_executable`])
/// - Computer Use: `cua-driver`, `agent-desktop`
pub fn classify_mcp_server(
    name: &str,
    command: Option<&str>,
    args: &[String],
) -> Option<(CompetingServerKind, &'static str)> {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (browser_signature, computer_signature) = match_signatures(command.into_iter().chain(args.iter().copied()));
    let browser = browser_signature.or_else(|| browse_executable(command, &args));
    if browser.is_some() || computer_signature.is_some() {
        return competing_kind(browser, computer_signature);
    }
    // Fallback for known server names when command/args are absent (e.g. declarative stubs).
    if command.is_none() && args.is_empty() {
        let (browser, computer) = match_signatures([name]);
        return competing_kind(browser, computer);
    }
    None
}

/// The first browser and the first desktop package signature named in `tokens`, as classifier labels.
fn match_signatures<'a>(tokens: impl IntoIterator<Item = &'a str>) -> (Option<&'static str>, Option<&'static str>) {
    let mut browser = None;
    let mut computer = None;
    for token in tokens {
        let lower = token.to_ascii_lowercase();
        browser = browser.or_else(|| BROWSER_SIGNATURES.into_iter().find(|sig| token_matches_signature(&lower, sig)));
        computer = computer.or_else(|| {
            COMPUTER_SIGNATURES
                .into_iter()
                .find(|(sig, _)| token_matches_signature(&lower, sig))
                .map(|(_, label)| label)
        });
    }
    (browser, computer)
}

fn competing_kind(
    browser: Option<&'static str>,
    computer: Option<&'static str>,
) -> Option<(CompetingServerKind, &'static str)> {
    match (browser, computer) {
        (Some(label), Some(_)) => Some((CompetingServerKind::Both, label)),
        (Some(label), None) => Some((CompetingServerKind::Browser, label)),
        (None, Some(label)) => Some((CompetingServerKind::ComputerUse, label)),
        (None, None) => None,
    }
}

/// Finds a native Browse CLI MCP server by what its command line runs, never by its server name.
///
/// With a `command`, the command line is followed through leading `KEY=VALUE` assignments and
/// redirections, `env` (its `-S` string included)/`exec`/`nohup`/`command`, `pnpm exec`/`yarn exec`,
/// and `sh -c` / `bash -ce` / `cmd /c` / `powershell -Command` scripts to the program it finally
/// runs, or to a package runner (`npx`, `bunx`, `pnpx`, `uvx`, `npm exec`, `pnpm dlx`, `yarn dlx`)
/// fetching `opencode-browse`. Without one (a Codex `args` field read on its own), only an explicit
/// `browse … mcp` sequence, such a shell script or an `env -S` string counts. Either way a `browse`
/// path segment or plain argument (`python3 /repo/opencode-browse/helper.py`, `--mode browse`)
/// never matches.
fn browse_executable(command: Option<&str>, args: &[&str]) -> Option<&'static str> {
    match command {
        Some(command) => {
            let argv: Vec<&str> = std::iter::once(command).chain(args.iter().copied()).collect();
            command_line_runs_browse(&argv, 0)
        }
        None => explicit_browse_mcp(args).or_else(|| shell_script_runs_browse(None, args, 0)).or_else(|| {
            let (split, after) = env_options(args);
            env_split_string_runs_browse(split?, after, 0)
        }),
    }
}

/// Lowercase file name of a program token without a Windows `.exe`/`.cmd`/`.bat` suffix. Splits
/// on both `/` and `\` so `C:\Tools\browse.exe` resolves to `browse` on every host.
fn program_name(token: &str) -> String {
    let file = token.rsplit(['/', '\\']).next().unwrap_or(token).to_ascii_lowercase();
    match [".exe", ".cmd", ".bat"].into_iter().find_map(|suffix| file.strip_suffix(suffix)) {
        Some(stem) => stem.to_owned(),
        None => file,
    }
}

fn browse_program(token: &str) -> Option<&'static str> {
    let name = program_name(token);
    BROWSE_EXECUTABLES.into_iter().find(|exe| *exe == name)
}

/// Whether a package spec names the Browse CLI package, with or without a version or extras
/// (`opencode-browse`, `opencode-browse@1.2.0`, `opencode-browse==1.2`, `opencode-browse[all]`).
fn browse_package(spec: &str) -> Option<&'static str> {
    let name = spec.split(['@', '=', '<', '>', '~', '!', '[']).next().unwrap_or(spec);
    name.eq_ignore_ascii_case(BROWSE_PACKAGE).then_some(BROWSE_PACKAGE)
}

fn is_env_assignment(token: &str) -> bool {
    token.split_once('=').is_some_and(|(key, _)| {
        key.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    })
}

/// How many words a shell redirection starting at `word` spans: one with its target attached
/// (`2>/dev/null`, `2>&1`, `&>/dev/null`, `<in`), two when the target is the next word
/// (`2> /dev/null`). `None` for any other word.
fn redirection_words(word: &str) -> Option<usize> {
    let operator = word.trim_start_matches(|c: char| c.is_ascii_digit());
    let operator = operator.strip_prefix('&').unwrap_or(operator);
    let target = operator.strip_prefix(['<', '>'])?.trim_start_matches(['<', '>', '&', '|']);
    Some(if target.is_empty() { 2 } else { 1 })
}

/// Follows `argv` (program first) through assignments, redirections and wrappers to the program it
/// runs, through at most [`MAX_WRAPPER_DEPTH`] nested wrapper scripts.
fn command_line_runs_browse(argv: &[&str], depth: usize) -> Option<&'static str> {
    if depth > MAX_WRAPPER_DEPTH {
        return None;
    }
    let mut rest = argv;
    while let Some((&program, tail)) = rest.split_first() {
        if is_env_assignment(program) {
            rest = tail;
            continue;
        }
        if let Some(words) = redirection_words(program) {
            rest = rest.get(words..).unwrap_or_default();
            continue;
        }
        if let Some(exe) = browse_program(program) {
            return Some(exe);
        }
        let subcommand = tail.first().map(|word| word.to_ascii_lowercase());
        match (program_name(program).as_str(), subcommand.as_deref()) {
            ("env", _) => match env_options(tail) {
                (Some(split), after) => return env_split_string_runs_browse(split, after, depth),
                (None, command_line) => rest = command_line,
            },
            ("exec", _) => rest = skip_exec_options(tail),
            ("nohup", _) => rest = skip_wrapper_options(tail),
            ("command", _) => rest = command_builtin_program(tail)?,
            ("pnpm" | "yarn", Some("exec")) => rest = skip_wrapper_options(&tail[1..]),
            ("npx" | "bunx" | "pnpx" | "uvx", _) => return runner_fetches_browse(tail),
            ("npm", Some("exec")) | ("pnpm" | "yarn", Some("dlx")) => return runner_fetches_browse(&tail[1..]),
            (shell @ ("sh" | "bash" | "zsh" | "dash" | "ksh" | "fish" | "cmd" | "powershell" | "pwsh"), _) => {
                return shell_script_runs_browse(Some(shell), tail, depth);
            }
            _ => return None,
        }
    }
    None
}

/// The command line a POSIX `command` builtin runs (`command -p -- browse mcp`), or `None` when
/// `-v`/`-V` only asks where a program is (`command -v browse`).
fn command_builtin_program<'a, 'b>(args: &'a [&'b str]) -> Option<&'a [&'b str]> {
    let mut rest = args;
    while let Some((&option, tail)) = rest.split_first() {
        if let Some(words) = redirection_words(option) {
            rest = rest.get(words..).unwrap_or_default();
            continue;
        }
        if option == "--" {
            return Some(tail);
        }
        if !option.starts_with('-') {
            break;
        }
        if option.contains(['v', 'V']) {
            return None;
        }
        rest = tail;
    }
    Some(rest)
}

/// Whether a package runner's arguments (`-y opencode-browse mcp`,
/// `--package=opencode-browse@1.2 browse mcp`) fetch the Browse CLI package. Only package names
/// count, so an unrelated package that merely ships a `browse` program never matches.
fn runner_fetches_browse(args: &[&str]) -> Option<&'static str> {
    let mut packages = Vec::new();
    let mut rest = args;
    while let Some((&option, tail)) = rest.split_first() {
        if !option.starts_with('-') {
            break;
        }
        rest = tail;
        if option == "--" {
            break;
        }
        if let Some(package) = ["--package=", "--from="].into_iter().find_map(|flag| option.strip_prefix(flag)) {
            packages.push(package);
        } else if matches!(option, "-p" | "--package" | "--from") {
            if let Some((&package, tail)) = rest.split_first() {
                packages.push(package);
                rest = tail;
            }
        }
    }
    packages.extend(rest.first().copied());
    packages.into_iter().find_map(browse_package)
}

/// Strips POSIX shell redirection tokens (`2>/dev/null`, `2> /dev/null`, `2>&1`, `&>/dev/null`)
/// anywhere inside a simple shell command before evaluating wrapper options and their values
/// (`exec -a 2>/dev/null web-tools browse mcp`).
fn strip_shell_redirections<'a>(words: &[&'a str]) -> Vec<&'a str> {
    let mut cleaned = Vec::with_capacity(words.len());
    let mut rest = words;
    while let Some((&word, tail)) = rest.split_first() {
        if let Some(skip) = redirection_words(word) {
            rest = rest.get(skip..).unwrap_or_default();
        } else {
            cleaned.push(word);
            rest = tail;
        }
    }
    cleaned
}

/// Skips POSIX `exec`'s own options (`-l`, `-c`, `-a NAME`, `-la NAME`, `-aNAME`, `--`) up to the
/// program it runs. Shell redirections should already be stripped via [`strip_shell_redirections`].
fn skip_exec_options<'a, 'b>(args: &'a [&'b str]) -> &'a [&'b str] {
    let mut rest = args;
    while let Some((&option, tail)) = rest.split_first() {
        if let Some(words) = redirection_words(option) {
            rest = rest.get(words..).unwrap_or_default();
            continue;
        }
        if option == "--" {
            return tail;
        }
        let Some(cluster) = option.strip_prefix('-').filter(|c| !c.is_empty() && !c.starts_with('-')) else {
            break;
        };
        if let Some(at) = cluster.find('a') {
            let attached = &cluster[at + 1..];
            rest = if attached.is_empty() { tail.get(1..).unwrap_or_default() } else { tail };
        } else {
            rest = tail;
        }
    }
    rest
}

/// Skips a wrapper's own options (`nohup --`, `pnpm exec --`) and interleaved shell redirections
/// up to the program it runs.
fn skip_wrapper_options<'a, 'b>(args: &'a [&'b str]) -> &'a [&'b str] {
    let mut rest = args;
    while let Some((&option, tail)) = rest.split_first() {
        if let Some(words) = redirection_words(option) {
            rest = rest.get(words..).unwrap_or_default();
            continue;
        }
        if option == "--" {
            return tail;
        }
        if !option.starts_with('-') {
            break;
        }
        rest = tail;
    }
    rest
}

/// Splits `env`'s arguments where its own options (`-i -u NAME --`) end: the string of a
/// `-S`/`--split-string` option among them (`-S 'browse mcp'`, `-iS 'browse mcp'`,
/// `--split-string='browse mcp'`), if any, and the arguments after it or them.
fn env_options<'a, 'b>(args: &'a [&'b str]) -> (Option<&'b str>, &'a [&'b str]) {
    let mut rest = args;
    while let Some((&option, tail)) = rest.split_first() {
        if !option.starts_with('-') {
            break;
        }
        rest = tail;
        if option == "--" {
            break;
        }
        let Some((flag, attached)) = env_valued_option(option) else { continue };
        let value = match (attached, rest.split_first()) {
            (Some(value), _) => Some(value),
            (None, Some((&value, tail))) => {
                rest = tail;
                Some(value)
            }
            (None, None) => None,
        };
        if flag == 'S' {
            return (value, rest);
        }
    }
    (None, rest)
}

/// The `env` option taking a value (`u`nset, `C`hdir, macOS `P`ath or `S`plit-string) that an
/// option word ends in, with the value written in the same word, if any: `-u` → (`u`, None),
/// `-iSbrowse` → (`S`, `browse`), `-uSHELL` → (`u`, `SHELL`), `--chdir=/tmp` → (`C`, `/tmp`).
fn env_valued_option(word: &str) -> Option<(char, Option<&str>)> {
    if let Some(long) = word.strip_prefix("--") {
        let (name, value) = long.split_once('=').map_or((long, None), |(name, value)| (name, Some(value)));
        let flag = match name {
            "unset" => 'u',
            "chdir" => 'C',
            "split-string" => 'S',
            _ => return None,
        };
        return Some((flag, value));
    }
    // In a cluster of short options, the first one taking a value takes the rest of the word.
    let cluster = word.strip_prefix('-')?;
    let at = cluster.find(['u', 'C', 'P', 'S'])?;
    let value = &cluster[at + 1..];
    Some((char::from(cluster.as_bytes()[at]), (!value.is_empty()).then_some(value)))
}

/// Whether `env -S STRING ARGS…` runs the Browse CLI. `env` reads the string as the words it splits
/// into, ahead of the arguments after it, and goes on reading its own options among them
/// (`env -S '-i browse mcp'`); unlike a shell, it treats `;` or `&&` as no command separator.
fn env_split_string_runs_browse(split: &str, after: &[&str], depth: usize) -> Option<&'static str> {
    let words = shell_commands(split).concat();
    let argv: Vec<&str> =
        std::iter::once("env").chain(words.iter().map(String::as_str)).chain(after.iter().copied()).collect();
    command_line_runs_browse(&argv, depth + 1)
}

/// The option that takes a shell's script: for POSIX shells `-c` alone or in a short option
/// cluster (`-lc`, `-ce`, `-ceu`, `-ceuo`, `-xeuc`; never `-C` or a single-dash long option like
/// `-rcfile`), `/c` or `/k` for `cmd`, and `-Command` or a prefix of it (`-c`, `-com`) for
/// PowerShell. With no known `shell` (an `args` field read alone), any of them, though never an
/// abbreviation of PowerShell's `-ExecutionPolicy` or `-EncodedCommand` (`-Exec`, `-enc`).
fn is_shell_command_flag(shell: Option<&str>, arg: &str) -> bool {
    const POWERSHELL_PARAMETERS: [&str; 2] = ["executionpolicy", "encodedcommand"];
    let cmd = arg.eq_ignore_ascii_case("/c") || arg.eq_ignore_ascii_case("/k");
    let option = arg.strip_prefix('-').filter(|option| !option.is_empty());
    let lower = option.map(str::to_ascii_lowercase);
    let posix = option.is_some_and(|o| {
        o.len() <= 6
            && o.contains('c')
            && !o.eq_ignore_ascii_case("rcfile")
            && o.chars().all(|c| c.is_ascii_alphabetic())
    });
    let powershell = lower.as_deref().is_some_and(|o| "command".starts_with(o));
    match shell {
        Some("cmd") => cmd,
        Some("powershell" | "pwsh") => powershell,
        Some(_) => posix,
        None => {
            let powershell_parameter =
                lower.as_deref().is_some_and(|o| POWERSHELL_PARAMETERS.iter().any(|name| name.starts_with(o)));
            cmd || powershell || (posix && !powershell_parameter)
        }
    }
}

/// Number of following option-value arguments consumed by a POSIX shell short option token
/// (`-o pipefail`, `+o errexit`, `-ceuo pipefail`).
fn posix_option_values_consumed(arg: &str) -> usize {
    let Some(cluster) = arg.strip_prefix('-').or_else(|| arg.strip_prefix('+')) else {
        return 0;
    };
    if cluster.is_empty() || cluster.starts_with('-') || !cluster.chars().all(|c| c.is_ascii_alphabetic()) {
        return 0;
    }
    cluster.bytes().filter(|&b| b == b'o').count()
}

/// Skips further POSIX shell options and their option values after a `-c` flag up to the script
/// argument (handling `-ceuo pipefail "…"`, `-euc -o pipefail "…"`, `-c -e "…"`, and `--`).
fn skip_posix_post_c_options<'a, 'b>(flag_token: &str, args: &'a [&'b str]) -> &'a [&'b str] {
    let mut rest = args.get(posix_option_values_consumed(flag_token)..).unwrap_or_default();
    while let Some((&token, tail)) = rest.split_first() {
        if token == "--" {
            return tail;
        }
        if !(token.starts_with('-') || token.starts_with('+')) || token.len() == 1 {
            break;
        }
        let values = posix_option_values_consumed(token);
        rest = tail.get(values..).unwrap_or_default();
    }
    rest
}

/// Whether the script after a shell's command option in `args` runs the Browse CLI. A POSIX
/// shell takes the script as one argument, the first after any further options (`sh -c -e …`,
/// `bash -ceuo pipefail …`, `bash -euc -o pipefail …`); `cmd` and PowerShell may also spread it
/// over the rest.
fn shell_script_runs_browse(shell: Option<&str>, args: &[&str], depth: usize) -> Option<&'static str> {
    // A known shell's first command option takes its script; with the shell unknown, an earlier
    // option may only look like one (`java -cp lib.jar`), so each is tried.
    let tries = if shell.is_some() { 1 } else { args.len() };
    let is_non_posix = matches!(shell, Some("cmd" | "powershell" | "pwsh"));
    args.iter().enumerate().filter(|(_, arg)| is_shell_command_flag(shell, arg)).take(tries).find_map(
        |(flag, flag_token)| {
            let raw_after = &args[flag + 1..];
            let is_posix_flag = !is_non_posix
                && (shell.is_some() || (flag_token.starts_with('-') && !flag_token.eq_ignore_ascii_case("-command")));
            let after = if is_posix_flag { skip_posix_post_c_options(flag_token, raw_after) } else { raw_after };
            let script = after.first()?;
            shell_commands(script)
                .iter()
                .find_map(|words| {
                    let words: Vec<&str> =
                        words.iter().map(String::as_str).skip_while(|word| SHELL_KEYWORDS.contains(word)).collect();
                    let words = strip_shell_redirections(&words);
                    command_line_runs_browse(&words, depth + 1)
                })
                .or_else(|| command_line_runs_browse(after, depth + 1))
        },
    )
}

/// An explicit `browse … mcp` sequence in an argument list whose program is unknown, the Browse
/// program possibly a versioned package a runner fetches (`-y opencode-browse@1.2.0 mcp`).
fn explicit_browse_mcp(args: &[&str]) -> Option<&'static str> {
    args.iter().enumerate().find_map(|(index, arg)| {
        let exe = browse_program(arg).or_else(|| browse_package(arg))?;
        args[index + 1..].iter().any(|later| later.eq_ignore_ascii_case("mcp")).then_some(exe)
    })
}

/// Splits a shell script into simple commands (at unquoted `;`, `&`, `|`, parentheses and
/// newlines), each a list of words with quotes removed: just enough to see what program each runs.
/// An `&` within a redirection (`2>&1`, `<&0`, `&>/dev/null`) separates nothing.
fn shell_commands(script: &str) -> Vec<Vec<String>> {
    fn end_word(words: &mut Vec<String>, word: &mut String) {
        if !word.is_empty() {
            words.push(std::mem::take(word));
        }
    }
    let mut commands = Vec::new();
    let mut words = Vec::new();
    let mut word = String::new();
    let mut quote = None;
    let mut chars = script.chars().peekable();
    while let Some(c) = chars.next() {
        match quote {
            Some(open) if c == open => quote = None,
            Some(_) => word.push(c),
            None => match c {
                '"' | '\'' => quote = Some(c),
                '&' if word.ends_with(['<', '>']) || chars.peek() == Some(&'>') => word.push(c),
                ';' | '&' | '|' | '(' | ')' | '\n' | '\r' => {
                    end_word(&mut words, &mut word);
                    commands.push(std::mem::take(&mut words));
                }
                c if c.is_whitespace() => end_word(&mut words, &mut word),
                c => word.push(c),
            },
        }
    }
    end_word(&mut words, &mut word);
    commands.push(words);
    commands.retain(|words| !words.is_empty());
    commands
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

    let mut scan = HarnessConfigScan::empty(harness_id);

    match harness_id {
        "claude" => scan_claude(&mut scan, env, project_dir, &mut hasher),
        "codex" => scan_codex(&mut scan, env, &mut hasher),
        "agy" => scan_agy(&mut scan, env, &mut hasher),
        "pi" => scan_pi(&mut scan, env, &mut hasher),
        "muse" => scan_muse(&mut scan, env, &mut hasher),
        "devin" => scan_devin(&mut scan, env, project_dir, &mut hasher),
        "grok" => scan_grok(&mut scan, env, project_dir, &mut hasher),
        _ => {}
    }

    scan.config_fingerprint = hex_digest(&hasher.finalize());
    scan
}

/// A server's program and its arguments: `command` and `args`, or `command` as the whole line in
/// one list (OpenCode), or as an object of `path` and `args` (Zed).
fn json_command_and_args(entry: &Value) -> (Option<&str>, Vec<String>) {
    let words = |list: Option<&Value>| -> Vec<String> {
        list.and_then(Value::as_array).into_iter().flatten().filter_map(Value::as_str).map(str::to_owned).collect()
    };
    match entry.get("command") {
        Some(line @ Value::Array(all)) => {
            (all.first().and_then(Value::as_str), words(Some(line)).into_iter().skip(1).collect())
        }
        Some(Value::Object(run)) => (run.get("path").and_then(Value::as_str), words(run.get("args"))),
        command => (command.and_then(Value::as_str), words(entry.get("args"))),
    }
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
    plugin_prefix: Option<&str>,
    config_source: NativeConfigSource,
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
        // Grok starts servers marked disabled=true. Only enabled=false and
        // the user's disabled_mcp_servers list turn them off.
        let enabled = if scan.harness_id == "grok" {
            entry.get("enabled") != Some(&Value::Bool(false))
        } else {
            json_server_enabled(entry)
        };
        if !enabled {
            continue;
        }
        let full_name = match plugin_prefix {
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
                config_source,
                is_personal: plugin_prefix.is_none(),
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
    // 1. Inspect `~/.claude.json` (or `$CLAUDE_CONFIG_DIR/.claude.json`).
    match read_config_file(&claude_json_path, "claude.json", hasher) {
        FileScan::Read(text) => match serde_json::from_str::<Value>(&text) {
            Ok(doc) if doc.is_object() => {
                if doc.get("claudeInChromeDefaultEnabled") == Some(&Value::Bool(true)) {
                    scan.claude_in_chrome_default_enabled = true;
                    scan.push_browser_path("claude-in-chrome");
                }
                let empty_disabled = BTreeSet::new();
                if let Some(servers) = doc.get("mcpServers").and_then(Value::as_object) {
                    scan_json_mcp_servers(scan, servers, &empty_disabled, None, NativeConfigSource::ClaudeJson);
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
                            scan.claude_in_chrome_project_enabled = true;
                            scan.push_browser_path("claude-in-chrome");
                        }
                        if let Some(servers) = proj.get("mcpServers").and_then(Value::as_object) {
                            scan_json_mcp_servers(
                                scan,
                                servers,
                                &disabled,
                                None,
                                NativeConfigSource::ClaudeProjectConfig,
                            );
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

    scan.claude_in_chrome_enabled = scan.claude_in_chrome_default_enabled || scan.claude_in_chrome_project_enabled;
    scan_claude_plugins(scan, &config_dir, None, hasher);
}

fn read_claude_plugin_file(
    scan: &mut HarnessConfigScan,
    path: &Path,
    label: &str,
    hasher: &mut Sha256,
) -> Option<Value> {
    match read_config_file(path, label, hasher) {
        FileScan::Read(text) => match serde_json::from_str::<Value>(&text) {
            Ok(doc) if doc.is_object() => return Some(doc),
            _ => scan.push_unreadable(path, false),
        },
        FileScan::Missing => {}
        error => scan.push_unreadable(path, matches!(error, FileScan::Oversized)),
    }
    None
}

/// Grok imports the servers of enabled Claude plugins by their bare server names,
/// even with Claude MCP imports disabled. Only Claude uses the other settings servers.
fn scan_claude_plugins(
    scan: &mut HarnessConfigScan,
    config_dir: &Path,
    grok: Option<&GrokConfig>,
    hasher: &mut Sha256,
) {
    let settings_path = config_dir.join("settings.json");
    let installed_plugins_path = config_dir.join("plugins").join("installed_plugins.json");

    let installed_paths =
        read_claude_plugin_file(scan, &installed_plugins_path, "claude.installed_plugins.json", hasher)
            .as_ref()
            .and_then(parse_claude_installed_plugins)
            .unwrap_or_default();
    let settings = read_claude_plugin_file(scan, &settings_path, "claude.settings.json", hasher).unwrap_or_default();
    let source = NativeConfigSource::ClaudeSettingsJson;
    let empty = BTreeSet::new();
    let excluded = grok.map_or(&empty, |config| &config.excluded_servers);
    if let Some(servers) = settings["mcpServers"].as_object().filter(|_| grok.is_none()) {
        scan_json_mcp_servers(scan, servers, excluded, None, source);
    }
    let enabled = &settings["enabledPlugins"];
    let mut keys: BTreeSet<_> = enabled.as_object().into_iter().flat_map(|map| map.keys()).collect();
    if grok.is_some() {
        // Grok can enable an installed plugin even if Claude never enabled it.
        keys.extend(installed_paths.keys());
    }
    for key in keys {
        let short = key.split('@').next().unwrap_or(key);
        let on = enabled[key].as_bool().unwrap_or(false);
        let active = grok.map_or(on, |config| config.plugin_enabled(short, "user", on));
        if !active {
            continue;
        }
        let before = scan.competing_servers.len();
        if let Some(install_path) = installed_paths.get(key).or_else(|| installed_paths.get(short)) {
            if let Some(config) = grok {
                config.scan_plugin(scan, install_path, None, hasher);
                continue;
            }
            let prefix = format!("plugin:{short}:");
            for rel in [".mcp.json", ".claude-plugin/plugin.json", "plugin.json"] {
                let path = install_path.join(rel);
                let label = format!("claude.plugin:{key}:{rel}");
                let Some(manifest) = read_claude_plugin_file(scan, &path, &label, hasher) else { continue };
                let servers = manifest["mcpServers"].as_object().or_else(|| {
                    if rel == ".mcp.json" {
                        manifest.as_object()
                    } else {
                        None
                    }
                });
                if let Some(servers) = servers {
                    scan_json_mcp_servers(scan, servers, excluded, Some(&prefix), source);
                }
            }
        }
        if scan.competing_servers.len() != before {
            continue;
        }
        let (id, classifier) = match short.to_ascii_lowercase().as_str() {
            "playwright" => (CLAUDE_KNOWN_BROWSER_PLUGINS[0], "@playwright/mcp"),
            "chrome-devtools-mcp" | "chrome-devtools" => (CLAUDE_KNOWN_BROWSER_PLUGINS[1], "chrome-devtools-mcp"),
            _ => continue,
        };
        let name = if grok.is_some() { id.rsplit(':').next().unwrap_or(id) } else { id };
        if !excluded.contains(name) {
            scan.push_browser_path(name);
            scan.push_competing(DetectedServer {
                name: name.to_owned(),
                kind: CompetingServerKind::Browser,
                classifier: classifier.to_owned(),
                config_source: source,
                is_personal: grok.is_some(),
            });
        }
    }
}

fn parse_claude_installed_plugins(doc: &Value) -> Option<BTreeMap<String, PathBuf>> {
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

    // 1. Record every enabled `[plugins]` entry that drives the browser or desktop.
    if let Some(plugins) = table.get("plugins").and_then(toml::Value::as_table) {
        let mut keys: Vec<&String> = plugins.keys().collect();
        keys.sort();
        for key in keys {
            let Some(kind) = classify_codex_plugin(key) else { continue };
            let enabled = match &plugins[key] {
                toml::Value::Boolean(b) => *b,
                toml::Value::Table(t) => t.get("enabled").and_then(toml::Value::as_bool).unwrap_or(true),
                _ => true,
            };
            if !enabled {
                continue;
            }
            if kind.matches(CapabilityKind::BrowserUse) {
                scan.push_browser_path(format!("plugin:{key}"));
            }
            if kind.matches(CapabilityKind::ComputerUse) {
                scan.push_computer_path(format!("plugin:{key}"));
            }
            scan.codex_plugins.insert(key.clone(), kind);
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
                scan.push_browser_path("mcp:cua_repl");
                scan.push_computer_path("mcp:cua_repl");
                scan.push_competing(DetectedServer {
                    name: name.clone(),
                    kind: CompetingServerKind::Both,
                    classifier: "cua_repl".to_owned(),
                    config_source: NativeConfigSource::CodexConfigToml,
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
                    config_source: NativeConfigSource::CodexConfigToml,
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
                        config_source: NativeConfigSource::CodexConfigToml,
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
                        config_source: NativeConfigSource::CodexConfigToml,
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
                    config_source: NativeConfigSource::CodexConfigToml,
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
                        scan_json_mcp_servers(
                            scan,
                            servers,
                            &empty_disabled,
                            None,
                            NativeConfigSource::AgyMcpConfigJson,
                        );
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
                    scan_json_mcp_servers(scan, servers, &empty_disabled, None, NativeConfigSource::PiMcpJson);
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
                        scan_json_mcp_servers(
                            scan,
                            servers,
                            &empty_disabled,
                            None,
                            NativeConfigSource::MuseSettingsJson,
                        );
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

/// A config file Devin reads MCP servers from: its own, or another tool's it imports from.
struct DevinSource {
    path: PathBuf,
    /// The key the servers are under.
    key: &'static str,
    /// Under the project's own entry in it, as Claude Code keeps a project's servers.
    of_project: bool,
    /// The switch of `read_config_from` that turns the import off; none for Devin's own.
    import: Option<&'static str>,
    config_source: NativeConfigSource,
}

/// The files Devin takes MCP servers from: its own, those that win for a name first (the
/// project's local, the project's, the person's; `config.json` held them before Devin 3000.3), then
/// the ones it imports from (docs.devin.ai/cli/reference/configuration/read-config-from). The
/// project's are left out where no project is asked about.
fn devin_sources(env: &HostEnv<'_>, project_dir: Option<&Path>) -> Vec<DevinSource> {
    use NativeConfigSource::{ClaudeJson, ClaudeProjectConfig, ClaudeSettingsJson, DevinConfigJson};

    let home = env.profile_or_home();
    let root = crate::devin::config::config_root(env);
    let codeium = env.path("WINDSURF_CODEIUM_DIR").unwrap_or_else(|| home.join(".codeium"));
    // Where Claude Code keeps its own, its `.claude.json` and its folder. Devin's docs name only the
    // home's: a `CLAUDE_CONFIG_DIR` is looked in as well, not instead.
    let claude: Vec<_> = std::iter::once((home.join(".claude.json"), home.join(".claude")))
        .chain(env.path("CLAUDE_CONFIG_DIR").map(|dir| (dir.join(".claude.json"), dir)))
        .collect();
    let mut sources = Vec::new();
    let mut add = |path: PathBuf, key, import, config_source| {
        let of_project = config_source == ClaudeProjectConfig && path.ends_with(".claude.json");
        sources.push(DevinSource { path, key, of_project, import, config_source });
    };
    let own = |dir: PathBuf, names: &[&str], add: &mut dyn FnMut(PathBuf, &'static str, _, _)| {
        for name in names {
            for key in ["mcpServers", "mcp_servers"] {
                add(dir.join(name), key, None, DevinConfigJson);
            }
        }
    };
    if let Some(project) = project_dir {
        let names = ["mcp_config.local.json", "config.local.json", "mcp_config.json", "config.json"];
        own(project.join(".devin"), &names, &mut add);
    }
    own(root.join("devin"), &["mcp_config.json", "config.json"], &mut add);
    own(home.join(".devin"), &["config.json"], &mut add);
    if let Some(project) = project_dir {
        for (claude_json, _) in &claude {
            add(claude_json.clone(), "mcpServers", Some("claude"), ClaudeProjectConfig);
        }
        add(project.join(".cursor/mcp.json"), "mcpServers", Some("cursor"), DevinConfigJson);
        add(project.join(".mcp.json"), "mcpServers", Some("claude"), ClaudeProjectConfig);
        for name in ["settings.local.json", "settings.json"] {
            add(project.join(".claude").join(name), "mcpServers", Some("claude"), ClaudeSettingsJson);
        }
        add(project.join("opencode.json"), "mcp", Some("opencode"), DevinConfigJson);
        add(project.join(".zed/settings.json"), "context_servers", Some("zed"), DevinConfigJson);
    }
    add(codeium.join("windsurf").join("mcp_config.json"), "mcpServers", Some("windsurf"), DevinConfigJson);
    for (claude_json, folder) in &claude {
        add(claude_json.clone(), "mcpServers", Some("claude"), ClaudeJson);
        for name in ["settings.local.json", "settings.json", "mcp_servers.json"] {
            add(folder.join(name), "mcpServers", Some("claude"), ClaudeSettingsJson);
        }
    }
    add(root.join("opencode").join("opencode.json"), "mcp", Some("opencode"), DevinConfigJson);
    add(root.join("zed").join("settings.json"), "context_servers", Some("zed"), DevinConfigJson);
    sources
}

fn scan_devin(scan: &mut HarnessConfigScan, env: &HostEnv<'_>, project_dir: Option<&Path>, hasher: &mut Sha256) {
    let carried = OwnRead::of(Some(&crate::devin::config::persons(env)));
    scan.devin_config_not_carried = !crate::devin::config::can_be_carried(carried.as_own());
    // Each file once, however many of its keys are looked at. None where it holds no object.
    let mut files: BTreeMap<PathBuf, Option<serde_json::Map<String, Value>>> = BTreeMap::new();
    // The import switches named, by the config that wins for each.
    let mut imports: BTreeMap<String, bool> = BTreeMap::new();
    // Devin's own are one by name. Whether one of those also stands in for an imported server of
    // its name is not documented: each imported one counts. So does one the person switched off in
    // Claude Code alone (`disabledMcpServers`, `disabledMcpjsonServers`): nothing in Devin 3000.18.2's
    // import reads those lists.
    let mut own = BTreeSet::new();
    let project = project_dir.map(normalize_path_str);
    for source in devin_sources(env, project_dir) {
        if source.import.is_some_and(|tool| imports.get(tool) == Some(&false)) {
            continue;
        }
        if !files.contains_key(&source.path) {
            let label = format!("devin.{}", files.len());
            let read = read_config_file(&source.path, &label, hasher);
            let doc = match &read {
                // As Devin reads its own and those it imports: comments and all.
                FileScan::Read(text) => crate::session_role::own_object(crate::OwnSettings::Read(text), true),
                _ => None,
            };
            if doc.is_none() && !matches!(read, FileScan::Missing) {
                scan.push_unreadable(&source.path, matches!(read, FileScan::Oversized));
            }
            if source.import.is_none() {
                let switches = doc.as_ref().and_then(|doc| doc.get("read_config_from")).and_then(Value::as_object);
                for (tool, on) in switches.into_iter().flatten() {
                    imports.entry(tool.clone()).or_insert(on != &Value::Bool(false));
                }
            }
            files.insert(source.path.clone(), doc);
        }
        let Some(doc) = files.get(&source.path).and_then(Option::as_ref) else { continue };
        let entry = |projects: &Value| {
            // By its path, which Claude Code writes with `/` on Windows too.
            let mut entries = projects.as_object()?.iter();
            let ours = |path: &str| project.as_deref() == Some(&normalize_path_str(Path::new(path)));
            entries.find(|(path, _)| ours(path)).and_then(|(_, entry)| entry.get(source.key)).cloned()
        };
        let found = if source.of_project { doc.get("projects").and_then(entry) } else { doc.get(source.key).cloned() };
        for (name, entry) in found.iter().filter_map(Value::as_object).flatten() {
            if source.import.is_some() || own.insert(name.clone()) {
                let one = serde_json::Map::from_iter([(name.clone(), entry.clone())]);
                scan_json_mcp_servers(scan, &one, &BTreeSet::new(), None, source.config_source);
            }
        }
    }
}

fn read_grok_config(path: &Path, hasher: &mut Sha256) -> Result<Value, FileScan> {
    let toml = path.ends_with("config.toml");
    let label = if toml {
        "grok.config.toml"
    } else if path.ends_with("registry.json") {
        "grok.registry.json"
    } else {
        "grok.mcp.json"
    };
    match read_config_file(path, label, hasher) {
        FileScan::Read(text) => {
            let doc = if toml { toml::from_str::<Value>(&text).ok() } else { serde_json::from_str(&text).ok() };
            doc.filter(Value::is_object).ok_or(FileScan::Unreadable)
        }
        error => Err(error),
    }
}

#[derive(Default)]
struct GrokConfig {
    user_plugins: BTreeSet<String>,
    project_plugins: BTreeSet<String>,
    disabled_plugins: BTreeSet<String>,
    paths: BTreeSet<PathBuf>,
    // Disabled server names and names already defined by higher-priority Grok TOML.
    excluded_servers: BTreeSet<String>,
}

impl GrokConfig {
    fn enabled_plugins(&self, scope: &str) -> &BTreeSet<String> {
        if scope == "project" {
            &self.project_plugins
        } else {
            &self.user_plugins
        }
    }

    fn plugin_enabled(&self, name: &str, scope: &str, default: bool) -> bool {
        if self.disabled_plugins.contains(name) {
            return false;
        }
        let enabled = self.enabled_plugins(scope);
        // Full IDs include an opaque path hash. Check all matching scope/name pairs,
        // but never let a different ID's disable hide a live server.
        default
            || enabled.contains(name)
            || enabled.iter().any(|id| {
                let Some((kind, rest)) = id.split_once('/') else { return false };
                kind == scope
                    && rest.split_once('/').is_some_and(|(_, key)| key == name)
                    && !self.disabled_plugins.contains(id)
            })
    }

    fn scan_mcp(&self, scan: &mut HarnessConfigScan, path: &Path, source: NativeConfigSource, hasher: &mut Sha256) {
        match read_grok_config(path, hasher) {
            Ok(doc) => match doc.get("mcpServers") {
                Some(Value::Object(servers)) => {
                    scan_json_mcp_servers(scan, servers, &self.excluded_servers, None, source)
                }
                Some(_) => scan.push_unreadable(path, false),
                None => {}
            },
            Err(FileScan::Missing) => {}
            Err(error) => scan.push_unreadable(path, matches!(error, FileScan::Oversized)),
        }
    }

    fn scan_plugins(&self, scan: &mut HarnessConfigScan, dir: &Path, scope: &str, hasher: &mut Sha256) {
        let installed = dir.ends_with("installed-plugins");
        if !installed && self.enabled_plugins(scope).is_empty() {
            return;
        }
        let entries = std::fs::read_dir(dir).and_then(|entries| {
            entries.map(|entry| entry.map(|entry| entry.path())).collect::<std::io::Result<Vec<_>>>()
        });
        let mut plugins = match entries {
            Ok(paths) => paths,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => {
                scan.push_unreadable(dir, false);
                return;
            }
        };
        plugins.retain(|path| path.is_dir());
        plugins.sort();
        if installed {
            grok_installed_plugins(self, scan, dir, &mut plugins, hasher);
        }
        for plugin in plugins {
            self.scan_plugin(scan, &plugin, Some(scope), hasher);
        }
    }

    // Claude imports have already passed the activation check on the registry key.
    // Grok-native plugins are enabled by manifest name or the entire folder name.
    fn scan_plugin(&self, scan: &mut HarnessConfigScan, plugin: &Path, grok_scope: Option<&str>, hasher: &mut Sha256) {
        let manifest =
            ["plugin.json", ".grok-plugin/plugin.json", ".claude-plugin/plugin.json", ".cursor-plugin/plugin.json"]
                .map(|file| plugin.join(file))
                .into_iter()
                .find(|file| file.exists())
                .unwrap_or_else(|| plugin.join("plugin.json"));
        let doc = if grok_plugin_file(plugin, &manifest) {
            read_grok_config(&manifest, hasher)
        } else {
            Err(FileScan::Unreadable)
        };
        let source = if let Some(scope) = grok_scope {
            let name = doc.as_ref().ok().and_then(|doc| doc["name"].as_str()).or_else(|| plugin.file_name()?.to_str());
            if !name.is_some_and(|name| self.plugin_enabled(name, scope, scope == "config")) {
                return;
            }
            NativeConfigSource::GrokConfigToml
        } else {
            NativeConfigSource::ClaudeSettingsJson
        };
        let mut mcp = plugin.join(".mcp.json");
        match doc {
            Ok(doc) => match &doc["mcpServers"] {
                Value::Object(servers) => scan_json_mcp_servers(scan, servers, &self.excluded_servers, None, source),
                Value::String(file) => {
                    let relative = Path::new(file);
                    if !grok_relative_path(relative) {
                        scan.push_unreadable(&manifest, false);
                        return;
                    }
                    mcp = plugin.join(relative);
                }
                _ => {}
            },
            Err(FileScan::Missing) => {}
            Err(error) => scan.push_unreadable(&manifest, matches!(error, FileScan::Oversized)),
        }
        if grok_plugin_file(plugin, &mcp) {
            self.scan_mcp(scan, &mcp, source, hasher);
        } else {
            scan.push_unreadable(&mcp, false);
        }
    }
}

fn grok_relative_path(path: &Path) -> bool {
    use std::path::Component;
    !path.as_os_str().is_empty() && path.components().all(|c| matches!(c, Component::Normal(_) | Component::CurDir))
}

// Grok clones the whole repository for subfolder installs. The registry records
// the absolute checkout path and each plugin's relative directory within it.
fn grok_registry_plugins(root: &Path, registry: &Value) -> Option<Vec<PathBuf>> {
    use std::io::ErrorKind::NotFound;
    use std::path::Component;
    let mut plugins = Vec::new();
    for repo in registry["repos"].as_object()?.values() {
        let path = Path::new(repo["path"].as_str()?);
        if !path.is_absolute() || path.components().any(|c| c == Component::ParentDir) {
            return None;
        }
        let checkout = match path.canonicalize() {
            Ok(checkout) => checkout,
            Err(err) if err.kind() == NotFound => continue,
            Err(_) => return None,
        };
        if checkout == root || !checkout.starts_with(root) || !checkout.is_dir() {
            return None;
        }
        for plugin in repo["plugins"].as_object()?.values() {
            let Some(subdir) = plugin.as_object()?.get("subdir") else { continue };
            let relative = Path::new(subdir.as_str()?);
            if !grok_relative_path(relative) {
                return None;
            }
            // Keep the registered subdir basename (not a symlink target's basename)
            // for manifest-less plugins, while validating containment on the target.
            let normalized: PathBuf = relative.components().filter(|c| *c != Component::CurDir).collect();
            let plugin = checkout.join(normalized);
            let target = match plugin.canonicalize() {
                Ok(target) => target,
                Err(err) if err.kind() == NotFound => continue,
                Err(_) => return None,
            };
            if !target.starts_with(&checkout) || !target.is_dir() {
                return None;
            }
            plugins.push(plugin);
        }
    }
    Some(plugins)
}

fn grok_installed_plugins(
    config: &GrokConfig,
    scan: &mut HarnessConfigScan,
    dir: &Path,
    plugins: &mut Vec<PathBuf>,
    hasher: &mut Sha256,
) {
    let Ok(root) = dir.canonicalize() else {
        scan.push_unreadable(dir, false);
        plugins.clear();
        return;
    };
    let registry = dir.join("registry.json");
    let doc =
        if grok_plugin_file(dir, &registry) { read_grok_config(&registry, hasher) } else { Err(FileScan::Unreadable) };
    match doc {
        Ok(doc) => match grok_registry_plugins(&root, &doc) {
            Some(paths) => plugins.extend(paths),
            None => scan.push_unreadable(&registry, false),
        },
        Err(FileScan::Missing) => {}
        Err(error) => scan.push_unreadable(&registry, matches!(error, FileScan::Oversized)),
    }

    // Validate and deduplicate by target, but keep the installed name. A
    // manifest-less plugin can be enabled by any of its registered or local names.
    let mut by_target = BTreeMap::new();
    for path in plugins.drain(..) {
        let target = match path.canonicalize() {
            Ok(target) if target != root && target.starts_with(&root) => target,
            _ => {
                scan.push_unreadable(&path, false);
                continue;
            }
        };
        if path.file_name().and_then(|n| n.to_str()).is_some_and(|name| config.plugin_enabled(name, "user", false)) {
            by_target.insert(target, path);
        } else {
            by_target.entry(target).or_insert(path);
        }
    }
    plugins.extend(by_target.into_values());
}

// A plugin may redirect mcpServers to another file inside the plugin. Never
// follow a link outside it or open a special file while scanning project data.
fn grok_plugin_file(plugin: &Path, file: &Path) -> bool {
    match file.canonicalize() {
        Ok(target) => plugin.canonicalize().is_ok_and(|dir| target.starts_with(dir) && target.is_file()),
        Err(err) => err.kind() == std::io::ErrorKind::NotFound,
    }
}

// Grok resolves relative plugin paths from the launch directory, including paths
// from the user's config. Never fall back to the host process's working directory.
fn grok_plugin_path(raw: &str, env: &HostEnv<'_>, project: Option<&Path>) -> std::io::Result<PathBuf> {
    use std::io::ErrorKind::InvalidInput;
    use std::path::Component;
    let mut parts = Path::new(raw).components();
    let first = parts.next().ok_or(InvalidInput)?.as_os_str().to_str().ok_or(InvalidInput)?;
    let path = match first {
        "~" | "$HOME" | "${HOME}" => env.profile_or_home().join(parts.as_path()),
        _ if first.starts_with('$') => {
            let key = first[1..].strip_prefix('{').and_then(|s| s.strip_suffix('}')).unwrap_or(&first[1..]);
            env.path(key).ok_or(InvalidInput)?.join(parts.as_path())
        }
        _ => PathBuf::from(raw),
    };
    if path.components().any(|c| c == Component::ParentDir) {
        return Err(InvalidInput.into());
    }
    let path = if path.is_absolute() {
        path
    } else {
        let project = project.ok_or(InvalidInput)?;
        let plugin = project.join(path);
        if !plugin.canonicalize()?.starts_with(project.canonicalize()?) {
            return Err(InvalidInput.into());
        }
        plugin
    };
    std::fs::read_dir(&path)?;
    Ok(path)
}

fn scan_grok(scan: &mut HarnessConfigScan, env: &HostEnv<'_>, project_dir: Option<&Path>, hasher: &mut Sha256) {
    let home = crate::grok::home(env);
    let mut dirs = Vec::new();
    if let Some(project) = project_dir {
        // A worktree has a .git file. Outside a repository only the project
        // itself contributes local configuration.
        let root = project.ancestors().find(|dir| dir.join(".git").exists()).unwrap_or(project);
        dirs.extend(project.ancestors().take_while(|dir| *dir != root));
        dirs.push(root);
        dirs.reverse();
    }
    let local: Vec<_> = dirs.iter().map(|dir| dir.join(".grok")).filter(|dir| dir != &home).collect();
    let mut config = GrokConfig::default();
    let mut tables = Vec::new();
    for dir in std::iter::once(&home).chain(&local) {
        let path = dir.join("config.toml");
        let mut doc = match read_grok_config(&path, hasher) {
            Ok(doc) => doc,
            Err(FileScan::Missing) => continue,
            Err(error) => {
                scan.push_unreadable(&path, matches!(error, FileScan::Oversized));
                continue;
            }
        };
        // Project config can disable any plugin but can only enable project plugins.
        let names = |key: &str| doc["plugins"][key].as_array().into_iter().flatten().filter_map(Value::as_str);
        config.disabled_plugins.extend(names("disabled").map(str::to_owned));
        if dir == &home {
            config.user_plugins.extend(names("enabled").map(str::to_owned));
            if let Some(disabled) = doc["disabled_mcp_servers"].as_array() {
                config.excluded_servers.extend(disabled.iter().filter_map(Value::as_str).map(str::to_owned));
            }
        } else {
            config.project_plugins.extend(names("enabled").map(str::to_owned));
        }
        for raw in names("paths") {
            match grok_plugin_path(raw, env, project_dir) {
                Ok(plugin) => {
                    config.paths.insert(plugin);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(_) => scan.push_unreadable(&path, false),
            }
        }
        match doc.get_mut("mcp_servers") {
            Some(Value::Object(servers)) => tables.push(std::mem::take(servers)),
            Some(_) => scan.push_unreadable(&path, false),
            None => {}
        }
    }
    // A project definition replaces the whole lower-priority transport, even when off.
    // Grok 2.0.25 ignores a flag-only project table (confirmed by mcp list --json).
    for table in tables.iter_mut().rev() {
        table.retain(|name, entry| {
            ["command", "url", "urlTemplate", "url_template"].iter().any(|key| entry.get(key).is_some())
                && config.excluded_servers.insert(name.clone())
        });
    }
    for table in tables {
        scan_json_mcp_servers(scan, &table, &BTreeSet::new(), None, NativeConfigSource::GrokConfigToml);
    }
    for dir in &dirs {
        config.scan_mcp(scan, &dir.join(".mcp.json"), NativeConfigSource::ClaudeProjectConfig, hasher);
    }
    config.project_plugins.extend(config.user_plugins.iter().cloned());
    config.scan_plugins(scan, &home.join("plugins"), "user", hasher);
    config.scan_plugins(scan, &home.join("installed-plugins"), "user", hasher);
    for dir in local {
        config.scan_plugins(scan, &dir.join("plugins"), "project", hasher);
    }
    for dir in dirs {
        config.scan_plugins(scan, &dir.join(".claude/plugins"), "project", hasher);
    }
    for plugin in &config.paths {
        config.scan_plugin(scan, plugin, Some("config"), hasher);
    }
    let claude = env.profile_or_home().join(".claude");
    let custom = env.path("CLAUDE_CONFIG_DIR").filter(|dir| *dir != claude);
    for dir in std::iter::once(claude).chain(custom) {
        config.scan_plugins(scan, &dir.join("plugins"), "user", hasher);
        scan_claude_plugins(scan, &dir, Some(&config), hasher);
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
        "grok" => "Grok Build",
        _ => "this harness",
    }
}

fn codex_server_key_safe(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

/// The text before `@` in a Codex plugin ID (`chrome@openai-bundled` → `chrome`).
fn codex_plugin_base(id: &str) -> &str {
    id.split_once('@').map_or(id, |(base, _)| base)
}

/// Classifies a Codex `[plugins]` key by its base name, so a bare legacy key, a canonical ID and
/// a custom marketplace key (`chrome`, `chrome@openai-bundled`, `chrome@my-market`) match alike.
fn classify_codex_plugin(key: &str) -> Option<CompetingServerKind> {
    let base = codex_plugin_base(key).to_ascii_lowercase();
    CODEX_PLUGIN_FAMILIES
        .into_iter()
        .find(|(_, ids)| ids.iter().any(|id| codex_plugin_base(id) == base))
        .map(|(kind, _)| kind)
}

/// Whether a plugin ID can be written as the dotted path in `-c plugins.<id>.enabled=false`.
/// Codex splits that path on every `.`: `codex 0.178.0` reads `chrome@my.market` from
/// `config.toml`, but `-c plugins.chrome@my.market.enabled=false` stops it at startup.
fn codex_plugin_key_safe(id: &str) -> bool {
    match id.split_once('@') {
        Some((name, marketplace)) => codex_server_key_safe(name) && codex_server_key_safe(marketplace),
        None => codex_server_key_safe(id),
    }
}

fn has_native_integration(harness_id: &str, capability: CapabilityKind, scan: &HarnessConfigScan) -> bool {
    match (harness_id, capability) {
        // Claude Code ships built-in `claude-in-chrome` and `computer-use`.
        ("claude", CapabilityKind::BrowserUse | CapabilityKind::ComputerUse) => true,
        // Devin ships built-in `browser_preview`, `browser_tab` and `computer` tools.
        ("devin", CapabilityKind::BrowserUse | CapabilityKind::ComputerUse) => true,
        // Antigravity ships built-in `browser` subagent; Computer Use only if personal server exists.
        ("agy", CapabilityKind::BrowserUse) => true,
        ("agy", CapabilityKind::ComputerUse) => !scan.native_computer_paths.is_empty(),
        // Codex, Pi, Muse: native paths exist only where detected in config/env.
        (_, CapabilityKind::BrowserUse) => !scan.native_browser_paths.is_empty(),
        (_, CapabilityKind::ComputerUse) => !scan.native_computer_paths.is_empty(),
    }
}

/// Server keys are user-controlled. Keep raw names for launch overrides only. Even a
/// basename could identify a project, so hide path-like keys on both host platforms.
pub fn sanitize_native_source_name(raw: &str) -> String {
    if raw.contains(['/', '\\']) {
        return "[personal-mcp]".to_owned();
    }
    let name: String = raw.chars().filter(|c| !c.is_control()).take(64).collect();
    if name.trim().is_empty() {
        return "[personal-mcp]".to_owned();
    }
    name
}

fn codex_switch_behavior(safe: bool, coupled: bool, strip_service: bool) -> NativeSwitchBehavior {
    use NativeSwitchBehavior::*;
    if !safe {
        ManualDisableRequired
    } else if coupled {
        AutoDisabledWhenBothConsensFlow
    } else if strip_service {
        AutoServiceStripped
    } else {
        AutoDisabled
    }
}

fn native_sources(
    harness_id: &str,
    capability: CapabilityKind,
    scan: &HarnessConfigScan,
    machine: &MachineFacts,
    strip_failed: bool,
) -> Vec<HarnessNativeSource> {
    use NativeConfigSource as Config;
    use NativeSourceKind as Kind;
    use NativeSwitchBehavior::*;

    let mut sources = Vec::new();
    let mut add = |name: &str, classifier: Option<&str>, kind, config_source, on_switch_to_consensflow| {
        let name = sanitize_native_source_name(name);
        // Classifiers are fixed signature labels from the scanner, never payloads.
        let classifier = classifier.filter(|label| *label != name).map(str::to_owned);
        sources.push(HarnessNativeSource { name, classifier, kind, config_source, on_switch_to_consensflow });
    };
    let browser = capability == CapabilityKind::BrowserUse;
    let codex_coupled = harness_id == "codex" && scan.is_codex_coupled();
    match harness_id {
        "claude" => {
            let (name, global, project) = if browser {
                ("claude-in-chrome", scan.claude_in_chrome_default_enabled, scan.claude_in_chrome_project_enabled)
            } else {
                ("computer-use", false, scan.claude_computer_use_enabled)
            };
            let (kind, config) = if global {
                (Kind::BuiltInEnabledGlobal, Config::ClaudeJson)
            } else if project {
                (Kind::BuiltInEnabledProject, Config::ClaudeProjectConfig)
            } else {
                (Kind::BuiltInAvailable, Config::BuiltIn)
            };
            add(name, None, kind, config, AutoDisabled);
        }
        "codex" => {
            for (id, kind) in &scan.codex_plugins {
                if kind.matches(capability) {
                    let behavior = codex_switch_behavior(codex_plugin_key_safe(id), codex_coupled, false);
                    add(id, None, Kind::Plugin, Config::CodexConfigToml, behavior);
                }
            }
        }
        "agy" if browser => {
            let behavior = if machine.launch_dir_has_percent { ManualDisableRequired } else { AutoDisabled };
            add("subagent:browser", None, Kind::BuiltInEnabledGlobal, Config::BuiltIn, behavior);
        }
        "devin" => {
            let name = if browser { "browser_preview" } else { "computer" };
            let behavior = if scan.devin_config_not_carried { ManualDisableRequired } else { AutoDisabled };
            add(name, None, Kind::BuiltInAvailable, Config::BuiltIn, behavior);
        }
        "muse" => {
            let name = if browser { "muse:browser" } else { "muse:cua" };
            if scan.muse_cua_gate_active {
                add(name, None, Kind::BuiltInEnabledEnv, Config::MuseEnv, AutoDisabledWhenBothConsensFlow);
            }
            if scan.muse_saved_start_on {
                add(name, None, Kind::BuiltInEnabledGlobal, Config::MuseSettingsJson, AutoDisabledWhenBothConsensFlow);
            }
        }
        _ => {}
    }

    // List the harness's own integrations before any personal servers, in scan order.
    for personal in [false, true] {
        for server in &scan.competing_servers {
            if server.is_personal != personal || !server.kind.matches(capability) {
                continue;
            }
            let kind = if harness_id == "grok" && server.config_source == Config::ClaudeSettingsJson {
                Kind::Plugin
            } else if personal {
                Kind::PersonalMcp
            } else if harness_id == "claude" {
                Kind::Plugin
            } else {
                Kind::BuiltInEnabledGlobal
            };
            let behavior = match harness_id {
                "claude" => AutoDisabled,
                "codex" => codex_switch_behavior(
                    codex_server_key_safe(&server.name),
                    codex_coupled,
                    !personal && server.name == "node_repl" && !strip_failed,
                ),
                "pi" | "grok" if browser => ToolsExcludedServerStarts,
                _ => ManualDisableRequired,
            };
            add(&server.name, Some(&server.classifier), kind, server.config_source, behavior);
        }
    }
    sources
}

fn active_native_paths(harness_id: &str, capability: CapabilityKind, scan: &HarnessConfigScan) -> Vec<String> {
    let paths = match capability {
        CapabilityKind::BrowserUse => &scan.native_browser_paths,
        CapabilityKind::ComputerUse => &scan.native_computer_paths,
    };
    if !paths.is_empty() {
        return paths.iter().map(|name| sanitize_native_source_name(name)).collect();
    }
    match (harness_id, capability) {
        ("claude", CapabilityKind::BrowserUse) => vec!["claude-in-chrome".to_owned()],
        ("claude", CapabilityKind::ComputerUse) => vec!["computer-use".to_owned()],
        ("agy", CapabilityKind::BrowserUse) => vec!["subagent:browser".to_owned()],
        ("devin", CapabilityKind::BrowserUse) => vec!["browser_preview".to_owned()],
        ("devin", CapabilityKind::ComputerUse) => vec!["computer".to_owned()],
        _ => Vec::new(),
    }
}

/// Competing personal servers, and Codex plugins, that cannot be cleanly disabled per launch on
/// this harness.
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
            // Pi and Grok can exclude browser tools per launch. Desktop drivers
            // can connect at startup even when none of their tools are called.
            ("pi" | "grok", CapabilityKind::BrowserUse) => false,
            _ => server.is_personal,
        };
        if un_suppressible && !blocked.contains(&server.name) {
            blocked.push(server.name.clone());
        }
    }
    // Codex plugins whose ID cannot be written as a `-c` dotted path.
    for (id, kind) in &scan.codex_plugins {
        if kind.matches(capability) && !codex_plugin_key_safe(id) && !blocked.contains(id) {
            blocked.push(id.clone());
        }
    }
    blocked
}

/// Whether this harness can switch its own Browser Use and Computer Use off only together.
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

/// Native paths a row staying on the harness's own integration flags: only when several compete.
fn duplicate_native_paths(native_paths: Vec<String>) -> Vec<String> {
    if native_paths.len() > 1 {
        native_paths
    } else {
        Vec::new()
    }
}

/// What a capability falls back to when it does not follow `ConsensFlow`.
fn fallback_integration(
    harness_id: &str,
    capability: CapabilityKind,
    scan: &HarnessConfigScan,
) -> HarnessEffectiveIntegration {
    if has_native_integration(harness_id, capability, scan) {
        HarnessEffectiveIntegration::Native
    } else {
        HarnessEffectiveIntegration::None
    }
}

fn follows_consensflow(row: &HarnessCapabilityRow) -> bool {
    row.effective_integration == HarnessEffectiveIntegration::ConsensFlow
}

/// Evaluates one capability row on its own under `eval-bcu-06.md` §3.4 priority rules 1–9.
/// Rule 6 (coupled harnesses) spans both rows and is applied by [`plan_harness_capabilities`].
fn evaluate_row(
    harness_id: &str,
    capability: CapabilityKind,
    chosen: CapabilityMode,
    scan: &HarnessConfigScan,
    machine: &MachineFacts,
    engine_probe: &EngineReadiness,
    surface_probe: Option<&SurfaceProbeOutcome>,
) -> HarnessCapabilityRow {
    let display_name = harness_display_name(harness_id);
    let verified = surface_probe.is_some_and(|p| p.verified);
    let has_native = has_native_integration(harness_id, capability, scan);
    let native_paths = active_native_paths(harness_id, capability, scan);
    let native_conflicts = duplicate_native_paths(native_paths.clone());
    let fallback_effective = fallback_integration(harness_id, capability, scan);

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
        native_sources: if machine.harness_installed && has_native {
            native_sources(
                harness_id,
                capability,
                scan,
                machine,
                surface_probe.is_some_and(|p| p.codex_node_repl_strip_failed),
            )
        } else {
            Vec::new()
        },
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
                let file = p.rsplit(['/', '\\']).next().unwrap_or_default();
                if scan.unreadable_oversized.contains(p) {
                    format!("{file} (exceeds 4 MiB safety limit)")
                } else {
                    file.to_owned()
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

    // Rule 7: recognized personal competing server that cannot be switched off on this harness.
    let blocked_servers: Vec<_> = non_disableable_servers(harness_id, capability, scan)
        .iter()
        .map(|name| sanitize_native_source_name(name))
        .collect();
    if !blocked_servers.is_empty() {
        let remediation = if harness_id == "pi"
            && capability == CapabilityKind::ComputerUse
            && blocked_servers.iter().any(|s| s == "cua-driver" || s == "cua_driver")
        {
            "Set enabled: false for cua-driver in Pi's mcp.json, or keep Native.".to_owned()
        } else if harness_id == "pi" {
            format!("Set enabled: false for {} in Pi's mcp.json, or keep Native.", blocked_servers.join(", "))
        } else if harness_id == "devin" {
            format!(
                "Remove {} from Devin's own settings, or from the tool Devin imports it from (Claude Code, Cursor, Windsurf, OpenCode or Zed), or keep Native.",
                blocked_servers.join(", ")
            )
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

    // Devin's own tools are switched off in the launch's copy of its config alone: with no copy, the
    // board's would stand beside them.
    if harness_id == "devin" && scan.devin_config_not_carried {
        let tools = if capability == CapabilityKind::BrowserUse { "browser tools" } else { "computer tool" };
        return make_row(
            HarnessEffectiveIntegration::Native,
            HarnessCapabilityState::Unavailable,
            "configUnreadable",
            Some(format!(
                "Devin's own {tools} cannot be switched off: its config.json is over 1 MiB, still holds MCP servers, or is not in the shape Devin documents. Start Devin once by itself, which moves its MCP servers to mcp_config.json, correct config.json, or keep Native."
            )),
            Vec::new(),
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

    // Pi and Grok Browser Use: excluded browser servers still start passively
    // at launch but cannot be called -> always `Unverified` with explicit startup note.
    if matches!(harness_id, "pi" | "grok") && capability == CapabilityKind::BrowserUse {
        let excluded: Vec<String> = scan
            .competing_servers
            .iter()
            .filter(|s| s.kind.matches(CapabilityKind::BrowserUse))
            .map(|s| sanitize_native_source_name(&s.name))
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
    let evaluate = |capability: CapabilityKind, chosen: CapabilityMode| {
        evaluate_row(harness_id, capability, chosen, scan, machine, engine_probe, surface_probe)
    };
    let mut browser_row = evaluate(CapabilityKind::BrowserUse, settings.browser_use);
    let mut computer_row = evaluate(CapabilityKind::ComputerUse, settings.computer_use);

    // Rule 6: a coupled harness (Codex with `unified-computer-use`, Muse with its CUA gate) can
    // switch its own Browser Use and Computer Use off only together, so it follows ConsensFlow
    // only when BOTH are selected and BOTH replacements are ready. Otherwise the one row that would
    // have followed stays on the harness's own integration and says why; a row that failed on its
    // own keeps its reason. A replacement is ready when its row would follow ConsensFlow if chosen.
    if is_coupled_harness(harness_id, scan) && follows_consensflow(&browser_row) != follows_consensflow(&computer_row) {
        let (held, other) = if follows_consensflow(&browser_row) {
            (&mut browser_row, &computer_row)
        } else {
            (&mut computer_row, &browser_row)
        };
        let display_name = harness_display_name(harness_id);
        let (reason, remediation) = if other.reason == "nativeDisableFailed" {
            ("nativeDisableFailed", other.remediation.clone())
        } else if follows_consensflow(&evaluate(other.capability, CapabilityMode::ConsensFlow)) {
            (
                "nativeCoupled",
                Some(format!(
                    "Set both Browser Use and Computer Use to ConsensFlow, or both to Native, for {display_name} to follow."
                )),
            )
        } else {
            (
                "nativeCoupledReplacementNotReady",
                Some(format!(
                    "{display_name} bundles Browser Use and Computer Use together and stays Native until both ConsensFlow replacements are ready and selected."
                )),
            )
        };
        held.effective_integration = fallback_integration(harness_id, held.capability, scan);
        held.state = HarnessCapabilityState::Unavailable;
        held.reason = reason.to_owned();
        held.remediation = remediation;
        held.detected_conflicts = duplicate_native_paths(active_native_paths(harness_id, held.capability, scan));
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
            "grok" if browser_cf => {
                for server in &scan.competing_servers {
                    if server.kind.matches(CapabilityKind::BrowserUse) {
                        push_unique(&mut launch.grok.deny_servers, server.name.clone());
                    }
                }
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
/// competing browser or desktop MCP servers / flags (`T-1639` #4) across all supported harnesses,
/// first merging Codex base `[mcp_servers.*]` definitions (including `enabled = false` entries from
/// `config.toml`) before classifying member `-c`/`--config` overrides (`T-1660` #4).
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
        "agy" => inspect_json_flag_member_args(opts, &["--mcp-config"], cwd),
        "devin" => inspect_devin_member_args(opts, cwd),
        // These can select unscanned config roots or change MCP tool access
        // outside the per-server denies derived from the project scan.
        "grok"
            if has_flag(
                opts,
                &[
                    "--cwd",
                    "-w",
                    "--worktree",
                    "--plugin-dir",
                    "--add-dir",
                    "--mcp-config",
                    "--allow",
                    "--allowedTools",
                    "--allowed-tools",
                ],
            ) =>
        {
            MemberArgsConflicts::both()
        }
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

    let tokens: Vec<&str> = tokens.into_iter().collect();
    let (browser_signature, computer_signature) = match_signatures(tokens.iter().copied());
    MemberArgsConflicts {
        browser_conflict: browser_signature.is_some()
            || tokens.iter().any(|token| contains_token_cue(token, &BROWSER_CUES)),
        computer_conflict: computer_signature.is_some()
            || tokens.iter().any(|token| contains_token_cue(token, &COMPUTER_CUES)),
    }
}

/// Conflicts of one MCP command line: signatures and cue words in its tokens, plus a native
/// Browse CLI found through its wrappers. `command` is `None` for an `args` field read alone.
fn classify_command_line(command: Option<&str>, args: &[&str]) -> MemberArgsConflicts {
    let mut conflicts = classify_mcp_tokens(command.into_iter().chain(args.iter().copied()));
    conflicts.browser_conflict |= browse_executable(command, args).is_some();
    conflicts
}

fn classify_custom_mcp_server(
    name: &str,
    command: Option<&str>,
    args: &[String],
    url: Option<&str>,
) -> MemberArgsConflicts {
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut conflicts = classify_command_line(command, &args);
    conflicts.merge(classify_mcp_tokens([Some(name), url].into_iter().flatten()));
    conflicts
}

fn classify_toml_command_value(val: &toml::Value) -> MemberArgsConflicts {
    match val.as_str() {
        Some(command) => classify_command_line(Some(command), &[]),
        None => MemberArgsConflicts::both(),
    }
}

fn classify_toml_args_value(val: &toml::Value) -> MemberArgsConflicts {
    let args: Option<Vec<&str>> = val.as_array().and_then(|arr| arr.iter().map(toml::Value::as_str).collect());
    match args {
        Some(args) => classify_command_line(None, &args),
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

/// As [`inspect_json_flag_member_args`], with the config the member's own `--config` names, which is
/// the one the launch carries. One it cannot carry leaves Devin's own tools on.
fn inspect_devin_member_args(args: &[String], cwd: Option<&Path>) -> MemberArgsConflicts {
    if let Some(named) = crate::devin::own_config(args) {
        let own = OwnRead::of(Some(&cwd.map_or_else(|| named.clone(), |cwd| cwd.join(&named))));
        if !crate::devin::config::can_be_carried(own.as_own()) {
            return MemberArgsConflicts::both();
        }
    }
    inspect_json_flag_member_args(args, &["--mcp-config"], cwd)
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
        // Claude Code's own: only its tools are denied. Among `deniedMcpServers` it would have each
        // terminal say that an enterprise policy blocks it.
        for pattern in claude_deny_patterns("computer-use") {
            push_unique(&mut claude.permissions_deny, pattern);
        }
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
    // 1. Plugin disables, safe even when a plugin is absent. Rule 6 lets a coupled Codex reach
    //    here only with both following ConsensFlow, so the coupled family goes off only then.
    for (kind, canonical_ids) in CODEX_PLUGIN_FAMILIES {
        let disable = match kind {
            CompetingServerKind::Browser => browser_cf,
            CompetingServerKind::ComputerUse => computer_cf,
            CompetingServerKind::Both => browser_cf && computer_cf,
        };
        if !disable {
            continue;
        }
        let bare_ids = canonical_ids.iter().map(|id| codex_plugin_base(id));
        let config_ids = scan
            .codex_plugins
            .iter()
            .filter(|(id, found)| **found == kind && codex_plugin_key_safe(id))
            .map(|(id, _)| id.as_str());
        for plugin in canonical_ids.iter().copied().chain(bare_ids).chain(config_ids) {
            push_unique(&mut codex.config_overrides, format!("plugins.{plugin}.enabled=false"));
        }
    }

    let coupled = scan.is_codex_coupled();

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

    fn source_summary(
        row: &HarnessCapabilityRow,
    ) -> Vec<(&str, NativeSourceKind, NativeConfigSource, NativeSwitchBehavior)> {
        row.native_sources
            .iter()
            .map(|s| (s.name.as_str(), s.kind, s.config_source, s.on_switch_to_consensflow))
            .collect()
    }

    #[test]
    fn claude_native_sources_report_scope_without_project_paths_or_secrets() {
        use NativeConfigSource::*;
        use NativeSourceKind::*;
        use NativeSwitchBehavior::AutoDisabled;
        let home = tempfile::tempdir().unwrap();
        let env = HostEnv::empty(home.path()).with_windows(false);
        let project = Path::new("/private/SECRET/project");
        let plan = |dir: &Path, installed| {
            let scan = scan_harness_config("claude", &env, Some(dir));
            plan_harness_capabilities(
                "claude",
                HostCapabilitiesSettings::default(),
                &scan,
                &mac_machine(installed),
                &EngineReadiness::all_ready(),
                None,
            )
        };
        let empty = plan(project, true);
        assert_eq!(source_summary(&empty.browser_row), [("claude-in-chrome", BuiltInAvailable, BuiltIn, AutoDisabled)]);
        assert_eq!(source_summary(&empty.computer_row), [("computer-use", BuiltInAvailable, BuiltIn, AutoDisabled)]);
        std::fs::create_dir(home.path().join(".claude")).unwrap();
        std::fs::write(
            home.path().join(".claude/settings.json"),
            serde_json::json!({
                "enabledPlugins": {"playwright@market": true},
                "mcpServers": {"settings": {"command": "agent-browser"}}
            })
            .to_string(),
        )
        .unwrap();
        let mut config = serde_json::json!({
            "mcpServers": {"same": {"command": "agent-browser", "env": {"TOKEN": "SECRET"}}},
            "projects": {"/private/SECRET/project": {
                "enabledMcpServers": ["claude-in-chrome", "computer-use"],
                "mcpServers": {
                    "same": {"command": "agent-browser"},
                    "/private/SECRET/browser": {"command": "agent-browser"}
                }
            }}
        });
        let path = home.path().join(".claude.json");
        std::fs::write(&path, config.to_string()).unwrap();
        let scan = scan_harness_config("claude", &env, Some(project));
        assert!(
            scan.claude_in_chrome_enabled
                && scan.claude_in_chrome_project_enabled
                && !scan.claude_in_chrome_default_enabled
        );
        let enabled = plan(project, true);
        assert_eq!(
            source_summary(&enabled.browser_row),
            [
                ("claude-in-chrome", BuiltInEnabledProject, ClaudeProjectConfig, AutoDisabled),
                ("plugin:playwright:playwright", Plugin, ClaudeSettingsJson, AutoDisabled),
                ("same", PersonalMcp, ClaudeJson, AutoDisabled),
                ("[personal-mcp]", PersonalMcp, ClaudeProjectConfig, AutoDisabled),
                ("same", PersonalMcp, ClaudeProjectConfig, AutoDisabled),
                ("settings", PersonalMcp, ClaudeSettingsJson, AutoDisabled),
            ]
        );
        assert_eq!(enabled.browser_row.native_sources[1].classifier.as_deref(), Some("@playwright/mcp"));
        assert_eq!(
            source_summary(&enabled.computer_row),
            [("computer-use", BuiltInEnabledProject, ClaudeProjectConfig, AutoDisabled)]
        );
        assert!(!serde_json::to_string(&enabled.browser_row).unwrap().contains("SECRET"));
        assert_eq!(plan(Path::new("/other"), true).browser_row.native_sources[0].kind, BuiltInAvailable);
        config["claudeInChromeDefaultEnabled"] = true.into();
        std::fs::write(&path, config.to_string()).unwrap();
        assert_eq!(
            source_summary(&plan(project, true).browser_row)[0],
            ("claude-in-chrome", BuiltInEnabledGlobal, ClaudeJson, AutoDisabled)
        );
        assert!(plan(project, false).browser_row.native_sources.is_empty());
        assert_eq!(sanitize_native_source_name(r"C:\SECRET\pw"), "[personal-mcp]");
        assert_eq!(sanitize_native_source_name(&format!("\0a\n{}", "é".repeat(75))), format!("a{}", "é".repeat(63)));
    }

    #[test]
    fn codex_native_sources_follow_launch_switches_and_strip_fallback() {
        use NativeConfigSource::CodexConfigToml;
        use NativeSourceKind::*;
        use NativeSwitchBehavior::*;
        let config = r#"
[plugins]
chrome = true
"browser@my.market" = true
[mcp_servers.node_repl.env]
NODE_REPL_TRUSTED_SERVICES = '{"browser":{"pipe":"/private/SECRET"}}'
[mcp_servers.agent-browser]
command = "agent-browser"
[mcp_servers."my.pw"]
command = "agent-browser"
"#;
        let plan = |config: &str, strip_failed| {
            let scan = scan_codex_config(config);
            let mut probe = SurfaceProbeOutcome::not_probed("test");
            probe.codex_node_repl_strip_failed = strip_failed;
            plan_harness_capabilities(
                "codex",
                HostCapabilitiesSettings::default(),
                &scan,
                &mac_machine(true),
                &EngineReadiness::all_ready(),
                Some(&probe),
            )
        };
        let browser = plan(config, false).browser_row;
        assert_eq!(
            source_summary(&browser),
            [
                ("browser@my.market", Plugin, CodexConfigToml, ManualDisableRequired),
                ("chrome", Plugin, CodexConfigToml, AutoDisabled),
                ("node_repl", BuiltInEnabledGlobal, CodexConfigToml, AutoServiceStripped),
                ("agent-browser", PersonalMcp, CodexConfigToml, AutoDisabled),
                ("my.pw", PersonalMcp, CodexConfigToml, ManualDisableRequired),
            ]
        );
        assert!(browser.native_sources[2].classifier.is_none());
        assert!(browser.native_sources[3].classifier.is_none());
        assert!(!serde_json::to_string(&browser).unwrap().contains("SECRET"));
        assert_eq!(plan(config, true).browser_row.native_sources[2].on_switch_to_consensflow, AutoDisabled);
        // Stripping services alone cannot disable a separate conflicting command.
        let personal = plan(&format!("[mcp_servers.node_repl]\ncommand = \"agent-browser\"\n{config}"), false);
        assert!(source_summary(&personal.browser_row).contains(&(
            "node_repl",
            PersonalMcp,
            CodexConfigToml,
            AutoDisabled
        )));
        let coupled = plan(&format!("{config}\n[mcp_servers.cua_repl]\n[mcp_servers.computer-use]"), false);
        assert_eq!(
            source_summary(&coupled.computer_row),
            [
                ("computer-use", BuiltInEnabledGlobal, CodexConfigToml, AutoDisabledWhenBothConsensFlow),
                ("cua_repl", BuiltInEnabledGlobal, CodexConfigToml, AutoDisabledWhenBothConsensFlow),
            ]
        );
        for source in &coupled.browser_row.native_sources {
            let expected =
                if source.name.contains('.') { ManualDisableRequired } else { AutoDisabledWhenBothConsensFlow };
            assert_eq!(source.on_switch_to_consensflow, expected);
        }
    }

    /// Every file Devin takes MCP servers from, each tool's in its own shape, by
    /// docs.devin.ai/cli/reference/configuration/read-config-from.
    #[test]
    fn devin_servers_are_found_in_its_own_files_and_in_those_it_imports_from() {
        let std_shape = r#"{"mcpServers": {"pw": {"command": "npx", "args": ["-y", "@playwright/mcp"]}}}"#;
        let opencode =
            r#"{"mcp": {"pw": {"type": "local", "command": ["npx", "-y", "@playwright/mcp"], "enabled": true}}}"#;
        let zed = "{\n  // mine\n  \"context_servers\": {\"pw\": {\"command\": \"npx\", \"args\": [\"@playwright/mcp\"]}},\n}";
        let zed_path = r#"{"context_servers": {"pw": {"command": {"path": "npx", "args": ["@playwright/mcp"]}}}}"#;
        let in_home = [
            (".config/devin/mcp_config.json", std_shape, None),
            (".config/devin/config.json", std_shape, None),
            (".codeium/windsurf/mcp_config.json", std_shape, Some("windsurf")),
            (".claude.json", std_shape, Some("claude")),
            (".claude/settings.json", std_shape, Some("claude")),
            (".claude/settings.local.json", std_shape, Some("claude")),
            (".claude/mcp_servers.json", std_shape, Some("claude")),
            (".config/opencode/opencode.json", opencode, Some("opencode")),
            (".config/zed/settings.json", zed, Some("zed")),
            (".config/zed/settings.json", zed_path, Some("zed")),
        ];
        let in_project = [
            (".devin/mcp_config.json", std_shape, None),
            (".devin/mcp_config.local.json", std_shape, None),
            (".devin/config.json", std_shape, None),
            (".cursor/mcp.json", std_shape, Some("cursor")),
            (".mcp.json", std_shape, Some("claude")),
            (".claude/settings.json", std_shape, Some("claude")),
            ("opencode.json", opencode, Some("opencode")),
            (".zed/settings.json", zed, Some("zed")),
        ];
        let cases = in_home.map(|case| (false, case)).into_iter().chain(in_project.map(|case| (true, case)));
        for (of_project, (file, text, import)) in cases {
            let tmp = tempfile::tempdir().unwrap();
            let (home, project) = (tmp.path().join("home"), tmp.path().join("demo"));
            let env = HostEnv::empty(&home).with_windows(false);
            let write = |path: PathBuf, text: &str| {
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, text).unwrap();
            };
            write(if of_project { &project } else { &home }.join(file), text);
            let scan = scan_harness_config("devin", &env, Some(&project));
            assert_eq!(scan.native_browser_paths, ["pw"], "{file}");
            assert!(scan.unreadable_configs.is_empty(), "{file}: {:?}", scan.unreadable_configs);
            // The settings' row is of the machine: no project's servers are in it.
            let of_the_machine = scan_harness_config("devin", &env, None);
            assert_eq!(of_the_machine.native_browser_paths.is_empty(), of_project, "{file}");

            // The person may have Devin import nothing from that tool.
            if let Some(tool) = import {
                write(
                    home.join(".config/devin/config.json"),
                    &format!("{{\"read_config_from\": {{\"{tool}\": false}}, // off\n}}"),
                );
                let off = scan_harness_config("devin", &env, Some(&project));
                assert!(off.native_browser_paths.is_empty(), "{file}");
                assert_ne!(off.config_fingerprint, scan.config_fingerprint, "{file}");
            }
        }
    }

    #[test]
    fn devins_own_servers_are_one_by_name_and_what_may_hold_a_browser_fails_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, project) = (tmp.path().join("home"), tmp.path().join("demo"));
        let env = HostEnv::empty(&home).with_windows(false);
        let write = |path: PathBuf, text: &str| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        };
        let found = || scan_harness_config("devin", &env, Some(&project));
        // Claude Code's, for this project alone.
        let of_project = serde_json::json!({"projects": {
            project.to_string_lossy(): {"mcpServers": {"pw": {"command": "npx", "args": ["@playwright/mcp"]}}},
            "/another": {"mcpServers": {"other": {"command": "agent-browser"}}},
        }});
        write(home.join(".claude.json"), &of_project.to_string());
        assert_eq!(found().native_browser_paths, ["pw"]);
        let row = plan_harness_capabilities(
            "devin",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            &found(),
            &mac_machine(true),
            &EngineReadiness::all_ready(),
            None,
        )
        .browser_row;
        assert_eq!(row.reason, "personalServerNotDisableable");
        assert!(row.remediation.unwrap().contains("the tool Devin imports it from"));
        // Switched off in Claude Code alone, Devin starts it all the same.
        let mut off_in_claude = of_project.clone();
        off_in_claude["projects"][project.to_str().unwrap()]["disabledMcpServers"] = serde_json::json!(["pw"]);
        write(home.join(".claude.json"), &off_in_claude.to_string());
        assert_eq!(found().native_browser_paths, ["pw"]);
        // Switched off for the project in Devin's own: its own of that name, not an imported one.
        let server = |off: &str| format!(r#"{{"mcpServers": {{"pw": {{"command": "agent-browser"{off}}}}}}}"#);
        write(home.join(".config/devin/mcp_config.json"), &server(""));
        write(project.join(".devin/mcp_config.local.json"), &server(r#", "disabled": true"#));
        assert_eq!(found().native_browser_paths, ["pw"]);
        std::fs::remove_file(home.join(".claude.json")).unwrap();
        assert!(found().native_browser_paths.is_empty());
        let off = r#"{"mcp": {"pw": {"command": ["agent-browser"], "enabled": false}}}"#;
        write(project.join("opencode.json"), off);
        assert!(found().native_browser_paths.is_empty());
        // Comments alone hold nothing; what cannot be read may hold a browser.
        write(home.join(".config/zed/settings.json"), "// nothing set\n");
        assert!(found().unreadable_configs.is_empty());
        write(home.join(".config/zed/settings.json"), "{ not json");
        assert_eq!(found().unreadable_configs.len(), 1);
    }

    /// Claude Code's files are looked for in the folder it is set to use, and in the home's too, which
    /// are those Devin's docs name.
    #[test]
    fn devin_servers_are_found_wherever_claude_code_keeps_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let (home, custom) = (tmp.path().join("home"), tmp.path().join("claude"));
        let project = tmp.path().join("demo");
        let lookup = |name: &str| (name == "CLAUDE_CONFIG_DIR").then(|| custom.clone());
        let env = HostEnv::new(&home, &lookup).with_windows(false);
        let server = |name: &str| serde_json::json!({name: {"command": "agent-browser"}});
        let write = |path: PathBuf, holds: Value| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, holds.to_string()).unwrap();
        };
        let of_project = serde_json::json!({project.to_str().unwrap(): {"mcpServers": server("a")}});
        write(custom.join(".claude.json"), serde_json::json!({"mcpServers": server("b"), "projects": of_project}));
        write(custom.join("settings.json"), serde_json::json!({"mcpServers": server("c")}));
        write(home.join(".claude.json"), serde_json::json!({"mcpServers": server("d")}));
        write(home.join(".claude/settings.json"), serde_json::json!({"mcpServers": server("e")}));
        let mut found = scan_harness_config("devin", &env, Some(&project)).native_browser_paths;
        found.sort();
        assert_eq!(found, ["a", "b", "c", "d", "e"]);
    }

    /// Devin's own browser and computer tools are switched off in the launch's copy of the person's
    /// config alone: where that cannot be made, the board's are not for that launch, whatever else is
    /// well.
    #[test]
    fn devin_keeps_its_own_browser_and_computer_where_its_config_cannot_be_carried() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let env = HostEnv::empty(&home).with_windows(false);
        let config = home.join(".config/devin/config.json");
        std::fs::create_dir_all(config.parent().unwrap()).unwrap();
        let plan = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
            plan_member_launch_capabilities(
                "devin",
                settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
                &scan_harness_config("devin", &env, None),
                &args,
                Some(tmp.path()),
                &mac_machine(true),
                &EngineReadiness::all_ready(),
                None,
            )
        };
        let over_what_is_read = format!("{{}}{}", " ".repeat(1 << 20));
        let not_carried = [
            over_what_is_read.as_str(),
            r#"{"mcpServers": {"docs": {"command": "docs-mcp"}}}"#,
            r#"{"mcp_servers": {"docs": {"command": "docs-mcp"}}}"#,
            r#"{"disabled_tools": "webfetch"}"#,
            r#"{"hooks": {"UserPromptSubmit": {}}}"#,
        ];
        let carried = "{\n  // mine\n  \"theme_mode\": \"dark\",\n}";

        let all: Vec<_> = not_carried.map(|holds| (holds, false)).into_iter().chain([(carried, true)]).collect();
        let stands_in = |plan: &HarnessCapabilityPlan| {
            [plan.launch.browser_effective, plan.launch.computer_effective]
                .map(|effective| effective == HarnessEffectiveIntegration::ConsensFlow)
        };

        for &(holds, switched_off) in &all {
            std::fs::write(&config, holds).unwrap();
            let plan = plan(&[]);
            assert_eq!(stands_in(&plan), [switched_off; 2], "{}", &holds[..holds.len().min(60)]);
            for (row, tools) in [(plan.browser_row, "browser tools"), (plan.computer_row, "computer tool")] {
                let sources: Vec<_> = row.native_sources.iter().map(|its| its.on_switch_to_consensflow).collect();
                if switched_off {
                    assert_eq!(sources, [NativeSwitchBehavior::AutoDisabled]);
                } else {
                    assert_eq!(row.reason, "configUnreadable");
                    assert_eq!(sources[0], NativeSwitchBehavior::ManualDisableRequired);
                    let remedy = row.remediation.unwrap();
                    assert!(remedy.contains(tools) && remedy.contains("Start Devin once by itself"), "{remedy}");
                }
            }
        }

        // The one a member's own `--config` names is the one carried, the last of them.
        let theirs = tmp.path().join("theirs.json");
        for &(holds, switched_off) in all.iter().chain(&[("{ not json", false)]) {
            std::fs::write(&theirs, holds).unwrap();
            for args in [&["--config", "theirs.json"][..], &["--config=gone.json", "--config=theirs.json"][..]] {
                let plan = plan(args);
                assert_eq!(stands_in(&plan), [switched_off; 2], "{args:?}");
                assert_eq!(plan.browser_row.reason == "memberCustomArgsConflict", !switched_off, "{args:?}");
            }
            assert_eq!(stands_in(&plan(&["--", "--config", "theirs.json"])), [true; 2]);
        }
    }

    #[test]
    fn native_sources_distinguish_muse_settings_and_env_and_personal_server_policies() {
        use NativeConfigSource::*;
        use NativeSourceKind::*;
        use NativeSwitchBehavior::*;
        let home = tempfile::tempdir().unwrap();
        let lookup = |name: &str| (name == "MUSE_EXPERIMENTAL_CUA").then(|| PathBuf::from("1"));
        let env = HostEnv::new(home.path(), &lookup).with_windows(false);
        for (harness, path, config) in [
            ("muse", ".muse/settings.json", MuseSettingsJson),
            ("agy", ".gemini/antigravity/mcp_config.json", AgyMcpConfigJson),
            ("pi", ".pi/agent/mcp.json", PiMcpJson),
            ("devin", ".devin/config.json", DevinConfigJson),
        ] {
            let path = home.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(
                path,
                serde_json::json!({
                    "computerUseStartOn": true,
                    "mcpServers": {"pw": {"command": "agent-browser"}, "desk": {"command": "agent-desktop"}}
                })
                .to_string(),
            )
            .unwrap();
            let scan = scan_harness_config(harness, &env, None);
            let plan = plan_harness_capabilities(
                harness,
                settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
                &scan,
                &mac_machine(true),
                &EngineReadiness::all_ready(),
                None,
            );
            for (row, server, muse_name) in
                [(&plan.browser_row, "pw", "muse:browser"), (&plan.computer_row, "desk", "muse:cua")]
            {
                let mut expected = match harness {
                    "muse" => vec![
                        (muse_name, BuiltInEnabledEnv, MuseEnv, AutoDisabledWhenBothConsensFlow),
                        (muse_name, BuiltInEnabledGlobal, MuseSettingsJson, AutoDisabledWhenBothConsensFlow),
                    ],
                    "agy" if row.capability == CapabilityKind::BrowserUse => {
                        vec![("subagent:browser", BuiltInEnabledGlobal, BuiltIn, AutoDisabled)]
                    }
                    "devin" if row.capability == CapabilityKind::BrowserUse => {
                        vec![("browser_preview", BuiltInAvailable, BuiltIn, AutoDisabled)]
                    }
                    "devin" => vec![("computer", BuiltInAvailable, BuiltIn, AutoDisabled)],
                    _ => vec![],
                };
                let behavior = if harness == "pi" && row.capability == CapabilityKind::BrowserUse {
                    ToolsExcludedServerStarts
                } else {
                    ManualDisableRequired
                };
                expected.push((server, PersonalMcp, config, behavior));
                assert_eq!(source_summary(row), expected, "{harness}");
            }
        }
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

        // 3. Native / CF: suppresses the built-in computer-use, by its tools alone, + personal-desk
        // only; leaves chrome/browser untouched.
        let nc = plan_harness_capabilities(
            "claude",
            settings(CapabilityMode::Native, CapabilityMode::ConsensFlow),
            &scan,
            &machine,
            &ready,
            None,
        );
        assert!(!nc.launch.claude.no_chrome);
        assert_eq!(nc.launch.claude.denied_mcp_servers, ["personal-desk"]);
        assert_eq!(
            nc.launch.claude.permissions_deny,
            ["mcp__computer-use", "mcp__computer-use__*", "mcp__personal-desk", "mcp__personal-desk__*"]
        );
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
        assert!(!cc.launch.claude.denied_mcp_servers.contains(&"computer-use".to_owned()));
        assert!(cc.launch.claude.permissions_deny.contains(&"mcp__claude-in-chrome".to_owned()));
        assert!(cc.launch.claude.permissions_deny.contains(&"mcp__plugin_playwright_playwright__*".to_owned()));
        assert!(cc.launch.claude.permissions_deny.contains(&"mcp__computer-use".to_owned()));

        // A server of the person's own by that name is denied as any other of theirs.
        std::fs::write(
            home.join(".claude.json"),
            r#"{"mcpServers":{"computer-use":{"command":"agent-desktop","args":["mcp"]}}}"#,
        )
        .unwrap();
        let theirs = plan_harness_capabilities(
            "claude",
            settings(CapabilityMode::Native, CapabilityMode::ConsensFlow),
            &scan_harness_config("claude", &env, Some(&proj)),
            &machine,
            &ready,
            None,
        );
        assert_eq!(theirs.launch.claude.denied_mcp_servers, ["computer-use"]);
        assert_eq!(theirs.launch.claude.permissions_deny, ["mcp__computer-use", "mcp__computer-use__*"]);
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
        assert_eq!(
            scan.codex_plugins,
            BTreeMap::from([("unified-computer-use@openai-bundled".to_owned(), CompetingServerKind::Both)])
        );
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

    /// Coupled Codex host: `unified-computer-use@openai-bundled` plus `node_repl` serving browser + sky.
    const CODEX_COUPLED_CONFIG: &str = r#"
[plugins."unified-computer-use@openai-bundled"]
enabled = true

[mcp_servers.node_repl]
command = "/Applications/ChatGPT.app/Contents/Resources/cua_node/bin/node_repl"
[mcp_servers.node_repl.env]
NODE_REPL_TRUSTED_SERVICES = '{"browser":{"pipe":"/tmp/p"},"sky":{"pipe":"/tmp/s"}}'
"#;

    const CODEX_PERSONAL_BROWSER: &str =
        "\n[mcp_servers.\"my.pw\"]\ncommand = \"npx\"\nargs = [\"-y\", \"@playwright/mcp\"]\n";
    const CODEX_PERSONAL_DESKTOP: &str = "\n[mcp_servers.\"my.desk\"]\ncommand = \"agent-desktop\"\n";

    const CODEX_NOT_READY_NOTE: &str = "Codex bundles Browser Use and Computer Use together and stays Native until both ConsensFlow replacements are ready and selected.";
    const CODEX_SWITCH_BOTH_NOTE: &str =
        "Set both Browser Use and Computer Use to ConsensFlow, or both to Native, for Codex to follow.";

    fn scan_codex_config(config: &str) -> HarnessConfigScan {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join(".codex")).unwrap();
        std::fs::write(tmp.path().join(".codex/config.toml"), config).unwrap();
        scan_harness_config("codex", &HostEnv::empty(tmp.path()).with_windows(false), None)
    }

    fn engines(browser: CapabilityEngineState, computer: CapabilityEngineState) -> EngineReadiness {
        EngineReadiness { browser, computer, browser_self_test_passed: false, computer_self_test_passed: false }
    }

    fn engine_missing() -> CapabilityEngineState {
        CapabilityEngineState::EngineMissing { detail: "agent-desktop is not installed on this host.".to_owned() }
    }

    fn permission_missing() -> CapabilityEngineState {
        CapabilityEngineState::PermissionMissing {
            detail: "Accessibility permission is missing.".to_owned(),
            remediation: Some("Allow ConsensFlow in Accessibility settings.".to_owned()),
        }
    }

    fn browser_missing() -> CapabilityEngineState {
        CapabilityEngineState::BrowserMissing {
            detail: "Chromium is not installed.".to_owned(),
            install_hint: Some("Install the CF4 browser.".to_owned()),
        }
    }

    fn drift_probe(capability: CapabilityKind) -> SurfaceProbeOutcome {
        let drift = |kind| {
            if kind == capability {
                Some(Err("Codex kept its own server on.".to_owned()))
            } else {
                Some(Ok(()))
            }
        };
        SurfaceProbeOutcome {
            verified: true,
            browser_surface_clean: drift(CapabilityKind::BrowserUse),
            computer_surface_clean: drift(CapabilityKind::ComputerUse),
            codex_node_repl_strip_failed: false,
            not_probed_note: None,
        }
    }

    fn rows_by_capability(
        plan: &HarnessCapabilityPlan,
        capability: CapabilityKind,
    ) -> (&HarnessCapabilityRow, &HarnessCapabilityRow) {
        match capability {
            CapabilityKind::BrowserUse => (&plan.browser_row, &plan.computer_row),
            CapabilityKind::ComputerUse => (&plan.computer_row, &plan.browser_row),
        }
    }

    /// A coupled Codex plan that does not follow ConsensFlow keeps both rows and the launch on
    /// Codex's own integration, with zero `-c` overrides touching the bundle or `node_repl`.
    fn assert_codex_stays_native(plan: &HarnessCapabilityPlan, label: &str) {
        assert_eq!(plan.browser_row.effective_integration, HarnessEffectiveIntegration::Native, "{label}");
        assert_eq!(plan.computer_row.effective_integration, HarnessEffectiveIntegration::Native, "{label}");
        assert_eq!(plan.launch.browser_effective, HarnessEffectiveIntegration::Native, "{label}");
        assert_eq!(plan.launch.computer_effective, HarnessEffectiveIntegration::Native, "{label}");
        assert_eq!(plan.launch.codex, CodexLaunchCapabilities::default(), "{label}");
    }

    #[test]
    fn coupled_codex_with_both_selected_stays_native_until_both_replacements_are_ready() {
        use CapabilityKind::{BrowserUse, ComputerUse};
        use HarnessCapabilityState::{Unavailable, Unsupported};

        let coupled = scan_codex_config(CODEX_COUPLED_CONFIG);
        assert!(coupled.is_codex_coupled());
        let personal_browser = scan_codex_config(&format!("{CODEX_COUPLED_CONFIG}{CODEX_PERSONAL_BROWSER}"));
        assert_eq!(non_disableable_servers("codex", BrowserUse, &personal_browser), ["my.pw"]);
        let personal_desktop = scan_codex_config(&format!("{CODEX_COUPLED_CONFIG}{CODEX_PERSONAL_DESKTOP}"));
        assert_eq!(non_disableable_servers("codex", ComputerUse, &personal_desktop), ["my.desk"]);

        let both_selected = |scan: &HarnessConfigScan,
                             machine: &MachineFacts,
                             engine: &EngineReadiness,
                             probe: Option<&SurfaceProbeOutcome>| {
            let choice = settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow);
            plan_harness_capabilities("codex", choice, scan, machine, engine, probe)
        };
        let mac = mac_machine(true);
        let ready = EngineReadiness::all_ready();

        // Baseline: both ready and selected -> Codex follows ConsensFlow and switches its bundle off.
        let follows = both_selected(&coupled, &mac, &ready, None);
        assert_eq!(follows.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(follows.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert!(follows
            .launch
            .codex
            .config_overrides
            .contains(&"plugins.unified-computer-use@openai-bundled.enabled=false".to_owned()));

        let no_desktop = engines(CapabilityEngineState::Ready, engine_missing());
        let no_permission = engines(CapabilityEngineState::Ready, permission_missing());
        let no_browser = engines(browser_missing(), CapabilityEngineState::Ready);
        let unsupported = engines(
            CapabilityEngineState::Ready,
            CapabilityEngineState::UnsupportedMachine {
                reason: "osNotSupported",
                detail: "Computer Use is not supported on this machine.".to_owned(),
            },
        );
        let (browser_drift, computer_drift) = (drift_probe(BrowserUse), drift_probe(ComputerUse));
        // (plan, failing capability, its own reason, its own state)
        let cases = [
            (both_selected(&coupled, &mac, &no_desktop, None), ComputerUse, "engineMissing", Unavailable),
            (both_selected(&coupled, &mac, &no_permission, None), ComputerUse, "permissionMissing", Unavailable),
            (both_selected(&coupled, &win_session0_machine(), &ready, None), ComputerUse, "session0", Unsupported),
            (both_selected(&coupled, &linux_headless_machine(), &ready, None), ComputerUse, "noDisplay", Unsupported),
            (both_selected(&coupled, &mac, &unsupported, None), ComputerUse, "osNotSupported", Unsupported),
            (
                both_selected(&personal_desktop, &mac, &ready, None),
                ComputerUse,
                "personalServerNotDisableable",
                Unavailable,
            ),
            (
                both_selected(&coupled, &mac, &ready, Some(&computer_drift)),
                ComputerUse,
                "nativeDisableFailed",
                Unavailable,
            ),
            (both_selected(&coupled, &mac, &no_browser, None), BrowserUse, "browserMissing", Unavailable),
            (
                both_selected(&personal_browser, &mac, &ready, None),
                BrowserUse,
                "personalServerNotDisableable",
                Unavailable,
            ),
            (
                both_selected(&coupled, &mac, &ready, Some(&browser_drift)),
                BrowserUse,
                "nativeDisableFailed",
                Unavailable,
            ),
        ];

        for (plan, failing_capability, failing_reason, failing_state) in cases {
            let label = format!("{failing_capability:?} {failing_reason}");
            assert_codex_stays_native(&plan, &label);
            let (failing, held) = rows_by_capability(&plan, failing_capability);
            assert_eq!(failing.reason, failing_reason, "{label}: the failing row keeps its own reason");
            assert_eq!(failing.state, failing_state, "{label}");
            assert!(failing.remediation.is_some(), "{label}: the failing row keeps its own fix");
            assert_eq!(held.state, Unavailable, "{label}");
            if failing_reason == "nativeDisableFailed" {
                assert_eq!(held.reason, "nativeDisableFailed", "{label}");
                assert_eq!(held.remediation, failing.remediation, "{label}");
            } else {
                assert_eq!(held.reason, "nativeCoupledReplacementNotReady", "{label}");
                assert_eq!(held.remediation.as_deref(), Some(CODEX_NOT_READY_NOTE), "{label}");
            }
        }
    }

    #[test]
    fn coupled_codex_mixed_choice_offers_switch_both_only_when_both_replacements_are_ready() {
        use CapabilityKind::{BrowserUse, ComputerUse};
        use HarnessCapabilityState::{Unavailable, Unsupported};

        let coupled = scan_codex_config(CODEX_COUPLED_CONFIG);
        let personal_browser = scan_codex_config(&format!("{CODEX_COUPLED_CONFIG}{CODEX_PERSONAL_BROWSER}"));
        let personal_desktop = scan_codex_config(&format!("{CODEX_COUPLED_CONFIG}{CODEX_PERSONAL_DESKTOP}"));
        let one_selected =
            |chosen: CapabilityKind, scan: &HarnessConfigScan, machine: &MachineFacts, engine: &EngineReadiness| {
                let choice = match chosen {
                    BrowserUse => settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
                    ComputerUse => settings(CapabilityMode::Native, CapabilityMode::ConsensFlow),
                };
                plan_harness_capabilities("codex", choice, scan, machine, engine, None)
            };
        let (mac, headless, session0) = (mac_machine(true), linux_headless_machine(), win_session0_machine());
        let ready = EngineReadiness::all_ready();
        let no_desktop = engines(CapabilityEngineState::Ready, engine_missing());
        let no_permission = engines(CapabilityEngineState::Ready, permission_missing());
        let no_browser = engines(browser_missing(), CapabilityEngineState::Ready);
        let not_ready = "nativeCoupledReplacementNotReady";

        // (ConsensFlow-chosen capability, scan, machine, engines, that row's reason and state)
        let cases = [
            // Both replacements ready -> `nativeCoupled` (the UI offers `Switch both`).
            (BrowserUse, &coupled, &mac, &ready, "nativeCoupled", Unavailable),
            (ComputerUse, &coupled, &mac, &ready, "nativeCoupled", Unavailable),
            // The unselected replacement is not ready -> scope note, never a dead-end `Switch both`.
            (BrowserUse, &coupled, &mac, &no_desktop, not_ready, Unavailable),
            (BrowserUse, &coupled, &mac, &no_permission, not_ready, Unavailable),
            (BrowserUse, &coupled, &session0, &ready, not_ready, Unavailable),
            (BrowserUse, &coupled, &headless, &ready, not_ready, Unavailable),
            (BrowserUse, &personal_desktop, &mac, &ready, not_ready, Unavailable),
            (ComputerUse, &coupled, &mac, &no_browser, not_ready, Unavailable),
            (ComputerUse, &personal_browser, &mac, &ready, not_ready, Unavailable),
            // The chosen replacement fails on its own -> its own reason and fix, not a coupling note.
            (BrowserUse, &coupled, &mac, &no_browser, "browserMissing", Unavailable),
            (ComputerUse, &coupled, &mac, &no_desktop, "engineMissing", Unavailable),
            (ComputerUse, &coupled, &headless, &ready, "noDisplay", Unsupported),
        ];

        for (index, (chosen_capability, scan, machine, engine, chosen_reason, chosen_state)) in
            cases.into_iter().enumerate()
        {
            let label = format!("case {index}: {chosen_capability:?} chosen, {chosen_reason}");
            let plan = one_selected(chosen_capability, scan, machine, engine);
            assert_codex_stays_native(&plan, &label);
            let (chosen, native) = rows_by_capability(&plan, chosen_capability);
            assert_eq!(chosen.chosen, CapabilityMode::ConsensFlow, "{label}");
            assert_eq!(chosen.reason, chosen_reason, "{label}");
            assert_eq!(chosen.state, chosen_state, "{label}");
            match chosen_reason {
                "nativeCoupled" => assert_eq!(chosen.remediation.as_deref(), Some(CODEX_SWITCH_BOTH_NOTE), "{label}"),
                "nativeCoupledReplacementNotReady" => {
                    assert_eq!(chosen.remediation.as_deref(), Some(CODEX_NOT_READY_NOTE), "{label}")
                }
                _ => assert!(chosen.remediation.is_some(), "{label}: the chosen row keeps its own fix"),
            }
            // The Native-chosen row reports Codex's own integration exactly as chosen.
            assert_eq!(native.chosen, CapabilityMode::Native, "{label}");
            assert!(!native.reason.starts_with("nativeCoupled"), "{label}");
        }
    }

    #[test]
    fn coupled_codex_held_row_without_its_own_integration_reports_none() {
        // A coupled Codex with no Computer Use of its own: the held Computer row falls back like
        // any other row instead of claiming a Native integration.
        let mut scan = scan_codex_config(CODEX_COUPLED_CONFIG);
        scan.native_computer_paths.clear();
        assert!(scan.is_codex_coupled());

        let plan = plan_harness_capabilities(
            "codex",
            settings(CapabilityMode::Native, CapabilityMode::ConsensFlow),
            &scan,
            &mac_machine(true),
            &EngineReadiness::all_ready(),
            None,
        );
        assert_eq!(plan.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(plan.computer_row.effective_integration, HarnessEffectiveIntegration::None);
        assert_eq!(plan.computer_row.reason, "nativeCoupled");
        assert_eq!(plan.launch.codex, CodexLaunchCapabilities::default());
    }

    /// What each Codex plugin family switches off: canonical IDs first, then bare legacy names.
    const CODEX_BROWSER_OFF: [&str; 9] = [
        "browser@openai-bundled",
        "browser@openai-curated-remote",
        "chrome@openai-bundled",
        "chrome-dev@openai-bundled",
        "chrome-internal@openai-bundled",
        "browser",
        "chrome",
        "chrome-dev",
        "chrome-internal",
    ];
    const CODEX_COMPUTER_OFF: [&str; 2] = ["computer-use@openai-bundled", "computer-use"];
    const CODEX_COUPLED_OFF: [&str; 2] = ["unified-computer-use@openai-bundled", "unified-computer-use"];

    /// Unrelated plugins, web search and a generic `node_repl` that no choice may touch.
    const CODEX_UNRELATED_CONFIG: &str = r#"
web_search = "live"

[plugins."plan@openai-bundled"]
enabled = true
[plugins."visualize@openai-bundled"]
enabled = true
[plugins."codex-app-tools@openai-bundled"]
enabled = true

[mcp_servers.node_repl]
command = "/usr/local/bin/node_repl"
"#;

    fn plugin_disables<'a>(ids: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        ids.into_iter().map(|id| format!("plugins.{id}.enabled=false")).collect()
    }

    fn codex_plan(
        scan: &HarnessConfigScan,
        browser: CapabilityMode,
        computer: CapabilityMode,
    ) -> HarnessCapabilityPlan {
        let plan = plan_harness_capabilities(
            "codex",
            settings(browser, computer),
            scan,
            &mac_machine(true),
            &EngineReadiness::all_ready(),
            None,
        );
        for untouched in ["web_search", "node_repl", "plan@", "visualize@", "codex-app-tools@"] {
            assert!(
                !plan.launch.codex.config_overrides.iter().any(|o| o.contains(untouched)),
                "{browser:?}/{computer:?} touched {untouched}: {:?}",
                plan.launch.codex.config_overrides
            );
        }
        plan
    }

    #[test]
    fn codex_plugins_are_classified_by_base_name() {
        use CompetingServerKind::{Both, Browser, ComputerUse};
        for (id, expected) in [
            ("browser@openai-bundled", Some(Browser)),
            ("browser@openai-curated-remote", Some(Browser)),
            ("chrome@openai-bundled", Some(Browser)),
            ("chrome-dev@openai-bundled", Some(Browser)),
            ("chrome-internal@openai-bundled", Some(Browser)),
            ("computer-use@openai-bundled", Some(ComputerUse)),
            ("unified-computer-use@openai-bundled", Some(Both)),
            ("browser", Some(Browser)),
            ("chrome", Some(Browser)),
            ("chrome-dev", Some(Browser)),
            ("chrome-internal", Some(Browser)),
            ("computer-use", Some(ComputerUse)),
            ("unified-computer-use", Some(Both)),
            ("Chrome@My-Market", Some(Browser)),
            ("computer-use@foo", Some(ComputerUse)),
            ("unified-computer-use@foo", Some(Both)),
            ("plan@openai-bundled", None),
            ("visualize@openai-bundled", None),
            ("codex-app-tools@openai-bundled", None),
            ("browser-tools@foo", None),
            ("my-chrome@foo", None),
            ("unified", None),
        ] {
            assert_eq!(classify_codex_plugin(id), expected, "{id}");
        }
    }

    #[test]
    fn codex_browser_plugins_without_unified_follow_each_choice_on_their_own() {
        use CapabilityMode::{ConsensFlow, Native};
        use HarnessEffectiveIntegration as Effective;

        // `T-1810`: qualified browser plugins without `unified-computer-use`, plus custom marketplaces.
        let scan = scan_codex_config(&format!(
            "{CODEX_UNRELATED_CONFIG}
[plugins.\"browser@openai-bundled\"]
enabled = true
[plugins.\"chrome@openai-bundled\"]
enabled = true
[plugins.\"chrome-dev@my-market\"]
enabled = true
[plugins.\"computer-use@my-market\"]
enabled = true
[plugins.\"chrome-internal@openai-bundled\"]
enabled = false
"
        ));
        assert!(!scan.is_codex_coupled());
        assert_eq!(
            scan.codex_plugins,
            BTreeMap::from([
                ("browser@openai-bundled".to_owned(), CompetingServerKind::Browser),
                ("chrome-dev@my-market".to_owned(), CompetingServerKind::Browser),
                ("chrome@openai-bundled".to_owned(), CompetingServerKind::Browser),
                ("computer-use@my-market".to_owned(), CompetingServerKind::ComputerUse),
            ])
        );
        assert_eq!(
            scan.native_browser_paths,
            ["plugin:browser@openai-bundled", "plugin:chrome-dev@my-market", "plugin:chrome@openai-bundled"]
        );
        assert_eq!(scan.native_computer_paths, ["plugin:computer-use@my-market"]);

        // CF/N: the browser family goes off; Computer Use and `computer-use@*` stay on.
        let browser_only = codex_plan(&scan, ConsensFlow, Native);
        assert_eq!(browser_only.launch.browser_effective, Effective::ConsensFlow);
        assert_eq!(browser_only.launch.computer_effective, Effective::Native);
        assert_eq!(
            browser_only.launch.codex.config_overrides,
            plugin_disables(CODEX_BROWSER_OFF.into_iter().chain(["chrome-dev@my-market"]))
        );

        // N/CF: the computer family goes off; Browser Use and the browser plugins stay on.
        let computer_only = codex_plan(&scan, Native, ConsensFlow);
        assert_eq!(computer_only.launch.browser_effective, Effective::Native);
        assert_eq!(computer_only.launch.computer_effective, Effective::ConsensFlow);
        assert_eq!(
            computer_only.launch.codex.config_overrides,
            plugin_disables(CODEX_COMPUTER_OFF.into_iter().chain(["computer-use@my-market"]))
        );

        // CF/CF: every family goes off, including the coupled one Codex might enable elsewhere.
        let both = codex_plan(&scan, ConsensFlow, ConsensFlow);
        assert_eq!(
            both.launch.codex.config_overrides,
            plugin_disables(
                CODEX_BROWSER_OFF
                    .into_iter()
                    .chain(["chrome-dev@my-market"])
                    .chain(CODEX_COMPUTER_OFF)
                    .chain(["computer-use@my-market"])
                    .chain(CODEX_COUPLED_OFF)
            )
        );
    }

    #[test]
    fn codex_unified_plugin_holds_mixed_choices_and_both_disable_every_plugin_id() {
        use CapabilityMode::{ConsensFlow, Native};

        let scan = scan_codex_config(&format!(
            "{CODEX_UNRELATED_CONFIG}
[plugins.\"browser@openai-bundled\"]
enabled = true
[plugins.\"browser@openai-curated-remote\"]
enabled = true
[plugins.\"chrome@openai-bundled\"]
enabled = true
[plugins.\"chrome-dev@openai-bundled\"]
enabled = true
[plugins.\"chrome-internal@openai-bundled\"]
enabled = true
[plugins.\"computer-use@openai-bundled\"]
enabled = true
[plugins.\"unified-computer-use@openai-bundled\"]
enabled = true
[plugins.\"browser@my-market\"]
enabled = true
[plugins.\"unified-computer-use@my-market\"]
enabled = true
"
        ));
        assert!(scan.is_codex_coupled());
        let browser = CompetingServerKind::Browser;
        assert_eq!(
            scan.codex_plugins,
            BTreeMap::from([
                ("browser@my-market".to_owned(), browser),
                ("browser@openai-bundled".to_owned(), browser),
                ("browser@openai-curated-remote".to_owned(), browser),
                ("chrome-dev@openai-bundled".to_owned(), browser),
                ("chrome-internal@openai-bundled".to_owned(), browser),
                ("chrome@openai-bundled".to_owned(), browser),
                ("computer-use@openai-bundled".to_owned(), CompetingServerKind::ComputerUse),
                ("unified-computer-use@my-market".to_owned(), CompetingServerKind::Both),
                ("unified-computer-use@openai-bundled".to_owned(), CompetingServerKind::Both),
            ])
        );

        // m-5611: mixed choices keep both rows Native with zero overrides.
        assert_codex_stays_native(&codex_plan(&scan, ConsensFlow, Native), "CF/N");
        assert_codex_stays_native(&codex_plan(&scan, Native, ConsensFlow), "N/CF");

        let both = codex_plan(&scan, ConsensFlow, ConsensFlow);
        assert_eq!(
            both.launch.codex.config_overrides,
            plugin_disables(
                CODEX_BROWSER_OFF
                    .into_iter()
                    .chain(["browser@my-market"])
                    .chain(CODEX_COMPUTER_OFF)
                    .chain(CODEX_COUPLED_OFF)
                    .chain(["unified-computer-use@my-market"])
            )
        );
    }

    #[test]
    fn codex_bare_legacy_plugin_keys_are_scanned_like_qualified_ones() {
        use CapabilityMode::{ConsensFlow, Native};

        let scan = scan_codex_config("[plugins.chrome]\nenabled = true\n[plugins.computer-use]\nenabled = true\n");
        assert!(!scan.is_codex_coupled());
        assert_eq!(
            scan.codex_plugins,
            BTreeMap::from([
                ("chrome".to_owned(), CompetingServerKind::Browser),
                ("computer-use".to_owned(), CompetingServerKind::ComputerUse),
            ])
        );
        assert_eq!(
            codex_plan(&scan, ConsensFlow, Native).launch.codex.config_overrides,
            plugin_disables(CODEX_BROWSER_OFF)
        );
        assert_eq!(
            codex_plan(&scan, Native, ConsensFlow).launch.codex.config_overrides,
            plugin_disables(CODEX_COMPUTER_OFF)
        );

        let unified = scan_codex_config("[plugins.unified-computer-use]\nenabled = true\n");
        assert!(unified.is_codex_coupled());
        assert_codex_stays_native(&codex_plan(&unified, ConsensFlow, Native), "CF/N");
        assert_codex_stays_native(&codex_plan(&unified, Native, ConsensFlow), "N/CF");
        assert_eq!(
            codex_plan(&unified, ConsensFlow, ConsensFlow).launch.codex.config_overrides,
            plugin_disables(CODEX_BROWSER_OFF.into_iter().chain(CODEX_COMPUTER_OFF).chain(CODEX_COUPLED_OFF))
        );
    }

    #[test]
    fn codex_plugin_ids_that_dash_c_cannot_address_block_only_their_own_capability() {
        use CapabilityMode::{ConsensFlow, Native};

        // `codex 0.178.0` reads this key from `config.toml`, but stops at startup when `-c` names it.
        let scan = scan_codex_config("[plugins.\"chrome@my.market\"]\nenabled = true\n");
        assert_eq!(scan.codex_plugins.get("chrome@my.market"), Some(&CompetingServerKind::Browser));

        let browser_only = codex_plan(&scan, ConsensFlow, Native);
        assert_eq!(browser_only.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert_eq!(browser_only.browser_row.reason, "personalServerNotDisableable");
        assert_eq!(
            browser_only.browser_row.remediation.as_deref(),
            Some("Remove chrome@my.market from Codex's own settings, or keep Native.")
        );
        assert_eq!(browser_only.launch.codex, CodexLaunchCapabilities::default());

        let computer_only = codex_plan(&scan, Native, ConsensFlow);
        assert_eq!(computer_only.launch.computer_effective, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(computer_only.launch.codex.config_overrides, plugin_disables(CODEX_COMPUTER_OFF));
    }

    #[test]
    fn coupled_muse_stays_native_until_both_replacements_are_ready() {
        let tmp = tempfile::tempdir().unwrap();
        let lookup = |name: &str| (name == "MUSE_EXPERIMENTAL_CUA").then(|| PathBuf::from("1"));
        let scan = scan_harness_config("muse", &HostEnv::new(tmp.path(), &lookup).with_windows(false), None);
        assert!(scan.is_muse_coupled());
        let no_desktop_engine = engines(CapabilityEngineState::Ready, engine_missing());
        let not_ready_note = "Muse Code bundles Browser Use and Computer Use together and stays Native until both ConsensFlow replacements are ready and selected.";

        for choice in [
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
        ] {
            let plan = plan_harness_capabilities("muse", choice, &scan, &mac_machine(true), &no_desktop_engine, None);
            assert_eq!(plan.browser_row.effective_integration, HarnessEffectiveIntegration::Native, "{choice:?}");
            assert_eq!(plan.computer_row.effective_integration, HarnessEffectiveIntegration::Native, "{choice:?}");
            assert_eq!(plan.browser_row.reason, "nativeCoupledReplacementNotReady", "{choice:?}");
            assert_eq!(plan.browser_row.remediation.as_deref(), Some(not_ready_note), "{choice:?}");
            assert!(!plan.launch.muse.disable_experimental_cua, "{choice:?}: Muse's own CUA must stay on");
        }
    }

    #[test]
    fn uncoupled_harnesses_keep_independent_choices_when_one_replacement_is_not_ready() {
        let mac = mac_machine(true);
        let no_desktop_engine = engines(CapabilityEngineState::Ready, engine_missing());
        let no_browser_engine = engines(browser_missing(), CapabilityEngineState::Ready);
        let uncoupled_codex =
            scan_codex_config("[mcp_servers.my-pw]\ncommand = \"npx\"\nargs = [\"@playwright/mcp\"]\n");
        assert!(!uncoupled_codex.is_codex_coupled());

        let mut scans: Vec<HarnessConfigScan> = ["claude", "codex", "pi", "agy", "devin", "muse", "grok"]
            .into_iter()
            .map(HarnessConfigScan::empty)
            .collect();
        scans.push(uncoupled_codex);

        for scan in &scans {
            let id = scan.harness_id.as_str();
            for browser_choice in [
                settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
                settings(CapabilityMode::ConsensFlow, CapabilityMode::Native),
            ] {
                let plan = plan_harness_capabilities(id, browser_choice, scan, &mac, &no_desktop_engine, None);
                assert_eq!(
                    plan.launch.browser_effective,
                    HarnessEffectiveIntegration::ConsensFlow,
                    "{id} {browser_choice:?}"
                );
                assert_ne!(
                    plan.launch.computer_effective,
                    HarnessEffectiveIntegration::ConsensFlow,
                    "{id} {browser_choice:?}"
                );
                assert!(!plan.computer_row.reason.starts_with("nativeCoupled"), "{id} {browser_choice:?}");
                match id {
                    "claude" => assert!(plan.launch.claude.no_chrome, "{id}"),
                    "codex" => assert!(
                        plan.launch.codex.config_overrides.contains(&"plugins.chrome.enabled=false".to_owned()),
                        "{id}"
                    ),
                    "agy" => assert!(plan.launch.agy.deny_browser_subagent, "{id}"),
                    "muse" => assert!(plan.launch.muse.disable_experimental_cua, "{id}"),
                    _ => {}
                }
            }
            for computer_choice in [
                settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
                settings(CapabilityMode::Native, CapabilityMode::ConsensFlow),
            ] {
                let plan = plan_harness_capabilities(id, computer_choice, scan, &mac, &no_browser_engine, None);
                assert_eq!(
                    plan.launch.computer_effective,
                    HarnessEffectiveIntegration::ConsensFlow,
                    "{id} {computer_choice:?}"
                );
                assert_ne!(
                    plan.launch.browser_effective,
                    HarnessEffectiveIntegration::ConsensFlow,
                    "{id} {computer_choice:?}"
                );
                assert!(!plan.browser_row.reason.starts_with("nativeCoupled"), "{id} {computer_choice:?}");
                match id {
                    "claude" => {
                        assert!(
                            plan.launch.claude.permissions_deny.contains(&"mcp__computer-use__*".to_owned()),
                            "{id}"
                        )
                    }
                    "codex" => assert!(
                        plan.launch.codex.config_overrides.contains(&"plugins.computer-use.enabled=false".to_owned()),
                        "{id}"
                    ),
                    _ => {}
                }
            }
        }
    }

    fn grok_consensflow_plan(scan: &HarnessConfigScan) -> HarnessCapabilityPlan {
        plan_harness_capabilities(
            "grok",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            scan,
            &mac_machine(true),
            &EngineReadiness::all_ready(),
            None,
        )
    }

    fn grok_fixture_writer(home: &Path) -> impl Fn(&str, &str) + '_ {
        move |path: &str, text: &str| {
            let file = home.join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
    }

    #[test]
    fn grok_reads_the_home_repository_and_project_files_and_only_enabled_claude_plugins() {
        use NativeConfigSource::{ClaudeProjectConfig, ClaudeSettingsJson, GrokConfigToml};
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let project = home.join("repo/sub/project");
        let write = grok_fixture_writer(home);
        let browser = |server: &str| {
            format!(
                r#"[mcp_servers.{server}]
command = "npx"
args = ["@playwright/mcp", "--token", "SECRET_42"]
"#
            )
        };
        write("repo/.git", "gitdir: ../worktree");
        write(".grok/config.toml", &browser("outside"));
        write("custom/config.toml", &browser("global"));
        write("repo/.grok/config.toml", &browser("root"));
        write("repo/sub/.grok/config.toml", &browser("nested"));
        write("repo/sub/project/.grok/config.toml", &format!("{}{}enabled = false", browser("local"), browser("off")));
        write(".mcp.json", r#"{"mcpServers":{"outside-repo":{"command":"agent-browser"}}}"#);
        write("repo/.mcp.json", r#"{"mcpServers":{"repo-browser":{"command":"agent-browser"}}}"#);
        write("repo/sub/.mcp.json", r#"{"mcpServers":{"nested-desk":{"command":"cua-driver"}}}"#);
        write(
            "repo/sub/project/.mcp.json",
            r#"{"mcpServers":{
            "project":{"command":"agent-browser"},
            "db":{"command":"postgres"},
            "disabled":{"command":"agent-browser","disabled":true}
        }}"#,
        );
        write(".claude.json", r#"{"mcpServers":{"global-claude":{"command":"agent-browser"}}}"#);
        write(
            ".claude/settings.json",
            r#"{
            "enabledPlugins":{"active@store":true,"inactive@store":false},
            "mcpServers":{"claude-only":{"command":"agent-browser"}}
        }"#,
        );
        write(
            ".claude/plugins/installed_plugins.json",
            &serde_json::json!({"plugins":{
                "active@store":[{"installPath":home.join("active")}],
                "inactive@store":[{"installPath":home.join("inactive")}]
            }})
            .to_string(),
        );
        write("active/.mcp.json", r#"{"mcpServers":{"plugin-browser":{"command":"agent-browser"}}}"#);
        write("active/.claude-plugin/plugin.json", r#"{"mcpServers":{"plugin-desk":{"command":"cua-driver"}}}"#);
        write("inactive/.mcp.json", r#"{"unused":{"command":"agent-browser"}}"#);

        let lookup = |key: &str| (key == "GROK_HOME").then(|| home.join("custom"));
        let env = HostEnv::new(home, &lookup);
        let scan = scan_harness_config("grok", &env, Some(&project));
        assert!(scan.unreadable_configs.is_empty());
        assert_eq!(scan.unclassified_server_count, 1);
        let sources: Vec<_> = scan.competing_servers.iter().map(|s| (s.name.as_str(), s.config_source)).collect();
        assert_eq!(
            sources,
            [
                ("global", GrokConfigToml),
                ("root", GrokConfigToml),
                ("nested", GrokConfigToml),
                ("local", GrokConfigToml),
                ("repo-browser", ClaudeProjectConfig),
                ("nested-desk", ClaudeProjectConfig),
                ("disabled", ClaudeProjectConfig),
                ("project", ClaudeProjectConfig),
                ("plugin-desk", ClaudeSettingsJson),
                ("plugin-browser", ClaudeSettingsJson),
            ]
        );
        let plan = grok_consensflow_plan(&scan);
        assert!(plan.launch.grok.deny_servers.iter().any(|name| name == "repo-browser"));
        assert_eq!(non_disableable_servers("grok", CapabilityKind::ComputerUse, &scan), ["nested-desk", "plugin-desk"]);
        assert!(!format!("{scan:?}").contains("SECRET_42"));
        assert_eq!(std::fs::read_to_string(home.join("custom/config.toml")).unwrap(), browser("global"));
        let repeat = scan_harness_config("grok", &env, Some(&project));
        assert_eq!(scan, repeat);
        write("repo/sub/.mcp.json", "{}");
        let changed = scan_harness_config("grok", &env, Some(&project));
        assert_ne!(scan.config_fingerprint, changed.config_fingerprint);
        write("repo/sub/.grok/config.toml", &browser("changed"));
        assert_ne!(changed.config_fingerprint, scan_harness_config("grok", &env, Some(&project)).config_fingerprint);
    }

    #[test]
    fn grok_scans_enabled_user_and_repository_plugins_by_bare_server_name() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let project = home.join("repo/sub/project");
        let write = grok_fixture_writer(home);
        write("repo/.git", "gitdir: ../worktree");
        write(
            "custom/config.toml",
            r#"[plugins]
enabled = ["renamed", "desk", "blocked", "user/12345678/by-id"]
"#,
        );
        write(
            "repo/.grok/config.toml",
            r#"[plugins]
enabled = ["nested", "project-only"]
disabled = ["blocked"]
"#,
        );
        write(
            "custom/plugins/folder/plugin.json",
            r#"{"name":"renamed","mcpServers":{"inline":{"command":"agent-browser"}}}"#,
        );
        write("custom/plugins/folder/.mcp.json", r#"{"mcpServers":{"user-web":{"command":"agent-browser"}}}"#);
        write("custom/plugins/by-id/.mcp.json", r#"{"mcpServers":{"by-id-web":{"command":"agent-browser"}}}"#);
        write("repo/.grok/plugins/desk/.mcp.json", r#"{"mcpServers":{"repo-desk":{"command":"cua-driver"}}}"#);
        write("repo/sub/.grok/plugins/nested/plugin.json", r#"{"name":"nested","mcpServers":"./servers.json"}"#);
        write(
            "repo/sub/.grok/plugins/nested/servers.json",
            r#"{"mcpServers":{"sub-web":{"command":"agent-browser"}}}"#,
        );
        for plugin in [
            "custom/plugins/off",
            "custom/plugins/blocked",
            "custom/plugins/project-only",
            "repo/.grok/plugins/by-id",
            "repo/sub/project/.grok/plugins/off",
        ] {
            write(&format!("{plugin}/plugin.json"), "invalid when enabled");
            write(&format!("{plugin}/.mcp.json"), "invalid when enabled");
        }

        let lookup = |key: &str| (key == "GROK_HOME").then(|| home.join("custom"));
        let env = HostEnv::new(home, &lookup);
        let scan = scan_harness_config("grok", &env, Some(&project));
        assert!(scan.unreadable_configs.is_empty());
        assert_eq!(scan, scan_harness_config("grok", &env, Some(&project)));
        let plan = grok_consensflow_plan(&scan);
        assert_eq!(plan.launch.grok.deny_servers, ["by-id-web", "inline", "user-web", "sub-web"]);
        assert_eq!(non_disableable_servers("grok", CapabilityKind::ComputerUse, &scan), ["repo-desk"]);
        write("custom/plugins/folder/.mcp.json", "invalid");
        let changed = scan_harness_config("grok", &env, Some(&project));
        assert_ne!(scan.config_fingerprint, changed.config_fingerprint);
        assert_eq!(
            changed.unreadable_configs.iter().map(Path::new).collect::<Vec<_>>(),
            [home.join("custom/plugins/folder/.mcp.json").as_path()]
        );
        write("custom/plugins/folder/plugin.json", r#"{"name":"renamed","mcpServers":"../outside.json"}"#);
        write("custom/plugins/outside.json", r#"{"mcpServers":{"outside":{"command":"agent-browser"}}}"#);
        let escaped = scan_harness_config("grok", &env, Some(&project));
        assert_eq!(
            escaped.unreadable_configs.iter().map(Path::new).collect::<Vec<_>>(),
            [home.join("custom/plugins/folder/plugin.json").as_path()]
        );
        assert!(!escaped.native_browser_paths.iter().any(|name| name == "outside"));
    }

    #[test]
    fn grok_reads_cursor_plugin_manifests_even_with_cursor_imports_off() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        write(
            ".grok/config.toml",
            r#"[plugins]
enabled = ["controls"]"#,
        );
        write(
            ".grok/plugins/bundle/.cursor-plugin/plugin.json",
            r#"{
            "name":"controls",
            "mcpServers":{"desk":{"command":"cua-driver"},"web":{"command":"agent-browser"}}
        }"#,
        );
        let lookup =
            |key: &str| (key.starts_with("GROK_CURSOR_") && key.ends_with("_ENABLED")).then(|| PathBuf::from("0"));
        let scan = scan_harness_config("grok", &HostEnv::new(home, &lookup), None);
        assert!(scan.unreadable_configs.is_empty());
        assert_eq!(non_disableable_servers("grok", CapabilityKind::ComputerUse, &scan), ["desk"]);
        assert_eq!(grok_consensflow_plan(&scan).launch.grok.deny_servers, ["web"]);
    }

    #[cfg(unix)]
    #[test]
    fn grok_top_level_symlink_uses_its_own_name_and_scans_its_registered_target_once() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        let installed = home.join(".grok/installed-plugins");
        write(
            ".grok/installed-plugins/checkout/impl/.mcp.json",
            r#"{"mcpServers":{
            "desk":{"command":"cua-driver"}, "database":{"command":"postgres"}
        }}"#,
        );
        std::os::unix::fs::symlink("checkout/impl", installed.join("driver")).unwrap();
        write(".grok/config.toml", "[plugins]\nenabled = [\"impl\"]");
        let scan = scan_harness_config("grok", &HostEnv::empty(home), None);
        assert!(scan.native_computer_paths.is_empty(), "the target name alone is not an installed plugin");
        let registry = serde_json::json!({"version":1,"repos":{
            "checkout":{"path":installed.join("checkout"),"plugins":{"impl":{"subdir":"impl"}}}
        }});
        write(".grok/installed-plugins/registry.json", &registry.to_string());
        for enabled in [r#"["driver"]"#, r#"["impl"]"#, r#"["driver","impl"]"#] {
            write(".grok/config.toml", &format!("[plugins]\nenabled = {enabled}"));
            let scan = scan_harness_config("grok", &HostEnv::empty(home), None);
            assert!(scan.unreadable_configs.is_empty(), "{enabled}");
            assert_eq!(scan.native_computer_paths, ["desk"], "{enabled}");
            assert_eq!(scan.unclassified_server_count, 1, "{enabled}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn grok_rejects_top_level_plugin_links_outside_the_install_root() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        write(".grok/config.toml", "[plugins]\nenabled = [\"driver\"]");
        write("outside/.mcp.json", r#"{"mcpServers":{"desk":{"command":"cua-driver"}}}"#);
        let link = home.join(".grok/installed-plugins/driver");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        std::os::unix::fs::symlink(home.join("outside"), &link).unwrap();
        let scan = scan_harness_config("grok", &HostEnv::empty(home), None);
        assert_eq!(scan.unreadable_configs, [link.display().to_string()]);
        assert!(scan.native_computer_paths.is_empty());
    }

    #[test]
    fn grok_unscanned_member_options_prevent_dual_control_before_the_separator_only() {
        let scan = HarnessConfigScan::empty("grok");
        for (flag, value) in [
            ("--cwd", "/other"),
            ("--worktree", "other"),
            ("-w", "other"),
            ("--plugin-dir", "plugin"),
            ("--add-dir", "other"),
            ("--mcp-config", "unread.json"),
            ("--allow", "MCPTool(browser__*)"),
            ("--allowedTools", "MCPTool"),
            ("--allowed-tools", "*"),
        ] {
            for args in [vec![flag.to_owned(), value.to_owned()], vec![format!("{flag}={value}")]] {
                let plan = plan_member_launch_capabilities(
                    "grok",
                    settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
                    &scan,
                    &args,
                    None,
                    &mac_machine(true),
                    &EngineReadiness::all_ready(),
                    None,
                );
                for row in [plan.browser_row, plan.computer_row] {
                    assert_eq!(row.effective_integration, HarnessEffectiveIntegration::Native, "{args:?}");
                    assert_eq!(row.reason, "memberCustomArgsConflict");
                }
            }
        }
        let args =
            ["--verbose", "--max-turns", "5", "--deny=MCPTool(foo__*)", "--", "--cwd", "/other", "--plugin-dir=p"]
                .map(str::to_owned);
        assert_eq!(
            inspect_member_launch_args_with_scan("grok", Some(&scan), &args, None),
            MemberArgsConflicts::default()
        );
    }

    #[test]
    fn grok_installed_plugins_block_desktop_and_deny_browser_servers() {
        use crate::{Grok, Harness};
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        write(
            "custom/config.toml",
            r#"[plugins]
enabled = ["web-tool-d315d2b3", "desktool", "off-abcdef12"]
disabled = ["off-abcdef12"]"#,
        );
        write(
            "custom/installed-plugins/web-tool-d315d2b3/.mcp.json",
            r#"{"mcpServers":{"webby":{"command":"agent-browser"}}}"#,
        );
        write("custom/installed-plugins/desk-d35c3f90/plugin.json", r#"{"name":"desktool"}"#);
        write(
            "custom/installed-plugins/desk-d35c3f90/.mcp.json",
            r#"{"mcpServers":{"desk":{"command":"cua-driver"}}}"#,
        );
        write("custom/installed-plugins/off-abcdef12/.mcp.json", "disabled");
        write("custom/installed-plugins/registry.lock", "");
        let lookup = |key: &str| (key == "GROK_HOME").then(|| home.join("custom"));
        let scan = scan_harness_config("grok", &HostEnv::new(home, &lookup), None);
        assert!(scan.unreadable_configs.is_empty());
        let plan = grok_consensflow_plan(&scan);
        assert_eq!(plan.computer_row.reason, "personalServerNotDisableable");
        assert_eq!(non_disableable_servers("grok", CapabilityKind::ComputerUse, &scan), ["desk"]);
        let launch = Grok.launch_with_capabilities(&crate::tests::member_launch(&[], false), &plan.launch);
        assert!(launch.args.windows(2).any(|pair| pair == ["--deny", "MCPTool(webby__*)"]));

        write(
            "custom/config.toml",
            r#"[plugins]
enabled = ["web-tool"]"#,
        );
        let bare = scan_harness_config("grok", &HostEnv::new(home, &lookup), None);
        assert!(bare.native_browser_paths.is_empty());
    }

    #[test]
    fn grok_scans_registered_plugin_subdirectories_and_top_level_installs_once() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        let installed = home.join(".grok/installed-plugins");
        write(
            ".grok/config.toml",
            r#"[plugins]
enabled = ["subname", "sub2", "top", "unlisted"]"#,
        );
        write(".grok/installed-plugins/sub-edb7fb03/plugins/sub/plugin.json", r#"{"name":"subname"}"#);
        write(
            ".grok/installed-plugins/sub-edb7fb03/plugins/sub/.mcp.json",
            r#"{"mcpServers":{"git-sub":{"command":"cua-driver"},"db":{"command":"postgres"}}}"#,
        );
        write(
            ".grok/installed-plugins/sub-edb7fb03/plugins/sub2/.mcp.json",
            r#"{"mcpServers":{"git-sub2":{"command":"agent-browser"}}}"#,
        );
        write(".grok/installed-plugins/top/.mcp.json", r#"{"mcpServers":{"top-db":{"command":"postgres"}}}"#);
        write(".grok/installed-plugins/unlisted/.mcp.json", r#"{"mcpServers":{"direct":{"command":"agent-browser"}}}"#);
        let registry = serde_json::json!({"version":1,"repos":{
            "sub-edb7fb03":{"path":installed.join("sub-edb7fb03"),"plugins":{
                "subname":{"subdir":"plugins/sub"},
                "alias":{"subdir":"./plugins/sub"},
                "sub2":{"subdir":"plugins/sub2"}
            }},
            "top":{"path":installed.join("top"),"plugins":{"top":{},"alias":{"subdir":"."}}}
        }});
        write(".grok/installed-plugins/registry.json", &registry.to_string());
        let env = HostEnv::empty(home);
        let scan = scan_harness_config("grok", &env, None);
        assert!(scan.unreadable_configs.is_empty());
        assert_eq!(scan.unclassified_server_count, 2);
        let plan = grok_consensflow_plan(&scan);
        assert_eq!(plan.launch.grok.deny_servers, ["git-sub2", "direct"]);
        assert_eq!(non_disableable_servers("grok", CapabilityKind::ComputerUse, &scan), ["git-sub"]);
        assert_eq!(plan.computer_row.reason, "personalServerNotDisableable");
        assert_eq!(scan, scan_harness_config("grok", &env, None));

        write(".grok/installed-plugins/registry.json", r#"{"version":1,"repos":{}}"#);
        let without_subdirs = scan_harness_config("grok", &env, None);
        assert_ne!(scan.config_fingerprint, without_subdirs.config_fingerprint);
        assert_eq!(without_subdirs.native_browser_paths, ["direct"]);
        assert!(without_subdirs.native_computer_paths.is_empty());
    }

    #[test]
    fn grok_preserves_symlinked_plugin_subdir_name_and_skips_missing_registry_entries() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        let installed = home.join(".grok/installed-plugins");
        let repo = installed.join("linked-12345678");
        write(
            ".grok/config.toml",
            r#"[plugins]
enabled = ["driver", "gone"]"#,
        );
        write(
            ".grok/installed-plugins/linked-12345678/packages/driver-impl/.mcp.json",
            r#"{"mcpServers":{"linked-desk":{"command":"cua-driver"}}}"#,
        );
        std::fs::create_dir_all(repo.join("plugins")).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("../packages/driver-impl", repo.join("plugins/driver")).unwrap();
        let registry = serde_json::json!({"version":1,"repos":{
            "linked-12345678":{"path":repo,"plugins":{
                "driver":{"subdir":"plugins/driver"},
                "missing-sub":{"subdir":"plugins/gone"}
            }},
            "missing-repo":{"path":installed.join("deleted-checkout"),"plugins":{
                "gone":{"subdir":"plugins/gone"}
            }}
        }});
        write(".grok/installed-plugins/registry.json", &registry.to_string());
        let scan = scan_harness_config("grok", &HostEnv::empty(home), None);
        assert!(scan.unreadable_configs.is_empty());
        #[cfg(unix)]
        {
            assert_eq!(non_disableable_servers("grok", CapabilityKind::ComputerUse, &scan), ["linked-desk"]);
            assert_eq!(grok_consensflow_plan(&scan).computer_row.reason, "personalServerNotDisableable");
        }
    }

    #[test]
    fn grok_fails_closed_on_malformed_or_oversized_plugin_registries() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        let registry = ".grok/installed-plugins/registry.json";
        for invalid in ["{", "[]", "{}", r#"{"repos":[]}"#, r#"{"repos":{"repo":{"plugins":false}}}"#] {
            write(registry, invalid);
            let scan = scan_harness_config("grok", &HostEnv::empty(home), None);
            assert_eq!(
                scan.unreadable_configs.iter().map(Path::new).collect::<Vec<_>>(),
                [home.join(registry).as_path()]
            );
            assert_eq!(grok_consensflow_plan(&scan).computer_row.state, HarnessCapabilityState::Unavailable);
        }
        write(registry, &" ".repeat(MAX_SCAN_FILE_BYTES as usize + 1));
        let scan = scan_harness_config("grok", &HostEnv::empty(home), None);
        assert_eq!(
            scan.unreadable_oversized.iter().map(Path::new).collect::<Vec<_>>(),
            [home.join(registry).as_path()]
        );
    }

    #[test]
    fn grok_rejects_registry_paths_that_escape_installed_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        let repo = home.join(".grok/installed-plugins/repo");
        let registry = ".grok/installed-plugins/registry.json";
        write(
            ".grok/config.toml",
            r#"[plugins]
enabled = ["outside", "link"]"#,
        );
        std::fs::create_dir_all(&repo).unwrap();
        write("outside/.mcp.json", r#"{"mcpServers":{"escaped":{"command":"cua-driver"}}}"#);
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.join("outside"), repo.join("link")).unwrap();
        for (root, subdir) in [
            (repo.clone(), PathBuf::from("../outside")),
            (repo.clone(), home.join("outside")),
            (home.join("outside"), PathBuf::from(".")),
            #[cfg(unix)]
            (repo.clone(), PathBuf::from("link")),
        ] {
            let doc =
                serde_json::json!({"version":1,"repos":{"repo":{"path":root,"plugins":{"outside":{"subdir":subdir}}}}});
            write(registry, &doc.to_string());
            let scan = scan_harness_config("grok", &HostEnv::empty(home), None);
            assert_eq!(
                scan.unreadable_configs.iter().map(Path::new).collect::<Vec<_>>(),
                [home.join(registry).as_path()]
            );
            assert!(scan.native_computer_paths.is_empty());
        }
    }

    #[test]
    fn grok_ignores_disabled_true_but_respects_enabled_false_in_all_server_sources() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        write(
            ".grok/config.toml",
            r#"
[plugins]
enabled = ["controls"]
[mcp_servers.toml-desk]
command = "cua-driver"
disabled = true
[mcp_servers.off]
command = "agent-browser"
enabled = false"#,
        );
        write(
            ".grok/plugins/controls/.mcp.json",
            r#"{"mcpServers":{
            "plugin-web":{"command":"agent-browser","disabled":true},
            "plugin-off":{"command":"agent-browser","enabled":false}
        }}"#,
        );
        write(
            "repo/.mcp.json",
            r#"{"mcpServers":{
            "project-desk":{"command":"cua-driver","disabled":true},
            "project-off":{"command":"cua-driver","enabled":false}
        }}"#,
        );
        let env = HostEnv::empty(home);
        let project = home.join("repo");
        let scan = scan_harness_config("grok", &env, Some(&project));
        assert_eq!(non_disableable_servers("grok", CapabilityKind::ComputerUse, &scan), ["toml-desk", "project-desk"]);
        assert_eq!(grok_consensflow_plan(&scan).launch.grok.deny_servers, ["plugin-web"]);
        let devin = scan_harness_config("devin", &env, Some(&project));
        assert!(devin.native_computer_paths.is_empty());
    }

    #[test]
    fn grok_configured_paths_are_plugins_enabled_by_default_and_relative_to_the_working_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let project = home.join("repo/sub");
        let write = grok_fixture_writer(home);
        write("repo/.git", "");
        write(
            ".grok/config.toml",
            r#"[plugins]
paths = ["~/extra", "$HOME/off", "from-home"]
disabled = ["inactive"]"#,
        );
        write(
            "repo/.grok/config.toml",
            r#"[plugins]
paths = ["./from-repo", "${HOME}/extra"]"#,
        );
        write(
            "extra/.mcp.json",
            r#"{"mcpServers":{"extra-web":{"command":"agent-browser"},"other":{"command":"postgres"}}}"#,
        );
        write("off/plugin.json", r#"{"name":"inactive"}"#);
        write("off/.mcp.json", "disabled");
        write("repo/sub/from-home/.mcp.json", r#"{"mcpServers":{"home-web":{"command":"agent-browser"}}}"#);
        write("repo/sub/from-repo/.mcp.json", r#"{"mcpServers":{"repo-web":{"command":"agent-browser"}}}"#);
        let scan = scan_harness_config("grok", &HostEnv::empty(home), Some(&project));
        assert!(scan.unreadable_configs.is_empty());
        assert_eq!(scan.unclassified_server_count, 1);
        let mut denied = grok_consensflow_plan(&scan).launch.grok.deny_servers;
        denied.sort();
        assert_eq!(denied, ["extra-web", "home-web", "repo-web"]);
        write("repo/outside/.mcp.json", r#"{"mcpServers":{"outside":{"command":"cua-driver"}}}"#);
        write("repo/sub/file", "");
        #[cfg(unix)]
        std::os::unix::fs::symlink(home.join("repo/outside"), project.join("link")).unwrap();
        for path in [
            "../outside",
            "./file",
            #[cfg(unix)]
            "link",
        ] {
            write(
                "repo/.grok/config.toml",
                &format!(
                    r#"[plugins]
paths = ["{path}"]"#
                ),
            );
            let invalid = scan_harness_config("grok", &HostEnv::empty(home), Some(&project));
            assert_eq!(
                invalid.unreadable_configs.iter().map(Path::new).collect::<Vec<_>>(),
                [home.join("repo/.grok/config.toml").as_path()]
            );
            assert!(invalid.native_computer_paths.is_empty());
            assert_eq!(grok_consensflow_plan(&invalid).computer_row.state, HarnessCapabilityState::Unavailable);
        }
    }

    #[test]
    fn grok_skips_missing_configured_plugin_paths_without_blocking_other_plugins() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let project = home.join("repo");
        let write = grok_fixture_writer(home);
        write(
            ".grok/config.toml",
            r#"[plugins]
paths = ["~/gone", "./missing", "~/active"]"#,
        );
        write("repo/.mcp.json", "{}");
        write("active/.mcp.json", r#"{"mcpServers":{"web":{"command":"agent-browser"}}}"#);
        let scan = scan_harness_config("grok", &HostEnv::empty(home), Some(&project));
        assert!(scan.unreadable_configs.is_empty());
        let plan = grok_consensflow_plan(&scan);
        assert_eq!(plan.launch.grok.deny_servers, ["web"]);
        assert_eq!(plan.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
    }

    #[cfg(unix)]
    #[test]
    fn grok_does_not_follow_plugin_mcp_files_outside_the_plugin() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        write(
            ".grok/config.toml",
            r#"[plugins]
paths = ["~/extra"]"#,
        );
        write("extra/plugin.json", r#"{"mcpServers":"./linked.json"}"#);
        write("outside.json", r#"{"mcpServers":{"outside":{"command":"cua-driver"}}}"#);
        let link = home.join("extra/linked.json");
        std::os::unix::fs::symlink(home.join("outside.json"), &link).unwrap();
        let scan = scan_harness_config("grok", &HostEnv::empty(home), None);
        assert_eq!(scan.unreadable_configs.len(), 1);
        assert_eq!(Path::new(&scan.unreadable_configs[0]), link);
        assert!(scan.native_computer_paths.is_empty());
    }

    #[test]
    fn grok_overrides_claude_plugin_settings_and_scans_claude_directories() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let project = home.join("repo/sub/project");
        let write = grok_fixture_writer(home);
        write("repo/.git", "");
        write(
            ".grok/config.toml",
            r#"[plugins]
enabled = ["user-web", "cplug", "no-setting"]
disabled = ["desk", "playwright"]"#,
        );
        write(
            "repo/.grok/config.toml",
            r#"[plugins]
enabled = ["root", "sub", "leaf", "not-user"]"#,
        );
        for (dir, plugin) in [
            (".claude", "user-web"),
            ("repo/.claude", "root"),
            ("repo/sub/.claude", "sub"),
            ("repo/sub/project/.claude", "leaf"),
        ] {
            write(
                &format!("{dir}/plugins/{plugin}/.mcp.json"),
                &serde_json::json!({"mcpServers":{plugin:{"command":"agent-browser"}}}).to_string(),
            );
        }
        write(".claude/plugins/not-user/.mcp.json", "project cannot enable user plugins");
        write(
            ".claude/settings.json",
            r#"{"enabledPlugins":{"cplug@store":false,"desk@store":true,"playwright@store":true}}"#,
        );
        write(
            ".claude/plugins/installed_plugins.json",
            &serde_json::json!({"plugins":{
                "cplug@store":[{"installPath":home.join("web")}],
                "desk@store":[{"installPath":home.join("desk")}],
                "no-setting@store":[{"installPath":home.join("extra")}]
            }})
            .to_string(),
        );
        write("web/.mcp.json", r#"{"mcpServers":{"enabled-by-grok":{"command":"agent-browser"}}}"#);
        write("desk/.mcp.json", r#"{"mcpServers":{"desk":{"command":"cua-driver"}}}"#);
        write("extra/.mcp.json", r#"{"mcpServers":{"extra":{"command":"agent-browser"}}}"#);
        let env = HostEnv::empty(home);
        let scan = scan_harness_config("grok", &env, Some(&project));
        assert!(scan.unreadable_configs.is_empty());
        assert!(scan.native_computer_paths.is_empty());
        let mut denied = grok_consensflow_plan(&scan).launch.grok.deny_servers;
        denied.sort();
        assert_eq!(denied, ["enabled-by-grok", "extra", "leaf", "root", "sub", "user-web"]);
        let claude = scan_harness_config("claude", &env, Some(&project));
        assert_eq!(claude.native_computer_paths, ["plugin:desk:desk"]);
        assert_eq!(claude.native_browser_paths, ["plugin:playwright:playwright"]);

        // The store suffix belongs to Claude's registry, not Grok's plugin lists.
        write(
            ".grok/config.toml",
            r#"[plugins]
enabled = ["cplug@store"]
disabled = ["desk@store", "playwright"]"#,
        );
        let qualified = scan_harness_config("grok", &env, Some(&project));
        assert_eq!(qualified.native_computer_paths, ["desk"]);
        assert!(!qualified.native_browser_paths.iter().any(|name| name == "enabled-by-grok"));
    }

    #[test]
    fn grok_reads_claude_installs_with_grok_manifest_and_server_rules() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let write = grok_fixture_writer(home);
        write(
            ".claude/settings.json",
            r#"{"enabledPlugins":{"strfile@store":true,"grokman@store":true,"flat@store":true}}"#,
        );
        write(
            ".claude/plugins/installed_plugins.json",
            &serde_json::json!({"plugins":{
                "strfile@store":[{"installPath":home.join("one")}],
                "grokman@store":[{"installPath":home.join("two")}],
                "flat@store":[{"installPath":home.join("three")}]
            }})
            .to_string(),
        );
        write("one/.claude-plugin/plugin.json", r#"{"name":"strfile","mcpServers":"./servers.json"}"#);
        write("one/servers.json", r#"{"mcpServers":{"strfile":{"command":"cua-driver"}}}"#);
        write("one/.mcp.json", r#"{"mcpServers":{"replaced":{"command":"agent-browser"}}}"#);
        write(
            "two/.grok-plugin/plugin.json",
            r#"{"name":"grokman","mcpServers":{"grokman":{"command":"cua-driver"}}}"#,
        );
        write("three/.mcp.json", r#"{"flat":{"command":"cua-driver"}}"#);
        let env = HostEnv::empty(home);
        let scan = scan_harness_config("grok", &env, None);
        assert!(scan.unreadable_configs.is_empty());
        assert_eq!(scan.native_computer_paths, ["grokman", "strfile"]);
        assert!(scan.native_browser_paths.is_empty());
        assert_eq!(scan.unclassified_server_count, 0);
        let claude = scan_harness_config("claude", &env, None);
        assert_eq!(claude.native_computer_paths, ["plugin:flat:flat"]);
        assert_eq!(claude.native_browser_paths, ["plugin:strfile:replaced"]);
        write("one/.claude-plugin/plugin.json", r#"{"mcpServers":"../outside.json"}"#);
        write("outside.json", r#"{"mcpServers":{"escape":{"command":"agent-browser"}}}"#);
        let unsafe_path = scan_harness_config("grok", &env, None);
        assert_eq!(
            unsafe_path.unreadable_configs.iter().map(Path::new).collect::<Vec<_>>(),
            [home.join("one/.claude-plugin/plugin.json").as_path()]
        );
        assert!(unsafe_path.native_browser_paths.is_empty());
    }

    #[test]
    fn grok_resolves_disabled_and_replaced_servers_before_classification() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let project = home.join("project");
        let write = grok_fixture_writer(home);
        write(
            ".grok/config.toml",
            r#"
disabled_mcp_servers = ["off-web", "off-desk", "off-plugin", "off-compat", "off-claude", "off-db"]
[plugins]
enabled = ["web"]
[mcp_servers.off-web]
command = "agent-browser"
[mcp_servers.off-desk]
command = "cua-driver"
[mcp_servers.off-db]
command = "postgres"
[mcp_servers.project-off]
command = "cua-driver"
[mcp_servers.replaced]
command = "cua-driver"
[mcp_servers.still-on]
command = "agent-browser"
"#,
        );
        write(
            "project/.grok/config.toml",
            r#"
[mcp_servers.project-off]
command = "cua-driver"
enabled = false
[mcp_servers.replaced]
command = "agent-browser"
[mcp_servers.still-on]
enabled = false
"#,
        );
        write(
            "project/.mcp.json",
            r#"{"mcpServers":{"off-compat":{"command":"agent-browser"},"project-off":{"command":"cua-driver"}}}"#,
        );
        write(".grok/plugins/web/.mcp.json", r#"{"mcpServers":{"off-plugin":{"command":"agent-browser"}}}"#);
        write(".claude/settings.json", r#"{"enabledPlugins":{"imported@store":true}}"#);
        write(
            ".claude/plugins/installed_plugins.json",
            &serde_json::json!({"plugins":{"imported@store":[{"installPath":home.join("imported")}]}}).to_string(),
        );
        write("imported/.mcp.json", r#"{"mcpServers":{"off-claude":{"command":"cua-driver"}}}"#);
        let scan = scan_harness_config("grok", &HostEnv::empty(home), Some(&project));
        assert!(scan.unreadable_configs.is_empty());
        assert_eq!(scan.unclassified_server_count, 0);
        assert!(scan.native_computer_paths.is_empty());
        let plan = grok_consensflow_plan(&scan);
        assert_eq!(plan.computer_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        let mut denied = plan.launch.grok.deny_servers;
        denied.sort();
        assert_eq!(denied, ["replaced", "still-on"]);
    }

    #[test]
    fn grok_denies_passive_browser_tools_and_requires_removing_desktop_drivers() {
        use crate::{Grok, Harness};
        use CapabilityKind::{BrowserUse, ComputerUse};
        use CapabilityMode::{ConsensFlow, Native};

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        std::fs::create_dir(home.join(".grok")).unwrap();
        std::fs::write(
            home.join(".grok/config.toml"),
            r#"
            [mcp_servers.browser]
            command = "agent-browser"
            [mcp_servers.desktop]
            command = "cua-driver"
        "#,
        )
        .unwrap();
        let project = home.join("project");
        std::fs::create_dir(&project).unwrap();
        std::fs::write(project.join(".mcp.json"), r#"{"mcpServers":{"browser":{"command":"agent-browser"}}}"#).unwrap();
        let scan = scan_harness_config("grok", &HostEnv::empty(home), Some(&project));
        assert!(non_disableable_servers("grok", BrowserUse, &scan).is_empty());
        assert_eq!(non_disableable_servers("grok", ComputerUse, &scan), ["desktop"]);
        let plan = |browser, computer| {
            plan_harness_capabilities(
                "grok",
                settings(browser, computer),
                &scan,
                &mac_machine(true),
                &EngineReadiness::all_ready(),
                None,
            )
        };
        let both = plan(ConsensFlow, ConsensFlow);
        assert_eq!(both.browser_row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(both.browser_row.state, HarnessCapabilityState::Unverified);
        assert!(both
            .browser_row
            .native_sources
            .iter()
            .all(|s| s.on_switch_to_consensflow == NativeSwitchBehavior::ToolsExcludedServerStarts));
        assert_eq!(both.computer_row.state, HarnessCapabilityState::Unavailable);
        assert_eq!(both.computer_row.reason, "personalServerNotDisableable");
        assert_eq!(
            both.computer_row.remediation.as_deref(),
            Some("Remove desktop from Grok Build's own settings, or keep Native.")
        );
        assert_eq!(both.launch.grok.deny_servers, ["browser"]);
        assert_eq!(plan(ConsensFlow, Native).launch.grok, both.launch.grok);
        assert!(plan(Native, ConsensFlow).launch.grok.deny_servers.is_empty());
        assert!(plan(Native, Native).launch.grok.deny_servers.is_empty());
        let spec = Grok.launch_with_capabilities(&crate::tests::member_launch(&[], false), &both.launch);
        assert_eq!(spec.args.iter().filter(|word| *word == "--deny").count(), 1);
        assert!(spec.args.windows(2).any(|pair| pair == ["--deny", "MCPTool(browser__*)"]));
    }

    #[test]
    fn unreadable_grok_configuration_prevents_an_unverified_switch() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        std::fs::create_dir(home.join(".grok")).unwrap();
        std::fs::write(home.join(".grok/config.toml"), "invalid [").unwrap();
        std::fs::write(home.join(".mcp.json"), "[]").unwrap();
        let scan = scan_harness_config("grok", &HostEnv::empty(home), Some(home));
        assert_eq!(scan.unreadable_configs.len(), 2);
        let plan = grok_consensflow_plan(&scan);
        for row in [plan.browser_row, plan.computer_row] {
            assert_ne!(row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
            assert_eq!(row.state, HarnessCapabilityState::Unavailable);
        }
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

        // Clean Devin -> its own built-in tools under Native; ConsensFlow Enabled -> Unverified after Verify.
        let devin_clean = scan_harness_config("devin", &env, None);
        let nn = plan_harness_capabilities(
            "devin",
            settings(CapabilityMode::Native, CapabilityMode::Native),
            &devin_clean,
            &mac_machine(true),
            &ready,
            None,
        );
        for (row, tool) in [(&nn.browser_row, "browser_preview"), (&nn.computer_row, "computer")] {
            assert_eq!(row.effective_integration, HarnessEffectiveIntegration::Native);
            assert_eq!(row.reason, "nativeNotProbed");
            assert_eq!(row.native_sources.len(), 1);
            assert_eq!(row.native_sources[0].name, tool);
        }
        let cc = plan_harness_capabilities(
            "devin",
            settings(CapabilityMode::ConsensFlow, CapabilityMode::ConsensFlow),
            &devin_clean,
            &mac_machine(true),
            &ready,
            None,
        );
        for row in [&cc.browser_row, &cc.computer_row] {
            assert_eq!(row.effective_integration, HarnessEffectiveIntegration::ConsensFlow);
            assert_eq!(row.state, HarnessCapabilityState::Enabled);
        }

        // Devin with personal browser MCP -> personalServerNotDisableable under ConsensFlow.
        let own = home.join(".config/devin");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("config.json"), r#"{"api_key": "secret-devin-key"}"#).unwrap();
        std::fs::write(
            own.join("mcp_config.json"),
            r#"{"mcpServers": {"pw": {"command": "npx", "args": ["-y", "@playwright/mcp"]}}}"#,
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
        assert_eq!(
            blocked.browser_row.native_sources[0].on_switch_to_consensflow,
            NativeSwitchBehavior::ManualDisableRequired
        );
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

    fn owned(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    /// The Browse CLI run through `env -S`, clustered `-c` options (including valued `-o pipefail`),
    /// and leading/interleaved redirections (`T-1707` #2, `T-1711` #2, `T-1715` #2), by server name,
    /// command and args.
    const WRAPPED_BROWSE: [(&str, &str, &[&str]); 13] = [
        ("split", "/usr/bin/env", &["-S", "browse mcp"]),
        ("split_long", "env", &["--split-string=browse mcp"]),
        ("split_cluster", "env", &["-iS", "browse mcp"]),
        ("clustered", "bash", &["-ce", "browse mcp"]),
        ("clustered_path", "sh", &["-ceu", "/usr/local/bin/browse mcp"]),
        ("clustered_pipefail", "bash", &["-ceuo", "pipefail", "browse mcp"]),
        ("opt_pipefail", "bash", &["-euc", "-o", "pipefail", "browse mcp"]),
        ("redirected", "sh", &["-c", "exec 2>/dev/null browse mcp"]),
        ("redirected_exec_a", "sh", &["-c", "exec 2>/dev/null -a web-tools browse mcp"]),
        ("redirected_exec_a_mid", "sh", &["-c", "exec -a 2>/dev/null web-tools browse mcp"]),
        ("redirected_exec_la", "sh", &["-c", "exec 2>/dev/null -la web-tools browse mcp"]),
        ("redirected_spaced", "sh", &["-c", "exec 2> /dev/null browse mcp"]),
        ("redirected_bare", "sh", &["-c", "2>/dev/null browse mcp"]),
    ];

    /// Look-alikes of [`WRAPPED_BROWSE`] that run no Browse CLI.
    const WRAPPED_LOOKALIKES: [(&str, &str, &[&str]); 5] = [
        ("ps_echo", "powershell", &["-NoProfile", "-Exec", "Bypass", "-Command", "echo hi"]),
        ("clustered_echo", "bash", &["-ce", "echo browse mcp"]),
        ("pipefail_echo", "bash", &["-ceuo", "pipefail", "echo browse mcp"]),
        ("redirected_exec_la_echo", "sh", &["-c", "exec 2>/dev/null -la web-tools echo browse mcp"]),
        ("split_helper", "env", &["-S", "python3 /repo/opencode-browse/helper.py"]),
    ];

    /// `config.toml` tables for `servers`, each ending in the `extra` lines.
    fn codex_tables(servers: &[(&str, &str, &[&str])], extra: &str) -> String {
        servers
            .iter()
            .map(|(name, command, args)| {
                let (command, args) = (serde_json::json!(command), serde_json::json!(args));
                format!("\n[mcp_servers.{name}]\ncommand = {command}\nargs = {args}\n{extra}")
            })
            .collect()
    }

    #[test]
    fn native_browse_cli_is_found_by_the_program_it_runs_never_by_server_name() {
        for (command, args, label) in [
            (Some("browse"), vec!["mcp"], "browse"),
            (Some("BROWSE"), vec!["mcp"], "browse"),
            (Some("/usr/local/bin/browse"), vec!["mcp", "--tools", "navigate,click"], "browse"),
            (Some(r"C:\Tools\browse.exe"), vec!["mcp", "--tools=navigate"], "browse"),
            (Some("C:/Tools/browse.cmd"), vec!["mcp"], "browse"),
            (Some(r"D:\bin\Browse.BAT"), vec!["mcp"], "browse"),
            (Some("opencode-browse"), vec!["mcp"], "opencode-browse"),
            (Some("npx"), vec!["-y", "opencode-browse", "mcp"], "opencode-browse"),
            (Some("sh"), vec!["-c", "cd /tmp\nbrowse mcp"], "browse"),
            (Some("env"), vec!["BROWSE_HOME=/tmp/b", "browse", "mcp"], "browse"),
            (Some("/usr/bin/env"), vec!["-i", "-u", "HOME", "--", "browse", "mcp"], "browse"),
            (Some("sh"), vec!["-c", "browse mcp"], "browse"),
            (
                Some("/bin/bash"),
                vec!["-lc", "cd /opt/browse && BROWSE_LOG=debug exec /usr/local/bin/browse mcp --tools=navigate"],
                "browse",
            ),
            (Some("zsh"), vec!["-c", "'/opt/my tools/browse' mcp"], "browse"),
            (Some("bash"), vec!["-c", "sh -c 'nohup browse mcp'"], "browse"),
            (Some("cmd"), vec!["/c", "browse.cmd", "mcp"], "browse"),
            (Some("cmd.exe"), vec!["/d", "/s", "/c", r"C:\Program Files\Browse\browse.exe", "mcp"], "browse"),
            (
                Some("powershell.exe"),
                vec!["-NoProfile", "-Exec", "Bypass", "-Command", r"& 'C:\Tools\browse.exe' mcp"],
                "browse",
            ),
            (Some("pwsh"), vec!["-c", "browse mcp --tools navigate"], "browse"),
            // The POSIX `command` builtin and reserved words opening a simple command.
            (Some("command"), vec!["browse", "mcp"], "browse"),
            (Some("sh"), vec!["-c", "command browse mcp"], "browse"),
            (Some("sh"), vec!["-c", "command -p -- /usr/local/bin/browse mcp"], "browse"),
            (Some("sh"), vec!["-c", "if true; then browse mcp; fi"], "browse"),
            (Some("sh"), vec!["-c", "if browse mcp; then :; fi"], "browse"),
            (Some("sh"), vec!["-c", "while true; do browse mcp; done"], "browse"),
            (Some("sh"), vec!["-c", "until false; do exec browse mcp; done"], "browse"),
            (Some("sh"), vec!["-c", "{ browse mcp; }"], "browse"),
            (Some("sh"), vec!["-c", "! browse mcp"], "browse"),
            // Package runners fetching the Browse CLI package, and `exec` runners running its program.
            (Some("bunx"), vec!["opencode-browse", "mcp"], "opencode-browse"),
            (Some("pnpx"), vec!["opencode-browse@1.2.0", "mcp"], "opencode-browse"),
            (Some("uvx"), vec!["--from", "opencode-browse==1.2", "browse", "mcp"], "opencode-browse"),
            (Some("pnpm"), vec!["dlx", "opencode-browse", "mcp"], "opencode-browse"),
            (Some("yarn"), vec!["dlx", "-q", "--package=opencode-browse", "browse", "mcp"], "opencode-browse"),
            (Some("npx"), vec!["--no-install", "-p", "opencode-browse", "--", "browse", "mcp"], "opencode-browse"),
            (
                Some("npm"),
                vec!["exec", "--yes", "--package", "opencode-browse", "--", "browse", "mcp"],
                "opencode-browse",
            ),
            (Some("pnpm"), vec!["exec", "browse", "mcp"], "browse"),
            (Some("yarn"), vec!["exec", "opencode-browse", "mcp"], "opencode-browse"),
            (Some("bash"), vec!["-lc", "sh -c 'npx -y opencode-browse mcp'"], "opencode-browse"),
            // An `args` list read without its command (Codex per-field `-c` overrides).
            (None, vec!["browse", "mcp"], "browse"),
            (None, vec!["-c", "browse mcp"], "browse"),
            (None, vec!["-NoProfile", "-Exec", "Bypass", "-Command", "browse mcp"], "browse"),
            (None, vec!["-c", "if true; then browse mcp; fi"], "browse"),
            (None, vec!["-c", "command browse mcp"], "browse"),
            (None, vec!["-y", "opencode-browse@1.2.0", "mcp"], "opencode-browse"),
            (None, vec!["dlx", "opencode-browse", "mcp"], "opencode-browse"),
            // `env -S` strings: split into words ahead of later arguments, `env` options among them.
            (Some("env"), vec!["-Sbrowse mcp"], "browse"),
            (Some("env"), vec!["--split-string", "browse mcp --tools navigate"], "browse"),
            (Some("env"), vec!["-S", "browse", "mcp"], "browse"),
            (Some("env"), vec!["-S", "-i BROWSE_HOME=/tmp/b /usr/local/bin/browse mcp"], "browse"),
            (Some("env"), vec!["-S", "sh -c 'exec browse mcp'"], "browse"),
            (Some("env"), vec!["-uSHELL", "browse", "mcp"], "browse"),
            (Some("env"), vec!["-iu", "HOME", "browse", "mcp"], "browse"),
            // POSIX `-c` within any cluster, never `-C` (noclobber).
            (Some("bash"), vec!["-xeuc", "browse mcp"], "browse"),
            (Some("bash"), vec!["-ec", "browse mcp"], "browse"),
            (Some("bash"), vec!["-C", "-c", "browse mcp"], "browse"),
            (Some("bash"), vec!["-rcfile", "/tmp/rc", "-c", "browse mcp"], "browse"),
            (Some("bash"), vec!["-euo", "pipefail", "-c", "browse mcp"], "browse"),
            (Some("env"), vec!["-P", "/usr/local/bin", "browse", "mcp"], "browse"),
            (Some("sh"), vec!["-c", "-e", "browse mcp"], "browse"),
            (None, vec!["-c", "-eu", "--", "browse mcp"], "browse"),
            (Some("sh"), vec!["-c", "exec -a web-tools browse mcp"], "browse"),
            (None, vec!["-ilc", "browse mcp"], "browse"),
            // Leading redirections, also right after `exec`/`command`/`nohup` and with `&` in them.
            (Some("sh"), vec!["-c", ">/dev/null 2>&1 exec browse mcp"], "browse"),
            (Some("sh"), vec!["-c", "exec </dev/null &>/dev/null nohup browse mcp"], "browse"),
            (Some("sh"), vec!["-c", "true && command 2>&1 browse mcp"], "browse"),
        ]
        .into_iter()
        .chain(WRAPPED_BROWSE.into_iter().flat_map(|(_, command, args)| {
            // Each wrapped form, with its command and as an `args` field read alone.
            [(Some(command), args.to_vec(), "browse"), (None, args.to_vec(), "browse")]
        })) {
            assert_eq!(
                classify_mcp_server("tools", command, &owned(&args)),
                Some((CompetingServerKind::Browser, label)),
                "{command:?} {args:?} runs the Browse CLI"
            );
        }

        for (name, command, args) in [
            ("helper", Some("python3"), vec!["/repo/browse/helper.py"]),
            ("notes", Some("node"), vec!["server.js", "--mode", "browse"]),
            ("echo", Some("bash"), vec!["-lc", "echo browse mcp"]),
            ("helper", Some("sh"), vec!["-c", "python3 /repo/browse/helper.py"]),
            ("server", Some("/opt/browse/bin/server"), vec!["mcp"]),
            ("other", Some("browse-helper"), vec!["mcp"]),
            ("other", Some("browsers"), vec!["mcp"]),
            ("helper", None, vec!["/repo/browse/helper.py", "mcp"]),
            ("notes", None, vec!["--mode", "browse"]),
            // `opencode-browse` counts only where it is run, never as a path segment or argument.
            ("helper", Some("python3"), vec!["/repo/opencode-browse/helper.py"]),
            ("notes", Some("node"), vec!["server.js", "--mode", "opencode-browse"]),
            ("helper", Some("npx"), vec!["tsx", "/repo/opencode-browse/helper.ts"]),
            ("helper", None, vec!["/repo/opencode-browse/helper.py", "mcp"]),
            // `command -v`/`-V` only asks where a program is.
            ("lookup", Some("sh"), vec!["-c", "command -v browse"]),
            ("lookup", Some("bash"), vec!["-lc", "command -V browse mcp"]),
            ("lookup", None, vec!["-c", "command -v browse"]),
            // A package runner fetching an unrelated package, even one shipping a `browse` program.
            ("other", Some("npx"), vec!["-y", "browse", "mcp"]),
            ("other", Some("npx"), vec!["-y", "opencode-browse-helper", "mcp"]),
            ("other", Some("pnpm"), vec!["dlx", "--package=browse-tools", "browse", "mcp"]),
            // The server name alone never makes a Browse server, URL-only servers included.
            ("browse", Some("node"), vec!["server.js"]),
            ("browse", None, vec![]),
            ("opencode-browse", Some("node"), vec!["server.js"]),
            ("opencode-browse", None, vec![]),
            // `env -u` takes a name, `env -S` runs no `;`-separated commands, and a redirection
            // leads to whatever program follows it.
            ("unset", Some("env"), vec!["-u", "browse", "node", "server.js"]),
            ("split", Some("env"), vec!["-S", "echo ok; browse mcp"]),
            ("echo", Some("sh"), vec!["-c", "2>/dev/null echo browse mcp"]),
            // With the program unknown, neither a long single-dash word nor PowerShell's
            // `-Exec`(utionPolicy) takes a script.
            ("notes", None, vec!["-description", "browse mcp tools"]),
            ("policy", None, vec!["-Exec", "browse mcp"]),
        ]
        .into_iter()
        .chain(
            WRAPPED_LOOKALIKES
                .into_iter()
                .flat_map(|(name, command, args)| [(name, Some(command), args.to_vec()), (name, None, args.to_vec())]),
        ) {
            assert_eq!(classify_mcp_server(name, command, &owned(&args)), None, "{name} {command:?} {args:?}");
        }

        // Wrapper scripts and `env -S` strings are followed only so deep, so a runaway nesting
        // cannot exhaust the stack.
        let nested = format!("{}browse mcp", "sh -c ".repeat(10_000));
        assert_eq!(classify_mcp_server("deep", Some("sh"), &owned(&["-c", &nested])), None);
        let nested = format!("{}browse mcp", "env -S ".repeat(10_000));
        assert_eq!(classify_mcp_server("deep", Some("env"), &owned(&["-S", &nested])), None);
        assert_eq!(classify_mcp_server("deep", None, &owned(&["-S", &nested])), None);
    }

    #[test]
    fn browse_cli_configs_leave_one_callable_browser_control_on_every_harness() {
        let mac = mac_machine(true);
        let ready = EngineReadiness::all_ready();
        let cf_native = settings(CapabilityMode::ConsensFlow, CapabilityMode::Native);
        let native = settings(CapabilityMode::Native, CapabilityMode::Native);
        let browse_names = |scan: &HarnessConfigScan| -> Vec<String> {
            scan.competing_servers
                .iter()
                .filter(|s| {
                    BROWSE_EXECUTABLES.contains(&s.classifier.as_str())
                        && s.kind == CompetingServerKind::Browser
                        && s.is_personal
                })
                .map(|s| s.name.clone())
                .collect()
        };
        // Every config also holds the wrapped Browse forms and their look-alikes (`T-1707` #2).
        let with_wrapped = |names: &[&'static str]| {
            let mut names: Vec<&str> = names.iter().copied().chain(WRAPPED_BROWSE.map(|(name, ..)| name)).collect();
            names.sort_unstable();
            names
        };
        let with_wrapped_json = |mut config: Value| {
            for (name, command, args) in WRAPPED_BROWSE.into_iter().chain(WRAPPED_LOOKALIKES) {
                config["mcpServers"][name] = serde_json::json!({ "command": command, "args": args });
            }
            config
        };
        let lookalikes = WRAPPED_LOOKALIKES.map(|(name, ..)| name);

        // 1. Codex `config.toml` (Browse 0.4.0 installer shape plus path, `.exe` and `env` variants).
        let tmp = tempfile::tempdir().unwrap();
        let codex_home = tmp.path().join(".codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        let codex_config = r#"
[mcp_servers.my-web]
command = "browse"
args = ["mcp"]

[mcp_servers.tools]
command = '/usr/local/bin/browse'
args = ["mcp", "--tools", "navigate,click,screenshot"]

[mcp_servers.win_tools]
command = 'C:\Tools\browse.exe'
args = ["mcp", "--tools=navigate"]

[mcp_servers.wrapped]
command = "/usr/bin/env"
args = ["BROWSE_HOME=/tmp/browse-home", "browse", "mcp"]

[mcp_servers.helper]
command = "python3"
args = ["/repo/browse/helper.py"]

[mcp_servers.builtin]
command = "sh"
args = ["-c", "command browse mcp"]

[mcp_servers.looped]
command = "sh"
args = ["-c", "if true; then browse mcp; fi"]

[mcp_servers.fetched]
command = "npx"
args = ["-y", "opencode-browse", "mcp"]

[mcp_servers.lookup]
command = "sh"
args = ["-c", "command -v browse"]

[mcp_servers.oc_helper]
command = "python3"
args = ["/repo/opencode-browse/helper.py"]

[mcp_servers.opencode-browse]
url = "https://example.test/mcp"
"#
        .to_owned()
            + &codex_tables(&WRAPPED_BROWSE, "")
            + &codex_tables(&WRAPPED_LOOKALIKES, "");
        std::fs::write(codex_home.join("config.toml"), &codex_config).unwrap();
        let env = HostEnv::empty(tmp.path()).with_windows(false);
        let codex = scan_harness_config("codex", &env, None);
        let codex_browse = with_wrapped(&["builtin", "fetched", "looped", "my-web", "tools", "win_tools", "wrapped"]);
        assert_eq!(browse_names(&codex), codex_browse);
        assert_eq!(codex.competing_servers.len(), codex_browse.len());
        assert_eq!(codex.unclassified_server_count, 4 + lookalikes.len());

        let codex_cf = plan_harness_capabilities("codex", cf_native, &codex, &mac, &ready, None);
        assert_eq!(codex_cf.launch.browser_effective, HarnessEffectiveIntegration::ConsensFlow);
        assert_eq!(codex_cf.browser_row.state, HarnessCapabilityState::Enabled);
        for name in &codex_browse {
            let disable = format!("mcp_servers.{name}.enabled=false");
            assert!(codex_cf.launch.codex.config_overrides.contains(&disable), "{disable} missing");
        }
        for name in ["helper", "lookup", "oc_helper", "opencode-browse"].into_iter().chain(lookalikes) {
            assert!(!codex_cf.launch.codex.config_overrides.iter().any(|o| o.contains(name)), "{name} suppressed");
        }

        let codex_native = plan_harness_capabilities("codex", native, &codex, &mac, &ready, None);
        assert_eq!(codex_native.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert!(codex_native.launch.codex.config_overrides.is_empty());
        assert_eq!(std::fs::read_to_string(codex_home.join("config.toml")).unwrap(), codex_config);

        // 2. Claude Code `~/.claude.json`, user and local (project) scope.
        let proj = tmp.path().join("work/demo");
        let claude_json = with_wrapped_json(serde_json::json!({
            "mcpServers": {
                "my-web": { "type": "stdio", "command": "browse", "args": ["mcp"], "env": {} },
                "custom": { "command": r"C:\Tools\browse.exe", "args": ["mcp", "--tools=navigate,click"] },
                "github": { "command": "npx", "args": ["github-mcp"] },
                "builtin": { "command": "sh", "args": ["-c", "command -p -- /usr/local/bin/browse mcp"] },
                "looped": { "command": "sh", "args": ["-c", "while true; do browse mcp; done"] },
                "fetched": { "command": "bunx", "args": ["opencode-browse", "mcp"] },
                "lookup": { "command": "sh", "args": ["-c", "command -v browse"] },
                "oc_helper": { "command": "python3", "args": ["/repo/opencode-browse/helper.py"] },
                "opencode-browse": { "type": "http", "url": "https://example.test/mcp" }
            },
            "projects": {
                proj.to_string_lossy().as_ref(): {
                    "mcpServers": {
                        "tools": { "command": "/usr/local/bin/browse", "args": ["mcp", "--tools", "navigate"] }
                    }
                }
            }
        }))
        .to_string();
        std::fs::write(tmp.path().join(".claude.json"), &claude_json).unwrap();
        let claude = scan_harness_config("claude", &env, Some(&proj));
        let claude_browse = with_wrapped(&["builtin", "custom", "fetched", "looped", "my-web", "tools"]);
        assert_eq!(browse_names(&claude), claude_browse);
        assert_eq!(claude.competing_servers.len(), claude_browse.len());
        assert_eq!(claude.unclassified_server_count, 4 + lookalikes.len());

        let claude_cf = plan_harness_capabilities("claude", cf_native, &claude, &mac, &ready, None);
        assert_eq!(claude_cf.launch.browser_effective, HarnessEffectiveIntegration::ConsensFlow);
        assert!(claude_cf.launch.claude.no_chrome);
        for name in &claude_browse {
            assert!(claude_cf.launch.claude.denied_mcp_servers.contains(&(*name).to_owned()), "{name} not denied");
            assert!(claude_cf.launch.claude.permissions_deny.contains(&format!("mcp__{name}__*")));
        }
        for name in ["github", "lookup", "oc_helper", "opencode-browse"].into_iter().chain(lookalikes) {
            assert!(!claude_cf.launch.claude.denied_mcp_servers.contains(&name.to_owned()), "{name} denied");
            assert!(!claude_cf.launch.claude.permissions_deny.iter().any(|p| p.contains(name)), "{name} denied");
        }

        let claude_native = plan_harness_capabilities("claude", native, &claude, &mac, &ready, None);
        assert!(!claude_native.launch.claude.no_chrome);
        assert!(claude_native.launch.claude.denied_mcp_servers.is_empty());
        assert!(claude_native.launch.claude.permissions_deny.is_empty());
        assert_eq!(std::fs::read_to_string(tmp.path().join(".claude.json")).unwrap(), claude_json);

        // 3. Pi `mcp.json`: Browse is excluded from the tool list; `--mode browse` stays unclassified.
        let pi_dir = tmp.path().join(".pi/agent");
        std::fs::create_dir_all(&pi_dir).unwrap();
        std::fs::write(
            pi_dir.join("mcp.json"),
            with_wrapped_json(serde_json::json!({
                "mcpServers": {
                    "tools": { "command": "browse", "args": ["mcp", "--tools", "navigate,click"] },
                    "notes": { "command": "node", "args": ["server.js", "--mode", "browse"] },
                    "braced": { "command": "sh", "args": ["-c", "{ browse mcp; }"] },
                    "fetched": { "command": "pnpm", "args": ["dlx", "opencode-browse", "mcp"] },
                    "lookup": { "command": "sh", "args": ["-c", "command -v browse"] },
                    "oc_notes": { "command": "node", "args": ["server.js", "--mode", "opencode-browse"] },
                    "opencode-browse": { "url": "https://example.test/mcp" }
                }
            }))
            .to_string(),
        )
        .unwrap();
        let pi = scan_harness_config("pi", &env, None);
        let pi_browse = with_wrapped(&["braced", "fetched", "tools"]);
        assert_eq!(browse_names(&pi), pi_browse);
        assert_eq!(pi.competing_servers.len(), pi_browse.len());
        assert_eq!(pi.unclassified_server_count, 4 + lookalikes.len());

        let pi_cf = plan_harness_capabilities("pi", cf_native, &pi, &mac, &ready, None);
        assert_eq!(pi_cf.launch.browser_effective, HarnessEffectiveIntegration::ConsensFlow);
        let pi_excluded: Vec<String> = pi_browse.iter().map(|name| format!("mcp__{name}__*")).collect();
        assert_eq!(pi_cf.launch.pi.exclude_tools, pi_excluded);
        assert_eq!(pi_cf.browser_row.state, HarnessCapabilityState::Unverified);
        let pi_native = plan_harness_capabilities("pi", native, &pi, &mac, &ready, None);
        assert_eq!(pi_native.browser_row.effective_integration, HarnessEffectiveIntegration::Native);
        assert!(pi_native.launch.pi.exclude_tools.is_empty());

        // 4. Antigravity, Muse Code and Devin cannot switch a personal server off per launch, so a
        //    wrapped Browse server keeps them Native with no ConsensFlow browser at all.
        for (harness, config) in [
            ("agy", ".gemini/antigravity/mcp_config.json"),
            ("muse", ".muse/settings.json"),
            ("devin", ".devin/config.json"),
        ] {
            let path = tmp.path().join(config);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            // Devin would import Claude Code's servers, those above, too.
            let own = serde_json::json!({
                "read_config_from": { "claude": false },
                "mcpServers": { "my-web": { "command": "sh", "args": ["-c", "browse mcp"] } }
            });
            std::fs::write(&path, own.to_string()).unwrap();
            let scan = scan_harness_config(harness, &env, None);
            assert_eq!(browse_names(&scan), ["my-web"], "{harness}");
            let plan = plan_harness_capabilities(harness, cf_native, &scan, &mac, &ready, None);
            assert_eq!(plan.browser_row.reason, "personalServerNotDisableable", "{harness}");
            assert_eq!(plan.launch.browser_effective, HarnessEffectiveIntegration::Native, "{harness}");
            assert!(!plan.launch.agy.deny_browser_subagent && !plan.launch.muse.disable_experimental_cua);
        }
    }

    #[test]
    fn member_custom_args_running_the_browse_cli_fall_back_to_native() {
        let mac = mac_machine(true);
        let engine = EngineReadiness::all_ready();
        let cf_native = settings(CapabilityMode::ConsensFlow, CapabilityMode::Native);
        let plan_for = |harness: &str, scan: &HarnessConfigScan, args: &[String]| {
            plan_member_launch_capabilities(harness, cf_native, scan, args, None, &mac, &engine, None)
        };
        let assert_native_without_directives = |harness: &str, plan: &HarnessCapabilityPlan, args: &[String]| {
            assert_eq!(plan.launch.browser_effective, HarnessEffectiveIntegration::Native, "{harness} {args:?}");
            assert_eq!(plan.browser_row.reason, "memberCustomArgsConflict", "{harness} {args:?}");
            let launch = &plan.launch;
            assert!(launch.codex.config_overrides.is_empty(), "{harness} {args:?}");
            assert!(launch.claude.denied_mcp_servers.is_empty() && !launch.claude.no_chrome);
            assert!(launch.pi.exclude_tools.is_empty());
            assert!(!launch.agy.deny_browser_subagent && !launch.muse.disable_experimental_cua);
        };

        let browse_args = [
            ("codex", vec!["-c", r#"mcp_servers.x={command="sh",args=["-c","command browse mcp"]}"#]),
            (
                "codex",
                vec!["-c", r#"mcp_servers.x={command="sh",args=["-c","command -p -- /usr/local/bin/browse mcp"]}"#],
            ),
            ("codex", vec!["-c", r#"mcp_servers.x={command="sh",args=["-c","if true; then browse mcp; fi"]}"#]),
            ("codex", vec!["-c", r#"mcp_servers.x={command="sh",args=["-c","while true; do browse mcp; done"]}"#]),
            ("codex", vec!["-c", r#"mcp_servers.x={command="sh",args=["-c","{ browse mcp; }"]}"#]),
            ("codex", vec!["-c", r#"mcp_servers.x={command="npx",args=["-y","opencode-browse@1.2.0","mcp"]}"#]),
            ("codex", vec!["-c", r#"mcp_servers.x={command="bunx",args=["opencode-browse","mcp"]}"#]),
            ("codex", vec!["-c", r#"mcp_servers.x={command="pnpm",args=["dlx","opencode-browse","mcp"]}"#]),
            ("codex", vec!["-c", r#"mcp_servers.x.args=["-c","if true; then browse mcp; fi"]"#]),
            (
                "claude",
                vec!["--mcp-config", r#"{"mcpServers":{"x":{"command":"sh","args":["-c","command browse mcp"]}}}"#],
            ),
            (
                "claude",
                vec![
                    "--mcp-config",
                    r#"{"mcpServers":{"x":{"command":"sh","args":["-c","if true; then browse mcp; fi"]}}}"#,
                ],
            ),
            (
                "claude",
                vec!["--mcp-config", r#"{"mcpServers":{"x":{"command":"npx","args":["-y","opencode-browse","mcp"]}}}"#],
            ),
            ("pi", vec!["--mcp-config", r#"{"mcpServers":{"x":{"command":"sh","args":["-c","{ browse mcp; }"]}}}"#]),
            (
                "pi",
                vec![
                    "--mcp-config",
                    r#"{"mcpServers":{"x":{"command":"pnpm","args":["dlx","opencode-browse","mcp"]}}}"#,
                ],
            ),
            ("codex", vec!["-c", r#"mcp_servers.my-web.command="browse""#, "-c", r#"mcp_servers.my-web.args=["mcp"]"#]),
            (
                "codex",
                vec!["-c", r#"mcp_servers.tools={command='C:\Tools\browse.exe',args=["mcp","--tools=navigate"]}"#],
            ),
            ("codex", vec!["--config=mcp_servers.my-web.command=browse"]),
            ("codex", vec![r#"-cmcp_servers.wrapped={command="sh",args=["-c","browse mcp"]}"#]),
            ("codex", vec![r#"-cmcp_servers.wrapped={command="env",args=["BROWSE_HOME=/tmp/b","browse","mcp"]}"#]),
            ("codex", vec![r#"-cmcp_servers.wrapped={command="cmd",args=["/c","browse.cmd","mcp"]}"#]),
            (
                "codex",
                vec![
                    r#"-cmcp_servers.wrapped={command="powershell",args=["-NoProfile","-Exec","Bypass","-Command","browse mcp"]}"#,
                ],
            ),
            (
                "claude",
                vec![
                    "--mcp-config",
                    r#"{"mcpServers":{"tools":{"command":"/usr/local/bin/browse","args":["mcp","--tools","navigate"]}}}"#,
                ],
            ),
            (
                "pi",
                vec![
                    "--mcp-config",
                    r#"{"mcpServers":{"my-web":{"command":"bash","args":["-lc","exec browse mcp"]}}}"#,
                ],
            ),
            (
                "muse",
                vec![
                    "-c",
                    r#"mcpServers.my-web={"command":"pwsh","args":["-NoProfile","-Command","browse mcp --tools=navigate"]}"#,
                ],
            ),
            ("muse", vec!["-c", r#"mcp_servers.my-web={command="browse",args=["mcp"]}"#]),
            ("devin", vec!["--mcp-config", r#"{"mcpServers":{"tools":{"command":"opencode-browse","args":["mcp"]}}}"#]),
            (
                "agy",
                vec!["--mcp-config", r#"{"mcpServers":{"tools":{"command":"C:/Tools/browse.bat","args":["mcp"]}}}"#],
            ),
        ];
        for (harness, args) in browse_args {
            let args = owned(&args);
            let scan = HarnessConfigScan::empty(harness);
            assert_eq!(
                plan_for(harness, &scan, &[]).launch.browser_effective,
                HarnessEffectiveIntegration::ConsensFlow,
                "{harness} follows ConsensFlow without custom args"
            );
            assert_native_without_directives(harness, &plan_for(harness, &scan, &args), &args);
        }

        // The wrapped Browse forms (`T-1707` #2) as a Codex inline table and `args` field alone, and
        // as a Claude and Pi `--mcp-config`, fall back to Native; their look-alikes keep ConsensFlow.
        let wrapped_member_args = |command: &str, args: &[&str]| {
            let (command, args) = (serde_json::json!(command), serde_json::json!(args));
            let mcp_config = serde_json::json!({ "mcpServers": { "x": { "command": command, "args": args } } });
            [
                ("codex", owned(&["-c", &format!("mcp_servers.x={{command={command},args={args}}}")])),
                ("codex", owned(&["-c", &format!("mcp_servers.x.args={args}")])),
                ("claude", owned(&["--mcp-config", &mcp_config.to_string()])),
                ("pi", owned(&["--mcp-config", &mcp_config.to_string()])),
            ]
        };
        for (_, command, args) in WRAPPED_BROWSE {
            for (harness, args) in wrapped_member_args(command, args) {
                assert_native_without_directives(
                    harness,
                    &plan_for(harness, &HarnessConfigScan::empty(harness), &args),
                    &args,
                );
            }
        }
        for (_, command, args) in WRAPPED_LOOKALIKES {
            for (harness, args) in wrapped_member_args(command, args) {
                let plan = plan_for(harness, &HarnessConfigScan::empty(harness), &args);
                assert_eq!(
                    plan.launch.browser_effective,
                    HarnessEffectiveIntegration::ConsensFlow,
                    "{harness} {args:?}"
                );
                assert_ne!(plan.browser_row.reason, "memberCustomArgsConflict", "{harness} {args:?}");
            }
        }

        // Unrelated commands that only mention `browse` keep ConsensFlow: `command -v` only asks
        // where Browse is, and `opencode-browse` never counts as a path segment, plain argument or
        // URL-only server name.
        for (harness, args) in [
            ("codex", vec![r#"-cmcp_servers.helper={command="python3",args=["/repo/browse/helper.py"]}"#]),
            ("codex", vec![r#"-cmcp_servers.notes={command="node",args=["server.js","--mode","browse"]}"#]),
            ("codex", vec![r#"-cmcp_servers.notes={command="bash",args=["-lc","echo browse mcp"]}"#]),
            (
                "claude",
                vec![
                    "--mcp-config",
                    r#"{"mcpServers":{"helper":{"command":"python3","args":["/repo/browse/helper.py"]}}}"#,
                ],
            ),
            ("codex", vec!["-c", r#"mcp_servers.x={command="sh",args=["-c","command -v browse"]}"#]),
            ("codex", vec!["-c", r#"mcp_servers.x={command="python3",args=["/repo/opencode-browse/helper.py"]}"#]),
            ("codex", vec!["-c", r#"mcp_servers.x={command="node",args=["server.js","--mode","opencode-browse"]}"#]),
            ("codex", vec!["-c", r#"mcp_servers.opencode-browse={url="https://example.test/mcp"}"#]),
            (
                "claude",
                vec!["--mcp-config", r#"{"mcpServers":{"x":{"command":"sh","args":["-c","command -v browse"]}}}"#],
            ),
            (
                "claude",
                vec![
                    "--mcp-config",
                    r#"{"mcpServers":{"x":{"command":"python3","args":["/repo/opencode-browse/helper.py"]}}}"#,
                ],
            ),
            (
                "claude",
                vec!["--mcp-config", r#"{"mcpServers":{"opencode-browse":{"url":"https://example.test/mcp"}}}"#],
            ),
            (
                "pi",
                vec![
                    "--mcp-config",
                    r#"{"mcpServers":{"x":{"command":"node","args":["server.js","--mode","opencode-browse"]}}}"#,
                ],
            ),
            ("pi", vec!["--mcp-config", r#"{"mcpServers":{"opencode-browse":{"url":"https://example.test/mcp"}}}"#]),
        ] {
            let args = owned(&args);
            let plan = plan_for(harness, &HarnessConfigScan::empty(harness), &args);
            assert_eq!(plan.launch.browser_effective, HarnessEffectiveIntegration::ConsensFlow, "{harness} {args:?}");
            assert_ne!(plan.browser_row.reason, "memberCustomArgsConflict", "{harness} {args:?}");
        }

        // Re-enabling a disabled Browse server from `config.toml` conflicts, field by field: the
        // wrapped server's `args` alone carry the Browse script, and replacing `command` drops it.
        let tmp = tempfile::tempdir().unwrap();
        let codex_home = tmp.path().join(".codex");
        std::fs::create_dir_all(&codex_home).unwrap();
        std::fs::write(
            codex_home.join("config.toml"),
            r#"
[mcp_servers.my-web]
command = "browse"
args = ["mcp"]
enabled = false

[mcp_servers.wrapped]
command = "sh"
args = ["-c", "browse mcp"]
enabled = false
"#
            .to_owned()
                + &codex_tables(&WRAPPED_BROWSE, "enabled = false\n"),
        )
        .unwrap();
        let codex = scan_harness_config("codex", &HostEnv::empty(tmp.path()).with_windows(false), None);
        assert!(codex.competing_servers.is_empty());
        let reenabled = WRAPPED_BROWSE.map(|(name, ..)| vec![format!("-cmcp_servers.{name}.enabled=true")]);
        for args in [
            vec!["-c".to_owned(), "mcp_servers.my-web.enabled=true".to_owned()],
            vec!["-cmcp_servers.wrapped.enabled=true".to_owned()],
        ]
        .into_iter()
        .chain(reenabled)
        {
            assert_native_without_directives("codex", &plan_for("codex", &codex, &args), &args);
        }
        let replaced = owned(&["-c", r#"mcp_servers={my-web={enabled=true,command="github-mcp"}}"#]);
        assert_eq!(
            plan_for("codex", &codex, &replaced).launch.browser_effective,
            HarnessEffectiveIntegration::ConsensFlow
        );
    }
}
