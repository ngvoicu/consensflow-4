//! Swappable host-private Playwright library engine (`BCU-08`, `m-4556`).
//!
//! Zero dependency on personal Chrome profiles or user Playwright browser extensions:
//! - Locates Node.js, CF4-provisioned Playwright library, and CF4-managed Chromium via read-only
//!   filesystem checks (`probe_in_env`: zero network, zero OS prompts, zero tab inspection,
//!   rejecting zero-byte/non-file executables).
//! - Runs a real disposable `init` + `close` round-trip during `self_test_in_env` (bounded 5s
//!   timeout + verified teardown) and computes a SHA-256 `runtime_fingerprint_in_env` over
//!   Node, Playwright, Chromium, and the embedded adapter script.
//! - Materializes the embedded `assets/browser-adapter.mjs` atomically (`0600` on Unix) inside
//!   `<browser_root>/runtime/`.
//! - Speaks strictly line-delimited JSON-RPC over private stdin/stdout pipes with non-blocking
//!   out-of-band cancellation (`try_lock` on stdin!) and verified process-tree teardown.
//! - Launches `BrowserLaunchMode::ManualOnly` directly on the managed Chromium executable with
//!   ZERO Playwright driver, ZERO debugging pipes/ports, ZERO automation/capture flags, and
//!   discarded stdio (`Stdio::null()`).

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, UNIX_EPOCH};

use cf_base::env::Env;
use cf_proto::{
    BrowserAction, BrowserActionResult, BrowserDiagnosticKind, BrowserDiagnosticResult, BrowserFailureDiagnostics,
    BrowserTarget,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::process::{
    check_tracked_child_clean_exit, ensure_private_dir, resolve_browser_root, spawn_tracked, stop_tracked_child,
    write_private_file_atomic, OwnedProcessKind, SpawnStdio, TrackedChild, TrackedSpawn,
};
use super::sanitize::{sanitize_action_result, sanitize_diagnostic_result, sanitize_error_message, sanitize_text};
use super::{
    BrowserEngine, BrowserEngineError, BrowserEngineProbe, BrowserLaunchMode, BrowserLaunchRequest,
    BrowserShutdownState, CleanExitStatus, OwnedBrowserSession,
};

/// Host-private Playwright JSON-RPC adapter script embedded directly in `cf-host`.
pub const ADAPTER_SCRIPT_SOURCE: &str = include_str!("../../assets/browser-adapter.mjs");

/// Engine name reported in [`BrowserEngineProbe::engine_name`].
pub const ENGINE_NAME: &str = "playwright-library";

/// Default startup timeout for the private JSON-RPC adapter `init` handshake.
const INIT_TIMEOUT: Duration = Duration::from_secs(20);
/// Bounded timeout for `self_test_in_env` disposable `init` + `close` verification.
const SELF_TEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Default per-action timeout for `perform`.
const PERFORM_TIMEOUT: Duration = Duration::from_secs(35);
/// Default per-diagnostic timeout for `diagnose`.
const DIAGNOSE_TIMEOUT: Duration = Duration::from_secs(45);
/// Maximum length of a single JSON-RPC response line from the adapter (4 MiB).
const MAX_RPC_LINE_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum stderr bytes buffered privately from an adapter child.
const MAX_STDERR_BYTES: usize = 2048;

/// Optional overrides for [`PlaywrightLibraryEngine`], enabling deterministic offline testing
/// without mutating process environment variables or downloading browsers.
#[derive(Debug, Clone, Default)]
pub struct PlaywrightEngineConfig {
    pub env_override: Option<Env>,
    pub browser_root_override: Option<PathBuf>,
    pub node_override: Option<PathBuf>,
    pub adapter_script_override: Option<PathBuf>,
    pub executable_override: Option<PathBuf>,
    pub playwright_module_override: Option<PathBuf>,
    pub allow_no_sandbox: bool,
}

/// Discovered local host-private runtime artifacts (strictly read-only, zero network/subprocesses).
#[derive(Debug, Clone)]
pub(crate) struct DiscoveredRuntime {
    pub browser_root: PathBuf,
    pub node_bin: Option<PathBuf>,
    pub adapter_script_override: Option<PathBuf>,
    pub playwright_module: Option<PathBuf>,
    pub browser_executable: Option<PathBuf>,
    pub browser_version: Option<String>,
}

/// Returns `true` iff `path` is an existing regular file with non-zero byte length.
fn is_nonempty_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| meta.is_file() && meta.len() > 0)
}

/// Returns `true` iff `path` is an existing non-empty executable file (verifying Unix execute bits
/// `mode & 0o111 != 0` so non-executable binaries fail `probe_in_env` and invalidate cached `Working`).
fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = std::fs::metadata(path) else {
        return false;
    };
    if !meta.is_file() || meta.len() == 0 {
        return false;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        (meta.permissions().mode() & 0o111) != 0
    }
    #[cfg(not(unix))]
    {
        true
    }
}

/// Swappable host-private Playwright library adapter (`BCU-08`, `m-4556`).
#[derive(Debug, Default)]
pub struct PlaywrightLibraryEngine {
    config: PlaywrightEngineConfig,
}

impl PlaywrightLibraryEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_config(config: PlaywrightEngineConfig) -> Self {
        Self { config }
    }

    /// Discovers local Node.js, CF4-provisioned Playwright library, and CF4-managed Chromium
    /// executable strictly via read-only `env` + filesystem checks (zero network, zero OS prompts,
    /// zero personal Chrome profiles, zero Playwright extension tokens, rejecting zero-byte files).
    pub(crate) fn discover(&self, env: &Env) -> DiscoveredRuntime {
        let browser_root = resolve_browser_root(env, self.config.browser_root_override.as_deref());

        let node_bin = self
            .config
            .node_override
            .clone()
            .filter(|p| is_executable_file(p))
            .or_else(|| env.path("CF4_BROWSER_NODE").filter(|p| is_executable_file(p)))
            .or_else(|| crate::found::program(env, "node").filter(|p| is_executable_file(p)));

        let adapter_script_override = self
            .config
            .adapter_script_override
            .clone()
            .filter(|p| is_nonempty_file(p))
            .or_else(|| env.path("CF4_BROWSER_ADAPTER_SCRIPT").filter(|p| is_nonempty_file(p)));

        let playwright_module = self
            .config
            .playwright_module_override
            .clone()
            .filter(|p| is_nonempty_file(p))
            .or_else(|| env.path("CF4_PLAYWRIGHT_MODULE").filter(|p| is_nonempty_file(p)))
            .or_else(|| find_playwright_module(&browser_root, env));

        let (browser_executable, browser_version) =
            find_managed_chromium(self.config.executable_override.as_deref(), &browser_root, env);

        DiscoveredRuntime {
            browser_root,
            node_bin,
            adapter_script_override,
            playwright_module,
            browser_executable,
            browser_version,
        }
    }

    fn effective_allow_no_sandbox(&self, env: &Env) -> bool {
        self.config.allow_no_sandbox
            || env.text("CF4_BROWSER_ALLOW_NO_SANDBOX").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    }
}

impl BrowserEngine for PlaywrightLibraryEngine {
    fn probe(&self) -> BrowserEngineProbe {
        let env = self.config.env_override.clone().unwrap_or_else(Env::from_process);
        self.probe_in_env(&env)
    }

    fn probe_in_env(&self, env: &Env) -> BrowserEngineProbe {
        let rt = self.discover(env);
        let runtime_dir = rt.browser_root.join("runtime");

        let Some(_node) = rt.node_bin else {
            return BrowserEngineProbe {
                available: false,
                engine_name: ENGINE_NAME.to_owned(),
                browser_version: rt.browser_version,
                detail: Some(format!(
                    "Node.js (>=20) was not found on this host (or binary is empty). Install Node.js and provision the CF4 browser runtime under {}.",
                    runtime_dir.display()
                )),
            };
        };

        // When a host/test explicitly configures a custom host-private adapter script
        // (`CF4_BROWSER_ADAPTER_SCRIPT` or `adapter_script_override`), only the runner + script
        // are required for adapter availability.
        if rt.adapter_script_override.is_some() {
            return BrowserEngineProbe {
                available: true,
                engine_name: ENGINE_NAME.to_owned(),
                browser_version: rt.browser_version.or_else(|| Some("custom-adapter".to_owned())),
                detail: None,
            };
        }

        if rt.playwright_module.is_none() {
            return BrowserEngineProbe {
                available: false,
                engine_name: ENGINE_NAME.to_owned(),
                browser_version: rt.browser_version,
                detail: Some(format!(
                    "CF4-provisioned Playwright library was not found under {}. Run: npm --prefix {} install --no-save playwright-core",
                    runtime_dir.display(),
                    runtime_dir.display()
                )),
            };
        }

        if rt.browser_executable.is_none() {
            return BrowserEngineProbe {
                available: false,
                engine_name: ENGINE_NAME.to_owned(),
                browser_version: None,
                detail: Some(format!(
                    "CF4-managed Chromium binary was not found (personal Chrome is intentionally not used). Run: {} install chromium",
                    runtime_dir.join("node_modules").join(".bin").join("playwright-core").display()
                )),
            };
        }

        BrowserEngineProbe {
            available: true,
            engine_name: ENGINE_NAME.to_owned(),
            browser_version: rt.browser_version,
            detail: None,
        }
    }

    /// Runs a real disposable adapter `init` + `close` round-trip within a bounded 5s timeout and
    /// verifies clean teardown so empty, non-executable, or broken runtimes never falsely report
    /// `Working`.
    fn self_test_in_env(&self, env: &Env) -> BrowserEngineProbe {
        let probe = self.probe_in_env(env);
        if !probe.available {
            return probe;
        }
        let rt = self.discover(env);
        let Some(node_bin) = rt.node_bin else {
            return BrowserEngineProbe {
                available: false,
                engine_name: ENGINE_NAME.to_owned(),
                browser_version: probe.browser_version,
                detail: Some("Node.js runtime disappeared before self-test".to_owned()),
            };
        };
        let script_path = match rt.adapter_script_override {
            Some(custom) => custom,
            None => match materialize_adapter_script(&rt.browser_root) {
                Ok(p) => p,
                Err(err) => {
                    return BrowserEngineProbe {
                        available: false,
                        engine_name: ENGINE_NAME.to_owned(),
                        browser_version: probe.browser_version,
                        detail: Some(format!("failed to materialize browser adapter script: {err}")),
                    };
                }
            },
        };
        let launch = BrowserLaunchRequest {
            mode: BrowserLaunchMode::Disposable,
            project_slug: "self-test".to_owned(),
            session_key: format!("selftest-{}", uuid::Uuid::new_v4().simple()),
            profile_dir: None,
            url: None,
        };
        let allow_no_sandbox = self.effective_allow_no_sandbox(env);
        let session = match PipeBrowserSession::spawn_with_timeout(
            &node_bin,
            &script_path,
            rt.playwright_module.as_deref(),
            rt.browser_executable.as_deref(),
            &rt.browser_root,
            &launch,
            env,
            allow_no_sandbox,
            SELF_TEST_TIMEOUT,
        ) {
            Ok(sess) => sess,
            Err(err) => {
                return BrowserEngineProbe {
                    available: false,
                    engine_name: ENGINE_NAME.to_owned(),
                    browser_version: probe.browser_version,
                    detail: Some(sanitize_error_message(&format!("browser engine self-test failed: {err}"))),
                };
            }
        };

        match session.close(2_000) {
            Ok(BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed) => probe,
            Ok(BrowserShutdownState::CleanupPending { detail }) => BrowserEngineProbe {
                available: false,
                engine_name: ENGINE_NAME.to_owned(),
                browser_version: probe.browser_version,
                detail: Some(sanitize_error_message(&format!(
                    "browser engine self-test teardown incomplete: {detail}"
                ))),
            },
            Err(err) => BrowserEngineProbe {
                available: false,
                engine_name: ENGINE_NAME.to_owned(),
                browser_version: probe.browser_version,
                detail: Some(sanitize_error_message(&format!("browser engine self-test close failed: {err}"))),
            },
        }
    }

    /// Computes a stable SHA-256 fingerprint over resolved Node, Playwright module/version,
    /// managed Chromium binary, optional adapter override, and embedded `browser-adapter.mjs`.
    fn runtime_fingerprint_in_env(&self, env: &Env) -> String {
        let rt = self.discover(env);
        let mut hasher = Sha256::new();
        hasher.update(b"cf4-browser-rt-v1\n");
        hasher.update(b"adapter:");
        hasher.update(ADAPTER_SCRIPT_SOURCE.as_bytes());
        hasher.update(b"\n");

        hash_file_meta(&mut hasher, "node", rt.node_bin.as_deref());
        hash_file_meta(&mut hasher, "override-script", rt.adapter_script_override.as_deref());
        hash_file_meta(&mut hasher, "playwright", rt.playwright_module.as_deref());
        if let Some(pw) = rt.playwright_module.as_deref() {
            if let Some(pkg_ver) = read_adjacent_package_version(pw) {
                hasher.update(b"playwright-version:");
                hasher.update(pkg_ver.as_bytes());
                hasher.update(b"\n");
            }
        }
        hash_file_meta(&mut hasher, "chromium", rt.browser_executable.as_deref());
        if let Some(ver) = &rt.browser_version {
            hasher.update(b"chromium-version:");
            hasher.update(ver.as_bytes());
            hasher.update(b"\n");
        }

        let digest = hasher.finalize();
        let mut hex = String::with_capacity(digest.len() * 2);
        for b in digest {
            let _ = write!(&mut hex, "{b:02x}");
        }
        hex
    }

    fn start(&self, launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
        let env = self.config.env_override.clone().unwrap_or_else(Env::from_process);
        self.start_in_env(launch, &env, None)
    }

    fn start_in_env(
        &self,
        launch: BrowserLaunchRequest,
        env: &Env,
        display: Option<&str>,
    ) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
        let rt = self.discover(env);
        let allow_no_sandbox = self.effective_allow_no_sandbox(env);

        match launch.mode {
            BrowserLaunchMode::ManualOnly => {
                let executable = rt.browser_executable.ok_or_else(|| {
                    BrowserEngineError::Unavailable(
                        "CF4-managed Chromium binary is not installed on this host (personal Chrome is intentionally not used)".to_owned(),
                    )
                })?;
                let profile_dir = launch.profile_dir.ok_or_else(|| {
                    BrowserEngineError::Refused(
                        "manual sign-in requires a host-managed persistent profile directory".to_owned(),
                    )
                })?;
                let session = ManualBrowserSession::spawn(
                    &executable,
                    &profile_dir,
                    launch.url.as_deref(),
                    &rt.browser_root,
                    env,
                    display,
                    allow_no_sandbox,
                )?;
                Ok(Box::new(session))
            }
            BrowserLaunchMode::Disposable | BrowserLaunchMode::ControlledPersistent => {
                let probe = self.probe_in_env(env);
                if !probe.available {
                    return Err(BrowserEngineError::Unavailable(
                        probe.detail.unwrap_or_else(|| "Playwright library adapter is unavailable".to_owned()),
                    ));
                }
                let node_bin = rt
                    .node_bin
                    .ok_or_else(|| BrowserEngineError::Unavailable("Node.js runtime not found".to_owned()))?;
                let script_path = match rt.adapter_script_override {
                    Some(custom) => custom,
                    None => materialize_adapter_script(&rt.browser_root).map_err(|e| {
                        BrowserEngineError::Internal(format!("failed to materialize browser adapter script: {e}"))
                    })?,
                };
                let session = PipeBrowserSession::spawn_with_timeout(
                    &node_bin,
                    &script_path,
                    rt.playwright_module.as_deref(),
                    rt.browser_executable.as_deref(),
                    &rt.browser_root,
                    &launch,
                    env,
                    allow_no_sandbox,
                    INIT_TIMEOUT,
                )?;
                Ok(Box::new(session))
            }
        }
    }
}

fn hash_file_meta(hasher: &mut Sha256, label: &str, path: Option<&Path>) {
    hasher.update(label.as_bytes());
    hasher.update(b":");
    match path {
        Some(p) => {
            hasher.update(p.to_string_lossy().as_bytes());
            if let Ok(meta) = std::fs::metadata(p) {
                hasher.update(b"|len=");
                hasher.update(meta.len().to_le_bytes());
                if let Ok(mtime) =
                    meta.modified().and_then(|t| t.duration_since(UNIX_EPOCH).map_err(std::io::Error::other))
                {
                    hasher.update(b"|mtime=");
                    hasher.update(mtime.as_nanos().to_le_bytes());
                }
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt as _;
                    let exec_bits = meta.permissions().mode() & 0o111;
                    hasher.update(b"|exec=");
                    hasher.update(exec_bits.to_le_bytes());
                }
                #[cfg(not(unix))]
                {
                    hasher.update(if is_executable_file(p) { b"|exec=1" } else { b"|exec=0" });
                }
            }
        }
        None => hasher.update(b"missing"),
    }
    hasher.update(b"\n");
}

fn read_adjacent_package_version(entry_file: &Path) -> Option<String> {
    let pkg_json = entry_file.parent()?.join("package.json");
    let raw = std::fs::read_to_string(pkg_json).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    val.get("version").and_then(serde_json::Value::as_str).map(str::to_owned)
}

/// Atomically writes the embedded `browser-adapter.mjs` with `0600` permissions (Unix) inside
/// `<browser_root>/runtime/browser-adapter-<hash8>.mjs`.
pub fn materialize_adapter_script(browser_root: &Path) -> std::io::Result<PathBuf> {
    let mut hasher = Sha256::new();
    hasher.update(ADAPTER_SCRIPT_SOURCE.as_bytes());
    let digest = hasher.finalize();
    let short_hash = format!("{:02x}{:02x}{:02x}{:02x}", digest[0], digest[1], digest[2], digest[3]);
    let runtime_dir = browser_root.join("runtime");
    ensure_private_dir(&runtime_dir)?;
    let script_path = runtime_dir.join(format!("browser-adapter-{short_hash}.mjs"));
    if !script_path.is_file() {
        write_private_file_atomic(&script_path, ADAPTER_SCRIPT_SOURCE.as_bytes())?;
    }
    Ok(script_path)
}

fn find_playwright_module(browser_root: &Path, env: &Env) -> Option<PathBuf> {
    let mut roots = vec![browser_root.join("runtime")];
    if let Some(cf_home) = env.cf_home() {
        let alt = cf_home.join("runtime").join("browser");
        if !roots.contains(&alt) {
            roots.push(alt);
        }
    }
    for root in roots {
        let nm = root.join("node_modules");
        for pkg in ["playwright-core", "playwright"] {
            for entry in ["index.mjs", "index.js"] {
                let candidate = nm.join(pkg).join(entry);
                if is_nonempty_file(&candidate) {
                    return Some(candidate);
                }
            }
        }
    }
    None
}

fn find_managed_chromium(
    override_exec: Option<&Path>,
    browser_root: &Path,
    env: &Env,
) -> (Option<PathBuf>, Option<String>) {
    if let Some(path) = override_exec.filter(|p| is_executable_file(p)) {
        return (Some(path.to_path_buf()), extract_version_hint(path));
    }
    if let Some(path) = env.path("CF4_BROWSER_EXECUTABLE").filter(|p| is_executable_file(p)) {
        return (Some(path.clone()), extract_version_hint(&path));
    }

    // Search strictly CF4-managed browser dirs and Playwright browser caches (NEVER personal Chrome!).
    let mut cache_dirs = vec![browser_root.join("browsers"), browser_root.join("chromium")];
    if let Some(pw_path) = env.path("PLAYWRIGHT_BROWSERS_PATH").filter(|p| p.as_os_str() != "0") {
        cache_dirs.push(pw_path);
    }
    if let Some(home) = env.user_home() {
        if cfg!(target_os = "macos") {
            cache_dirs.push(home.join("Library").join("Caches").join("ms-playwright"));
        } else if cfg!(target_os = "linux") {
            if let Some(xdg) = env.path("XDG_CACHE_HOME") {
                cache_dirs.push(xdg.join("ms-playwright"));
            }
            cache_dirs.push(home.join(".cache").join("ms-playwright"));
        } else if cfg!(windows) {
            if let Some(local) = env.path("LOCALAPPDATA") {
                cache_dirs.push(local.join("ms-playwright"));
            }
        }
    }

    for dir in cache_dirs {
        if let Some(found) = scan_playwright_chromium_cache(&dir) {
            let ver = extract_version_hint(&found);
            return (Some(found), ver);
        }
    }

    (None, None)
}

fn scan_playwright_chromium_cache(dir: &Path) -> Option<PathBuf> {
    if !dir.is_dir() {
        return None;
    }
    if let Some(direct) = chromium_binary_in_dir(dir) {
        return Some(direct);
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return None;
    };
    let mut candidates: Vec<(u64, PathBuf)> = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else { continue };
        // Full Chromium builds only (skip headless_shell so standalone manual login & controlled
        // runs always share the exact same full executable per `eval-bcu-04b`).
        if let Some(rev_str) = name_str.strip_prefix("chromium-") {
            if let Ok(rev) = rev_str.parse::<u64>() {
                if let Some(bin) = chromium_binary_in_dir(&entry.path()) {
                    candidates.push((rev, bin));
                }
            }
        }
    }
    candidates.sort_by_key(|entry| std::cmp::Reverse(entry.0));
    candidates.into_iter().next().map(|(_, p)| p)
}

fn chromium_binary_in_dir(dir: &Path) -> Option<PathBuf> {
    let rels: &[&[&str]] = if cfg!(target_os = "macos") {
        &[
            &["chrome-mac-arm64", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"],
            &["chrome-mac", "Google Chrome for Testing.app", "Contents", "MacOS", "Google Chrome for Testing"],
            &["chrome-mac-arm64", "Chromium.app", "Contents", "MacOS", "Chromium"],
            &["chrome-mac", "Chromium.app", "Contents", "MacOS", "Chromium"],
        ]
    } else if cfg!(target_os = "linux") {
        &[&["chrome-linux64", "chrome"], &["chrome-linux", "chrome"], &["chrome-linux-arm64", "chrome"]]
    } else if cfg!(windows) {
        &[&["chrome-win64", "chrome.exe"], &["chrome-win", "chrome.exe"]]
    } else {
        &[]
    };

    for parts in rels {
        let candidate = parts.iter().fold(dir.to_path_buf(), |acc, p| acc.join(p));
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn extract_version_hint(executable: &Path) -> Option<String> {
    for ancestor in executable.ancestors().take(6) {
        if let Some(name) = ancestor.file_name().and_then(std::ffi::OsStr::to_str) {
            if let Some(rev) = name.strip_prefix("chromium-") {
                if !rev.is_empty() {
                    return Some(format!("chromium-rev-{rev}"));
                }
            }
        }
    }
    None
}

/// Builds a sanitized child environment stripped of personal Playwright extension tokens and CF4
/// member grants/board socket variables.
fn build_clean_child_env(env: &Env, temp_dir: Option<&Path>, display: Option<&str>) -> Vec<(OsString, OsString)> {
    const STRIPPED_KEYS: &[&str] = &[
        "PLAYWRIGHT_MCP_EXTENSION_TOKEN",
        "CF4_MEMBER",
        "CF4_GRANT",
        "CF4_SOCKET",
        "CF4_SOCK",
        "CF4_PROJECT",
        "CF4_TASK",
        "CF4_ROLE",
        "CF4_CHANNEL",
        "CF4_HOST",
    ];
    let mut pairs: Vec<(OsString, OsString)> = Vec::new();
    for (k, v) in env.iter() {
        let Some(k_str) = k.to_str() else { continue };
        if STRIPPED_KEYS.iter().any(|s| s.eq_ignore_ascii_case(k_str)) {
            continue;
        }
        if display.is_some() && (k_str == "DISPLAY" || k_str == "WAYLAND_DISPLAY") {
            continue;
        }
        if temp_dir.is_some() && (k_str == "TMPDIR" || k_str == "TEMP" || k_str == "TMP") {
            continue;
        }
        if k_str.eq_ignore_ascii_case("PATH") {
            continue;
        }
        pairs.push((k.to_os_string(), v.to_os_string()));
    }
    pairs.push((OsString::from("PATH"), crate::found::programs_path(env)));
    if let Some(tmp) = temp_dir {
        pairs.push((OsString::from("TMPDIR"), tmp.as_os_str().to_os_string()));
        pairs.push((OsString::from("TEMP"), tmp.as_os_str().to_os_string()));
        pairs.push((OsString::from("TMP"), tmp.as_os_str().to_os_string()));
    }
    if let Some(disp) = display {
        pairs.push((OsString::from("DISPLAY"), OsString::from(disp)));
    }
    pairs
}

// ---------------------------------------------------------------------------
// Private JSON-RPC over stdin/stdout pipes (`PipeBrowserSession`)
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize)]
struct RpcRequest<P: Serialize> {
    id: u64,
    method: &'static str,
    params: P,
}

#[derive(Debug, Deserialize)]
struct RpcResponse {
    id: u64,
    ok: bool,
    #[serde(default)]
    result: serde_json::Value,
    #[serde(default)]
    error: Option<RpcErrorBody>,
}

#[derive(Debug, Deserialize)]
struct RpcErrorBody {
    #[serde(default)]
    code: String,
    #[serde(default)]
    message: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AdapterPerformReply {
    ok: bool,
    #[serde(default)]
    tab_ref: Option<String>,
    #[serde(default)]
    open_tabs: Vec<String>,
    #[serde(default)]
    url: Option<String>,
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    observation: String,
    #[serde(default)]
    failure: Option<BrowserFailureDiagnostics>,
    #[serde(default)]
    auth_expired: bool,
}

enum RpcOutcome {
    Reply(RpcResponse),
    Cancelled,
    Closed,
}

/// Live host-private stdio JSON-RPC session with non-blocking out-of-band cancellation.
pub struct PipeBrowserSession {
    target: BrowserTarget,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    stdin: Mutex<Option<ChildStdin>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::SyncSender<RpcOutcome>>>>,
    child: Mutex<Option<TrackedChild>>,
    stderr_tail: Arc<Mutex<String>>,
}

impl PipeBrowserSession {
    #[allow(clippy::too_many_arguments)]
    fn spawn_with_timeout(
        node_bin: &Path,
        script_path: &Path,
        playwright_module: Option<&Path>,
        executable_path: Option<&Path>,
        browser_root: &Path,
        launch: &BrowserLaunchRequest,
        env: &Env,
        allow_no_sandbox: bool,
        init_timeout: Duration,
    ) -> Result<Self, BrowserEngineError> {
        let temp_dir = browser_root.join("tmp").join(format!("sess-{}", uuid::Uuid::new_v4().simple()));
        ensure_private_dir(&temp_dir)
            .map_err(|e| BrowserEngineError::Internal(format!("failed to create session temp directory: {e}")))?;

        let kind = if launch.session_key.starts_with("diag-") {
            OwnedProcessKind::Diagnostic
        } else {
            OwnedProcessKind::Adapter
        };
        let target = match launch.mode {
            BrowserLaunchMode::ControlledPersistent => BrowserTarget::Authenticated,
            BrowserLaunchMode::Disposable | BrowserLaunchMode::ManualOnly => BrowserTarget::Isolated,
        };

        let mut child_env = build_clean_child_env(env, Some(&temp_dir), None);
        child_env.push((
            OsString::from("CF4_ADAPTER_MODE"),
            OsString::from(match launch.mode {
                BrowserLaunchMode::Disposable => "disposable",
                BrowserLaunchMode::ControlledPersistent => "controlledPersistent",
                BrowserLaunchMode::ManualOnly => "manualOnly",
            }),
        ));
        child_env.push((OsString::from("CF4_SESSION_KEY"), OsString::from(&launch.session_key)));

        let mut tracked = spawn_tracked(TrackedSpawn {
            kind,
            program: node_bin.to_path_buf(),
            args: vec![script_path.as_os_str().to_os_string()],
            cwd: Some(temp_dir.clone()),
            env: child_env,
            clear_env: true,
            stdio: SpawnStdio::PipedAll,
            hide_window: true,
            browser_root: browser_root.to_path_buf(),
            owned_temp_root: Some(temp_dir),
        })
        .map_err(|e| BrowserEngineError::Unavailable(format!("failed to start browser adapter: {e}")))?;

        let stdin = tracked.child.stdin.take();
        let stdout = tracked.child.stdout.take();
        let stderr = tracked.child.stderr.take();

        let pending: Arc<Mutex<HashMap<u64, mpsc::SyncSender<RpcOutcome>>>> = Arc::new(Mutex::new(HashMap::new()));
        let stderr_tail = Arc::new(Mutex::new(String::new()));
        let closed = Arc::new(AtomicBool::new(false));

        if let Some(mut err_stream) = stderr {
            let buf_ref = Arc::clone(&stderr_tail);
            let record_stderr = target != BrowserTarget::Authenticated;
            let _ = std::thread::Builder::new().name("cf-browser-err".to_owned()).spawn(move || {
                let mut chunk = [0u8; 1024];
                while let Ok(n @ 1..) = err_stream.read(&mut chunk) {
                    if !record_stderr {
                        continue;
                    }
                    let piece = String::from_utf8_lossy(&chunk[..n]);
                    let mut guard = buf_ref.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    guard.push_str(&piece);
                    if guard.len() > MAX_STDERR_BYTES {
                        let keep_from = guard.len() - MAX_STDERR_BYTES;
                        let mut cut = keep_from;
                        while cut < guard.len() && !guard.is_char_boundary(cut) {
                            cut += 1;
                        }
                        guard.drain(..cut);
                    }
                }
            });
        }

        if let Some(out_stream) = stdout {
            let pending_ref = Arc::clone(&pending);
            let closed_ref = Arc::clone(&closed);
            let _ = std::thread::Builder::new().name("cf-browser-rpc".to_owned()).spawn(move || {
                let mut reader = BufReader::new(out_stream);
                let mut line = Vec::new();
                loop {
                    line.clear();
                    match (&mut reader).take(MAX_RPC_LINE_BYTES).read_until(b'\n', &mut line) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            while line.last().is_some_and(|b| *b == b'\n' || *b == b'\r') {
                                line.pop();
                            }
                            if line.is_empty() {
                                continue;
                            }
                            if let Ok(resp) = serde_json::from_slice::<RpcResponse>(&line) {
                                let waiter = {
                                    let mut map = pending_ref.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                                    map.remove(&resp.id)
                                };
                                if let Some(tx) = waiter {
                                    let _ = tx.send(RpcOutcome::Reply(resp));
                                }
                            }
                        }
                    }
                }
                let outcome =
                    if closed_ref.load(Ordering::SeqCst) { RpcOutcome::Cancelled } else { RpcOutcome::Closed };
                let drained: Vec<_> = {
                    let mut map = pending_ref.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    map.drain().map(|(_, tx)| tx).collect()
                };
                for tx in drained {
                    let _ = tx.send(match outcome {
                        RpcOutcome::Cancelled => RpcOutcome::Cancelled,
                        _ => RpcOutcome::Closed,
                    });
                }
            });
        }

        let session = Self {
            target,
            next_id: AtomicU64::new(1),
            closed,
            stdin: Mutex::new(stdin),
            pending,
            child: Mutex::new(Some(tracked)),
            stderr_tail,
        };

        let init_params = serde_json::json!({
            "mode": match launch.mode {
                BrowserLaunchMode::Disposable => "disposable",
                BrowserLaunchMode::ControlledPersistent => "controlledPersistent",
                BrowserLaunchMode::ManualOnly => "manualOnly",
            },
            "projectSlug": launch.project_slug,
            "sessionKey": launch.session_key,
            "profileDir": launch.profile_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "executablePath": executable_path.map(|p| p.to_string_lossy().into_owned()),
            "playwrightModule": playwright_module.map(|p| p.to_string_lossy().into_owned()),
            "allowNoSandbox": allow_no_sandbox,
        });

        if let Err(err) = session.call_rpc("init", init_params, init_timeout) {
            let _ = session.close(2_000);
            return Err(err);
        }

        Ok(session)
    }

    fn call_rpc<P: Serialize>(
        &self,
        method: &'static str,
        params: P,
        timeout: Duration,
    ) -> Result<serde_json::Value, BrowserEngineError> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(BrowserEngineError::Cancelled("browser session has been stopped".to_owned()));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let wire = serde_json::to_string(&RpcRequest { id, method, params })
            .map_err(|e| BrowserEngineError::Internal(format!("failed to encode adapter request: {e}")))?;

        let (tx, rx) = mpsc::sync_channel(1);
        {
            let mut map = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.closed.load(Ordering::SeqCst) {
                return Err(BrowserEngineError::Cancelled("browser session has been stopped".to_owned()));
            }
            map.insert(id, tx);
        }

        let write_res = {
            let mut guard = self.stdin.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            match guard.as_mut() {
                Some(stdin) => {
                    stdin.write_all(wire.as_bytes()).and_then(|()| stdin.write_all(b"\n")).and_then(|()| stdin.flush())
                }
                None => Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "adapter stdin closed")),
            }
        };

        if let Err(err) = write_res {
            self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id);
            if self.closed.load(Ordering::SeqCst) {
                return Err(BrowserEngineError::Cancelled("browser session has been stopped".to_owned()));
            }
            if self.target == BrowserTarget::Authenticated {
                return Err(BrowserEngineError::SessionClosed(
                    "authenticated browser session exited unexpectedly".to_owned(),
                ));
            }
            return Err(BrowserEngineError::SessionClosed(sanitize_error_message(&format!(
                "browser adapter pipe closed: {err}"
            ))));
        }

        let outcome = match rx.recv_timeout(timeout) {
            Ok(outcome) => outcome,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner).remove(&id);
                if self.target == BrowserTarget::Authenticated {
                    return Err(BrowserEngineError::Timeout("authenticated browser session timed out".to_owned()));
                }
                return Err(BrowserEngineError::Timeout(format!(
                    "browser adapter {method} timed out after {} ms",
                    timeout.as_millis()
                )));
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => RpcOutcome::Closed,
        };

        if self.closed.load(Ordering::SeqCst) {
            return Err(BrowserEngineError::Cancelled(
                "browser session was stopped while command was in flight".to_owned(),
            ));
        }

        match outcome {
            RpcOutcome::Cancelled => Err(BrowserEngineError::Cancelled("browser session was stopped".to_owned())),
            RpcOutcome::Closed => {
                // In authenticated mode, NEVER relay raw stderr_tail to agents (`eval-bcu-04b` §4).
                if self.target == BrowserTarget::Authenticated {
                    return Err(BrowserEngineError::SessionClosed(
                        "authenticated browser session exited unexpectedly".to_owned(),
                    ));
                }
                let err_hint = self.stderr_tail.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone();
                let sanitized = if err_hint.trim().is_empty() {
                    "browser adapter exited unexpectedly".to_owned()
                } else {
                    sanitize_error_message(&format!("browser adapter exited: {}", sanitize_text(&err_hint, 200)))
                };
                Err(BrowserEngineError::SessionClosed(sanitized))
            }
            RpcOutcome::Reply(resp) => {
                if resp.ok {
                    Ok(resp.result)
                } else {
                    let err = resp.error.unwrap_or(RpcErrorBody {
                        code: "adapter-error".to_owned(),
                        message: "adapter returned an unspecified error".to_owned(),
                    });
                    // In authenticated mode, map strictly to fixed safe messages (zero raw RPC error relay).
                    if self.target == BrowserTarget::Authenticated {
                        return match err.code.as_str() {
                            "unavailable" => Err(BrowserEngineError::Unavailable(
                                "authenticated browser engine unavailable".to_owned(),
                            )),
                            "unsupported" => Err(BrowserEngineError::Unsupported(
                                "authenticated browser action unsupported".to_owned(),
                            )),
                            "refused" => {
                                Err(BrowserEngineError::Refused("authenticated browser action refused".to_owned()))
                            }
                            "tab-not-found" => {
                                Err(BrowserEngineError::Refused("authenticated browser tab not found".to_owned()))
                            }
                            "timeout" => {
                                Err(BrowserEngineError::Timeout("authenticated browser session timed out".to_owned()))
                            }
                            _ => Err(BrowserEngineError::Internal("authenticated browser action failed".to_owned())),
                        };
                    }
                    let msg = sanitize_error_message(&err.message);
                    match err.code.as_str() {
                        "unavailable" => Err(BrowserEngineError::Unavailable(msg)),
                        "unsupported" => Err(BrowserEngineError::Unsupported(msg)),
                        "refused" => Err(BrowserEngineError::Refused(msg)),
                        "timeout" => Err(BrowserEngineError::Timeout(msg)),
                        _ => Err(BrowserEngineError::Internal(msg)),
                    }
                }
            }
        }
    }
}

impl OwnedBrowserSession for PipeBrowserSession {
    fn perform(&self, action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
        let redacted_inputs: Vec<&str> = match action {
            BrowserAction::Fill { value, .. } => vec![value.as_str()],
            _ => Vec::new(),
        };
        let result_val = self.call_rpc("perform", serde_json::json!({ "action": action }), PERFORM_TIMEOUT)?;
        let parsed: AdapterPerformReply = serde_json::from_value(result_val).map_err(|e| {
            if self.target == BrowserTarget::Authenticated {
                BrowserEngineError::Internal("authenticated browser action failed".to_owned())
            } else {
                BrowserEngineError::Internal(format!("invalid adapter action reply: {e}"))
            }
        })?;

        let failure = if parsed.auth_expired {
            let mut diag = parsed.failure.unwrap_or_default();
            diag.failing_step = "auth_expired".to_owned();
            Some(diag)
        } else {
            parsed.failure
        };

        let raw = BrowserActionResult {
            ok: parsed.ok && !parsed.auth_expired,
            target: self.target,
            tab_ref: parsed.tab_ref,
            open_tabs: parsed.open_tabs,
            url: parsed.url,
            title: parsed.title,
            observation: parsed.observation,
            failure,
        };
        Ok(sanitize_action_result(raw, self.target, &redacted_inputs))
    }

    fn diagnose(
        &self,
        kind: BrowserDiagnosticKind,
        url: Option<&str>,
    ) -> Result<BrowserDiagnosticResult, BrowserEngineError> {
        let result_val =
            self.call_rpc("diagnose", serde_json::json!({ "kind": kind, "url": url }), DIAGNOSE_TIMEOUT)?;
        let parsed: BrowserDiagnosticResult = serde_json::from_value(result_val)
            .map_err(|e| BrowserEngineError::Internal(format!("invalid adapter diagnostic reply: {e}")))?;
        Ok(sanitize_diagnostic_result(parsed))
    }

    fn close(&self, deadline_ms: u64) -> Result<BrowserShutdownState, BrowserEngineError> {
        let was_closed = self.closed.swap(true, Ordering::SeqCst);

        // Immediately unblock every in-flight `perform`/`diagnose` caller out of band.
        {
            let mut map = self.pending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            for (_, tx) in map.drain() {
                let _ = tx.send(RpcOutcome::Cancelled);
            }
        }

        // Non-blocking stdin close via `try_lock()`: NEVER block Stop behind a contended/full
        // pipe write! Dropping `stdin` triggers immediate EOF parent-death shutdown in the adapter.
        if let Ok(mut guard) = self.stdin.try_lock() {
            drop(guard.take());
        }

        let mut child_guard = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mut tracked) = child_guard.take() else {
            return Ok(if was_closed { BrowserShutdownState::AlreadyClosed } else { BrowserShutdownState::Closed });
        };
        let state = stop_tracked_child(&mut tracked, true, deadline_ms);
        if matches!(state, BrowserShutdownState::CleanupPending { .. }) {
            // Retain the TrackedChild so a subsequent close() retry can terminate/reap it!
            *child_guard = Some(tracked);
        }
        Ok(state)
    }
}

impl Drop for PipeBrowserSession {
    fn drop(&mut self) {
        let _ = self.close(1500);
    }
}

// ---------------------------------------------------------------------------
// Standalone Manual Sign-In Browser (`ManualBrowserSession`)
// ---------------------------------------------------------------------------

/// Standalone CF4-managed browser launched directly for owner manual sign-in (`eval-bcu-04b`).
///
/// Zero Playwright driver, zero debugging pipe/port, zero automation/capture/tracing, stdio
/// discarded. Refuses all `perform` and `diagnose` calls by construction.
pub struct ManualBrowserSession {
    child: Mutex<Option<TrackedChild>>,
    closed: AtomicBool,
    clean_exited: AtomicBool,
}

impl ManualBrowserSession {
    fn spawn(
        executable: &Path,
        profile_dir: &Path,
        url: Option<&str>,
        browser_root: &Path,
        env: &Env,
        display: Option<&str>,
        allow_no_sandbox: bool,
    ) -> Result<Self, BrowserEngineError> {
        ensure_private_dir(profile_dir).map_err(|e| {
            BrowserEngineError::Internal(format!("failed to prepare persistent profile directory: {e}"))
        })?;

        let mut args: Vec<OsString> = vec![
            OsString::from(format!("--user-data-dir={}", profile_dir.display())),
            OsString::from("--no-first-run"),
            OsString::from("--no-default-browser-check"),
            OsString::from("--disable-sync"),
            OsString::from("--disable-background-networking"),
            OsString::from("--disable-features=Translate"),
        ];
        if allow_no_sandbox {
            args.push(OsString::from("--no-sandbox"));
        }
        if let Some(target_url) = url {
            args.push(OsString::from(target_url));
        }

        let child_env = build_clean_child_env(env, None, display);

        let tracked = spawn_tracked(TrackedSpawn {
            kind: OwnedProcessKind::ManualBrowser,
            program: executable.to_path_buf(),
            args,
            cwd: None,
            env: child_env,
            clear_env: true,
            stdio: SpawnStdio::NullAll,
            hide_window: false,
            browser_root: browser_root.to_path_buf(),
            // NEVER set `owned_temp_root` to `profile_dir`: crash reconciliation must preserve profiles!
            owned_temp_root: None,
        })
        .map_err(|e| BrowserEngineError::Unavailable(format!("failed to launch CF4 manual browser: {e}")))?;

        Ok(Self {
            child: Mutex::new(Some(tracked)),
            closed: AtomicBool::new(false),
            clean_exited: AtomicBool::new(false),
        })
    }
}

impl OwnedBrowserSession for ManualBrowserSession {
    fn perform(&self, _action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
        Err(BrowserEngineError::Refused(
            "manual sign-in browser suspends all CF4 automation, captures, and inspection".to_owned(),
        ))
    }

    fn diagnose(
        &self,
        _kind: BrowserDiagnosticKind,
        _url: Option<&str>,
    ) -> Result<BrowserDiagnosticResult, BrowserEngineError> {
        Err(BrowserEngineError::Refused(
            "diagnostics are suspended while the CF4 browser is open for manual sign-in".to_owned(),
        ))
    }

    fn wait_clean_exit(&self, timeout_ms: u64) -> Result<CleanExitStatus, BrowserEngineError> {
        let mut guard = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(tracked) = guard.as_mut() else {
            return Ok(if self.clean_exited.load(Ordering::SeqCst) {
                CleanExitStatus::CleanZero
            } else {
                CleanExitStatus::Interrupted { detail: "manual browser session was already terminated".to_owned() }
            });
        };
        let outcome = check_tracked_child_clean_exit(tracked, timeout_ms);
        if matches!(outcome, CleanExitStatus::CleanZero) {
            let _ = guard.take();
            self.closed.store(true, Ordering::SeqCst);
            self.clean_exited.store(true, Ordering::SeqCst);
        }
        Ok(outcome)
    }

    fn close(&self, deadline_ms: u64) -> Result<BrowserShutdownState, BrowserEngineError> {
        let was_closed = self.closed.swap(true, Ordering::SeqCst);
        let mut guard = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mut tracked) = guard.take() else {
            return Ok(if was_closed { BrowserShutdownState::AlreadyClosed } else { BrowserShutdownState::Closed });
        };
        // Always attempt graceful TERM first so Chromium flushes cookies/storage cleanly before exit.
        let state = stop_tracked_child(&mut tracked, true, deadline_ms);
        if matches!(state, BrowserShutdownState::CleanupPending { .. }) {
            *guard = Some(tracked);
        }
        Ok(state)
    }
}

impl Drop for ManualBrowserSession {
    fn drop(&mut self) {
        let _ = self.close(3000);
    }
}
