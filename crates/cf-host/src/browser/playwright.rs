//! Swappable host-private Playwright library engine (`BCU-08`, `m-4556`, `m-5361`, `m-5423`).
//!
//! Runtime/vendor discovery and `.cf4-browser-binding.json` live in [`super::discovery`];
//! Choice B provisioning lives in [`super::provision`]. This module owns the single active
//! [`PlaywrightLibraryEngine`] adapter, [`PipeBrowserSession`] (line-delimited JSON-RPC over
//! private stdin/stdout pipes), and [`ManualBrowserSession`] (standalone sign-in browser with
//! bounded overlapping in-memory stderr credential-store failure scanning).

use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::ChildStdin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_proto::{
    BrowserAction, BrowserActionResult, BrowserDiagnosticKind, BrowserDiagnosticResult, BrowserFailureDiagnostics,
    BrowserFillFieldResult, BrowserRuntimeState, BrowserRuntimeStatusView, BrowserTarget, PersistentBrowserKind,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};

use super::auth::HOST_PROFILE_DIR;
pub(crate) use super::discovery::verify_profile_binding_available;
use super::discovery::{
    build_clean_child_env, check_node_version, chrome_major_version, discover_system_vendor_browser,
    find_lighthouse_module, find_managed_chromium, find_npm_runner, find_playwright_module, hash_file_meta,
    is_executable_file, is_nonempty_file, node_manual_prerequisite, npm_manual_prerequisite,
    read_adjacent_package_version, read_expected_chromium_revision, validate_profile_binding_with,
    write_profile_binding, DiscoveredRuntime, NodeIssue, NodeVersionCheck, PersistentBrowserSelection,
    VENDOR_SIGNED_NOTICE,
};
#[cfg(test)]
pub(crate) use super::discovery::{
    build_npm_invocation, classify_linux_vendor_elf_path, find_npm_runner_for_platform, has_existing_profile_state,
    parse_macos_codesign_output, parse_windows_authenticode_output, paths_refer_to_same_file,
    verify_vendor_signed_browser, DiscoveredNpm,
};
pub use super::discovery::{
    BrowserProfileBinding, VerifiedVendorBrowser, BROWSER_BINDING_FILE, CFT_PERSISTENT_LABEL, CFT_PERSISTENT_NOTICE,
    MIN_NODE_MAJOR_VERSION,
};
use super::files::{create_download_dir, prune_downloads, saved_download};
use super::process::{
    check_tracked_child_clean_exit, ensure_private_dir, focus_tracked_child_window, graceful_close_tracked_child,
    is_tracked_child_running, remove_owned_temp_dir, resolve_browser_root, spawn_tracked, stop_tracked_child,
    stop_tracked_child_until, write_private_file_atomic, OwnedProcessKind, SpawnError, SpawnStdio, TrackedChild,
    TrackedSpawn,
};
pub use super::provision::PINNED_PLAYWRIGHT_VERSION;
use super::provision::{provision_lighthouse, provision_runtime_and_browser, PINNED_LIGHTHOUSE_VERSION};
use super::sanitize::{
    sanitize_action_result, sanitize_diagnostic_result, sanitize_error_message, sanitize_text, typed_inputs,
};
use super::screenshot::bounded_image;
use super::{
    BrowserEngine, BrowserEngineError, BrowserEngineProbe, BrowserLaunchMode, BrowserLaunchRequest,
    BrowserProvisionError, BrowserShutdownState, CleanExitStatus, OwnedBrowserSession, ProvisionLockGuard,
};

/// Host-private Playwright JSON-RPC adapter script embedded directly in `cf-host`.
pub const ADAPTER_SCRIPT_SOURCE: &str = include_str!("../../assets/browser-adapter.mjs");

/// Engine name reported in [`BrowserEngineProbe::engine_name`].
pub const ENGINE_NAME: &str = "playwright-library";

/// Default startup timeout for the private JSON-RPC adapter `init` handshake.
const INIT_TIMEOUT: Duration = Duration::from_secs(20);
/// Warm `Verify` budget for the disposable self-test's adapter `init`. Windows gets more room
/// because Defender scans the browser on launch.
#[cfg(windows)]
const SELF_TEST_TIMEOUT: Duration = Duration::from_secs(10);
#[cfg(not(windows))]
const SELF_TEST_TIMEOUT: Duration = Duration::from_secs(5);
/// Cold-start budget for the self-test right after provisioning, when the freshly unpacked
/// browser launches for the first time and first-run antivirus scans can take long (`T-1729`).
const PROVISION_SELF_TEST_TIMEOUT: Duration = Duration::from_secs(20);
/// Default per-action timeout for `perform`.
const PERFORM_TIMEOUT: Duration = Duration::from_secs(35);
/// Default per-diagnostic timeout for `diagnose`.
const DIAGNOSE_TIMEOUT: Duration = Duration::from_secs(45);
/// Maximum length of a single JSON-RPC response line from the adapter (4 MiB).
const MAX_RPC_LINE_BYTES: u64 = 4 * 1024 * 1024;
/// Maximum stderr bytes buffered privately from an adapter child.
const MAX_STDERR_BYTES: usize = 2048;
/// Fixed chunk size for bounded overlapping stderr scanning in `ManualBrowserSession`.
const MANUAL_STDERR_CHUNK_BYTES: usize = 4096;
/// Per-line trailing overlap retained across chunk boundaries (exceeds longest failure signature).
const MANUAL_STDERR_OVERLAP_BYTES: usize = 128;

/// Optional overrides for [`PlaywrightLibraryEngine`], enabling deterministic offline testing
/// without mutating process environment variables or downloading browsers.
#[derive(Debug, Clone, Default)]
pub struct PlaywrightEngineConfig {
    pub env_override: Option<Env>,
    pub browser_root_override: Option<PathBuf>,
    pub node_override: Option<PathBuf>,
    pub npm_override: Option<PathBuf>,
    #[cfg(test)]
    pub adapter_script_override: Option<PathBuf>,
    pub executable_override: Option<PathBuf>,
    pub playwright_module_override: Option<PathBuf>,
    pub vendor_browser_override: Option<PathBuf>,
    pub disable_vendor_discovery: bool,
    pub provision_timeout_override: Option<Duration>,
    pub allow_no_sandbox: bool,
    /// Test-only opt-in allowing offline tests to pair a synthetic `executable_override` path
    /// without a matching `chromium-<rev>` directory or `browsers.json`.
    #[cfg(test)]
    pub skip_revision_check_for_tests: bool,
    /// Test-only opt-in allowing offline tests to verify `VendorSigned` pairing using a mock
    /// `vendor_browser_override` executable (never applies to production `CF4_BROWSER_VENDOR_BIN`).
    #[cfg(test)]
    pub trust_vendor_override_for_tests: bool,
    /// Inject an I/O failure after binding validation and before the atomic write.
    #[cfg(test)]
    pub before_profile_binding_write: Option<fn(&Path)>,
    /// Test-only replacement for [`SELF_TEST_TIMEOUT`].
    #[cfg(test)]
    pub self_test_timeout_override: Option<Duration>,
    /// Test-only replacement for [`PROVISION_SELF_TEST_TIMEOUT`].
    #[cfg(test)]
    pub provision_self_test_timeout_override: Option<Duration>,
}

#[cfg(test)]
fn test_override_vendor_browser(path: &Path) -> VerifiedVendorBrowser {
    let lower = path.to_string_lossy().to_ascii_lowercase();
    let label = if lower.contains("edge") || lower.contains("msedge") {
        "Microsoft Edge"
    } else if lower.contains("brave") {
        "Brave Browser"
    } else {
        "Google Chrome"
    };
    VerifiedVendorBrowser { label }
}

/// Swappable host-private Playwright library adapter (`BCU-08`, `m-4556`, `m-5361`).
#[derive(Debug, Default)]
pub struct PlaywrightLibraryEngine {
    config: PlaywrightEngineConfig,
    provisioning: Arc<AtomicBool>,
    provision_detail: Arc<Mutex<Option<String>>>,
    /// Stores `(runtime_fingerprint, sanitized_error)` from the most recent failed provision run
    /// so `runtime_status_in_env` accurately reports `BrowserRuntimeState::Failed` until retry or
    /// runtime change clears it.
    last_provision_error: Arc<Mutex<Option<(String, String)>>>,
    /// Optional diagnostics must never turn a working browser into a failed runtime.
    last_lighthouse_error: Mutex<Option<String>>,
}

impl PlaywrightLibraryEngine {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_config(config: PlaywrightEngineConfig) -> Self {
        Self { config, ..Self::default() }
    }

    fn current_provision_detail(&self) -> String {
        self.provision_detail
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .unwrap_or_else(|| "Browser runtime installation is currently in progress.".to_owned())
    }

    fn manages_playwright(&self, env: &Env) -> bool {
        self.config.playwright_module_override.is_none() && env.path("CF4_PLAYWRIGHT_MODULE").is_none()
    }

    /// Discovers local Node.js (`>= 20`), `npm`, CF4-provisioned Playwright library + `browsers.json`
    /// exact required Chromium revision, and CF4-managed Chromium executable.
    pub(crate) fn discover(&self, env: &Env) -> DiscoveredRuntime {
        let browser_root = resolve_browser_root(env, self.config.browser_root_override.as_deref());

        #[cfg(test)]
        let adapter_script_override = self
            .config
            .adapter_script_override
            .clone()
            .filter(|p| is_nonempty_file(p))
            .or_else(|| env.path("CF4_BROWSER_ADAPTER_SCRIPT").filter(|p| is_nonempty_file(p)));

        let raw_node_bin = self
            .config
            .node_override
            .clone()
            .filter(|p| is_executable_file(p))
            .or_else(|| env.path("CF4_BROWSER_NODE").filter(|p| is_executable_file(p)))
            .or_else(|| crate::found::program(env, "node").filter(|p| is_executable_file(p)));

        let (node_bin, node_version, node_issue) = match raw_node_bin {
            None => (None, None, Some(NodeIssue::Missing)),
            #[cfg(test)]
            Some(path) if adapter_script_override.is_some() => (Some(path), None, None),
            Some(path) => match check_node_version(&path) {
                NodeVersionCheck::Supported { raw } => (Some(path), Some(raw), None),
                NodeVersionCheck::TooOld { raw } => {
                    (None, Some(raw.clone()), Some(NodeIssue::TooOld { detected: raw }))
                }
                NodeVersionCheck::Invalid => (None, None, Some(NodeIssue::Invalid)),
            },
        };

        let npm_runner = find_npm_runner(self.config.npm_override.as_deref(), node_bin.as_deref(), env);

        let playwright_module = self
            .config
            .playwright_module_override
            .clone()
            .filter(|p| is_nonempty_file(p))
            .or_else(|| env.path("CF4_PLAYWRIGHT_MODULE").filter(|p| is_nonempty_file(p)))
            .or_else(|| find_playwright_module(&browser_root, env));

        let installed_playwright_version = playwright_module.as_deref().and_then(read_adjacent_package_version);
        let expected_chromium_revision = playwright_module.as_deref().and_then(read_expected_chromium_revision);
        let (lighthouse_module, installed_lighthouse_version) =
            find_lighthouse_module(&browser_root, PINNED_LIGHTHOUSE_VERSION).unzip();

        #[cfg(test)]
        let skip_revision_check = self.config.skip_revision_check_for_tests;
        #[cfg(not(test))]
        let skip_revision_check = false;

        let managed = find_managed_chromium(
            self.config.executable_override.as_deref(),
            &browser_root,
            env,
            playwright_module.is_some(),
            expected_chromium_revision.as_deref(),
            skip_revision_check,
        );

        DiscoveredRuntime {
            browser_root,
            node_bin,
            node_version,
            node_issue,
            npm_runner,
            #[cfg(test)]
            adapter_script_override,
            playwright_module,
            installed_playwright_version,
            lighthouse_module,
            installed_lighthouse_version,
            expected_chromium_revision,
            installed_chromium_revision: managed.installed_revision,
            revision_mismatch: managed.revision_mismatch,
            browser_executable: managed.executable,
            browser_version: managed.browser_version,
        }
    }

    /// The warm `Verify` self-test budget ([`SELF_TEST_TIMEOUT`]).
    fn self_test_timeout(&self) -> Duration {
        #[cfg(test)]
        if let Some(timeout) = self.config.self_test_timeout_override {
            return timeout;
        }
        SELF_TEST_TIMEOUT
    }

    /// The post-provisioning cold-start self-test budget ([`PROVISION_SELF_TEST_TIMEOUT`]).
    fn provision_self_test_timeout(&self) -> Duration {
        #[cfg(test)]
        if let Some(timeout) = self.config.provision_self_test_timeout_override {
            return timeout;
        }
        PROVISION_SELF_TEST_TIMEOUT
    }

    /// Runs a real disposable adapter `init` + `close` round-trip, `init` bounded by `timeout`, and
    /// verifies clean teardown so empty, non-executable, or broken runtimes never falsely report
    /// `Working`.
    fn self_test_in_env_with_timeout(&self, env: &Env, timeout: Duration) -> BrowserEngineProbe {
        let probe = self.probe_in_env(env);
        if !probe.available {
            return probe;
        }
        let failed = |detail: String| BrowserEngineProbe {
            available: false,
            engine_name: ENGINE_NAME.to_owned(),
            browser_version: probe.browser_version.clone(),
            detail: Some(detail),
        };
        let rt = self.discover(env);
        let Some(ref node_bin) = rt.node_bin else {
            return failed("Node.js runtime disappeared before self-test".to_owned());
        };
        let script_path = match resolve_adapter_script(&rt) {
            Ok(p) => p,
            Err(err) => return failed(sanitize_error_message(&err.to_string())),
        };
        let launch = BrowserLaunchRequest {
            mode: BrowserLaunchMode::Disposable,
            session_key: format!("selftest-{}", uuid::Uuid::new_v4().simple()),
            profile_dir: None,
            url: None,
        };
        let session = match PipeBrowserSession::spawn_with_timeout(
            node_bin,
            &script_path,
            &rt,
            rt.browser_executable.as_deref(),
            &launch,
            env,
            self.effective_allow_no_sandbox(env),
            timeout,
        ) {
            Ok(sess) => sess,
            Err(err) => return failed(sanitize_error_message(&format!("browser engine self-test failed: {err}"))),
        };

        match session.close(2_000) {
            Ok(BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed) => probe,
            Ok(BrowserShutdownState::CleanupPending { detail }) => {
                failed(sanitize_error_message(&format!("browser engine self-test teardown incomplete: {detail}")))
            }
            Err(err) => failed(sanitize_error_message(&format!("browser engine self-test close failed: {err}"))),
        }
    }

    fn effective_allow_no_sandbox(&self, env: &Env) -> bool {
        self.config.allow_no_sandbox
            || env.text("CF4_BROWSER_ALLOW_NO_SANDBOX").is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    }

    fn effective_disable_vendor_discovery(&self, env: &Env) -> bool {
        self.config.disable_vendor_discovery
            || env
                .text("CF4_BROWSER_DISABLE_VENDOR_DISCOVERY")
                .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
    }

    fn verify_vendor_binary(&self, path: &Path) -> Option<VerifiedVendorBrowser> {
        if !is_executable_file(path) {
            return None;
        }
        #[cfg(test)]
        if self.config.trust_vendor_override_for_tests {
            if let Some(trusted) = &self.config.vendor_browser_override {
                if paths_refer_to_same_file(path, trusted) {
                    return Some(test_override_vendor_browser(path));
                }
            }
        }
        super::discovery::verify_vendor_signed_browser(path)
    }

    fn find_vendor_signed_browser(&self, env: &Env) -> Option<(PathBuf, &'static str)> {
        if let Some(path) = &self.config.vendor_browser_override {
            return self.verify_vendor_binary(path).map(|v| (path.clone(), v.label));
        }
        if let Some(path) = env.path("CF4_BROWSER_VENDOR_BIN") {
            return is_executable_file(&path)
                .then(|| super::discovery::verify_vendor_signed_browser(&path))
                .flatten()
                .map(|v| {
                    let bound = std::fs::canonicalize(&path).unwrap_or(path);
                    (bound, v.label)
                });
        }
        if self.effective_disable_vendor_discovery(env) {
            return None;
        }
        // Respect explicit Chromium executable overrides (e.g. offline test fixtures) without
        // unexpectedly launching a system-installed browser binary.
        if self.config.executable_override.is_some() || env.path("CF4_BROWSER_EXECUTABLE").is_some() {
            return None;
        }
        discover_system_vendor_browser(env)
    }

    fn resolve_persistent_browser_for_status(&self, env: &Env, rt: &DiscoveredRuntime) -> PersistentBrowserSelection {
        let profile_dir = rt.browser_root.join(HOST_PROFILE_DIR);
        if profile_dir.is_dir() {
            match validate_profile_binding_with(&rt.browser_root, &profile_dir, |p| self.verify_vendor_binary(p)) {
                Ok(Some(binding)) => {
                    let notice = match binding.kind {
                        PersistentBrowserKind::VendorSigned => VENDOR_SIGNED_NOTICE,
                        PersistentBrowserKind::CftTrustedOnly => CFT_PERSISTENT_NOTICE,
                        PersistentBrowserKind::Unavailable => unreachable!(),
                    };
                    return PersistentBrowserSelection {
                        kind: binding.kind,
                        executable: Some(binding.executable_path),
                        label: Some(binding.product_label),
                        notice: Some(notice.to_owned()),
                    };
                }
                Ok(None) => {}
                Err(invalid) => {
                    return PersistentBrowserSelection {
                        kind: PersistentBrowserKind::Unavailable,
                        executable: None,
                        label: invalid.label,
                        notice: Some(invalid.message),
                    };
                }
            }
        }

        if let Some((path, label)) = self.find_vendor_signed_browser(env) {
            return PersistentBrowserSelection {
                kind: PersistentBrowserKind::VendorSigned,
                executable: Some(path),
                label: Some(label.to_owned()),
                notice: Some(VENDOR_SIGNED_NOTICE.to_owned()),
            };
        }

        if let Some(cft_path) = rt.browser_executable.as_ref() {
            return PersistentBrowserSelection {
                kind: PersistentBrowserKind::CftTrustedOnly,
                executable: Some(cft_path.clone()),
                label: Some(CFT_PERSISTENT_LABEL.to_owned()),
                notice: Some(CFT_PERSISTENT_NOTICE.to_owned()),
            };
        }

        PersistentBrowserSelection {
            kind: PersistentBrowserKind::Unavailable,
            executable: None,
            label: None,
            notice: None,
        }
    }

    fn resolve_and_bind_persistent_executable(
        &self,
        env: &Env,
        rt: &DiscoveredRuntime,
        profile_dir: &Path,
    ) -> Result<Option<PathBuf>, BrowserEngineError> {
        match validate_profile_binding_with(&rt.browser_root, profile_dir, |p| self.verify_vendor_binary(p)) {
            Ok(Some(binding)) => return Ok(Some(binding.executable_path)),
            Ok(None) => {}
            Err(invalid) => return Err(BrowserEngineError::Unavailable(invalid.message)),
        }

        let selected = if let Some((path, label)) = self.find_vendor_signed_browser(env) {
            Some((PersistentBrowserKind::VendorSigned, path, label.to_owned()))
        } else {
            rt.browser_executable
                .as_ref()
                .map(|path| (PersistentBrowserKind::CftTrustedOnly, path.clone(), CFT_PERSISTENT_LABEL.to_owned()))
        };

        let Some((kind, executable_path, product_label)) = selected else {
            return Ok(None);
        };

        ensure_private_dir(profile_dir).map_err(|e| {
            BrowserEngineError::Internal(format!("failed to prepare persistent profile directory: {e}"))
        })?;
        let binding =
            BrowserProfileBinding { version: 1, kind, executable_path: executable_path.clone(), product_label };
        #[cfg(test)]
        if let Some(hook) = self.config.before_profile_binding_write {
            hook(profile_dir);
        }
        write_profile_binding(&rt.browser_root, profile_dir, &binding).map_err(BrowserEngineError::Internal)?;
        Ok(Some(executable_path))
    }

    fn verify_profile_binding_available_inner(&self, browser_root: &Path, profile_dir: &Path) -> Result<(), String> {
        validate_profile_binding_with(browser_root, profile_dir, |p| self.verify_vendor_binary(p))
            .map(|_| ())
            .map_err(|err| err.message)
    }

    fn runtime_status_in_env_inner(
        &self,
        env: &Env,
        disposable_verified: bool,
        ignore_provisioning_flag: bool,
    ) -> BrowserRuntimeStatusView {
        let rt = self.discover(env);
        let mut persistent = self.resolve_persistent_browser_for_status(env, &rt);
        if persistent.kind == PersistentBrowserKind::VendorSigned {
            if let Some(major) = persistent.executable.as_deref().and_then(chrome_major_version) {
                persistent.notice = Some(format!("Version {major}. {VENDOR_SIGNED_NOTICE}"));
            }
        }

        let build = |state: BrowserRuntimeState,
                     can_auto_provision: bool,
                     verified: bool,
                     manual_prerequisite: Option<String>,
                     detail: Option<String>| BrowserRuntimeStatusView {
            state,
            can_auto_provision,
            pinned_playwright_version: PINNED_PLAYWRIGHT_VERSION.to_owned(),
            installed_playwright_version: rt.installed_playwright_version.clone(),
            expected_chromium_revision: rt.expected_chromium_revision.clone(),
            installed_chromium_revision: rt.installed_chromium_revision.clone(),
            persistent_browser_kind: persistent.kind,
            persistent_browser_label: persistent.label.clone(),
            persistent_browser_notice: persistent.notice.clone(),
            disposable_verified: verified,
            manual_prerequisite,
            detail,
        };

        if !ignore_provisioning_flag && self.provisioning.load(Ordering::SeqCst) {
            return build(BrowserRuntimeState::Provisioning, false, false, None, Some(self.current_provision_detail()));
        }

        if let Some(failed_detail) = self.active_provision_failure(env) {
            let can_retry = rt.node_bin.is_some() && rt.npm_runner.is_some();
            let prereq = if rt.node_bin.is_none() {
                Some(node_manual_prerequisite(rt.node_issue.as_ref()))
            } else if rt.npm_runner.is_none() {
                Some(npm_manual_prerequisite())
            } else {
                None
            };
            return build(BrowserRuntimeState::Failed, can_retry, false, prereq, Some(failed_detail));
        }

        if rt.test_adapter_script().is_some() && rt.node_bin.is_some() {
            return build(BrowserRuntimeState::Ready, false, disposable_verified, None, None);
        }

        if rt.node_bin.is_none() {
            let detail = match rt.node_issue.as_ref() {
                Some(NodeIssue::TooOld { detected }) => format!(
                    "Found Node.js {detected}, but ConsensFlow Browser Use requires Node.js {MIN_NODE_MAJOR_VERSION} or newer."
                ),
                _ => format!("Node.js {MIN_NODE_MAJOR_VERSION} or newer was not found on this host."),
            };
            return build(
                BrowserRuntimeState::MissingNode,
                false,
                false,
                Some(node_manual_prerequisite(rt.node_issue.as_ref())),
                Some(detail),
            );
        }

        if rt.playwright_module.is_some() && rt.browser_executable.is_some() && !rt.revision_mismatch {
            if self.manages_playwright(env)
                && rt.installed_lighthouse_version.as_deref() != Some(PINNED_LIGHTHOUSE_VERSION)
            {
                let last_error = self.last_lighthouse_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                let detail = match last_error.as_deref() {
                    Some(hint) => format!(
                        "Lighthouse could not be installed: {hint}. The browser works. Repair runtime tries again."
                    ),
                    None => "Page checks with Lighthouse are not installed. Repair runtime adds them.".to_owned(),
                };
                return build(
                    BrowserRuntimeState::Ready,
                    rt.npm_runner.is_some(),
                    disposable_verified,
                    None,
                    Some(detail),
                );
            }
            return build(BrowserRuntimeState::Ready, false, disposable_verified, None, None);
        }

        if rt.revision_mismatch {
            let can_auto = rt.npm_runner.is_some();
            let prereq = if can_auto { None } else { Some(npm_manual_prerequisite()) };
            return build(
                BrowserRuntimeState::RevisionMismatch,
                can_auto,
                false,
                prereq,
                Some(revision_mismatch_detail(&rt)),
            );
        }

        if rt.npm_runner.is_none() {
            return build(
                BrowserRuntimeState::MissingNpm,
                false,
                false,
                Some(npm_manual_prerequisite()),
                Some("npm was not found on this host alongside Node.js.".to_owned()),
            );
        }

        if rt.playwright_module.is_none() {
            return build(
                BrowserRuntimeState::MissingRuntime,
                true,
                false,
                None,
                Some(
                    "ConsensFlow's host-private browser runtime is not installed yet. Select Install runtime in Host Settings to install it automatically."
                        .to_owned(),
                ),
            );
        }

        build(
            BrowserRuntimeState::MissingBrowser,
            true,
            false,
            None,
            Some(
                "ConsensFlow's managed Chrome for Testing binary is not installed yet. Select Install runtime in Host Settings to install it automatically."
                    .to_owned(),
            ),
        )
    }

    fn record_provision_failure(&self, env: &Env, message: String) {
        let fp = self.runtime_fingerprint_in_env(env);
        let clean = sanitize_error_message(&message);
        *self.last_provision_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = Some((fp, clean));
    }

    fn active_provision_failure(&self, env: &Env) -> Option<String> {
        let current_fp = self.runtime_fingerprint_in_env(env);
        let mut guard = self.last_provision_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        match guard.as_ref() {
            Some((failed_fp, msg)) if failed_fp == &current_fp => Some(msg.clone()),
            Some(_) => {
                *guard = None;
                None
            }
            None => None,
        }
    }
}

fn revision_mismatch_detail(rt: &DiscoveredRuntime) -> String {
    match rt.expected_chromium_revision.as_deref() {
        Some(expected) => {
            let installed = rt.installed_chromium_revision.as_deref().unwrap_or("unknown");
            format!(
                "Installed Chrome for Testing revision ({installed}) does not match expected revision ({expected}). Select Repair runtime in Host Settings to align the browser runtime."
            )
        }
        None => "ConsensFlow's browser runtime metadata (browsers.json) is missing or unreadable. Select Repair runtime in Host Settings to align the browser runtime."
            .to_owned(),
    }
}

fn resolve_adapter_script(rt: &DiscoveredRuntime) -> Result<PathBuf, BrowserEngineError> {
    match rt.test_adapter_script() {
        Some(custom) => Ok(custom.to_path_buf()),
        None => materialize_adapter_script(&rt.browser_root)
            .map_err(|e| BrowserEngineError::Internal(format!("failed to materialize browser adapter script: {e}"))),
    }
}

impl BrowserEngine for PlaywrightLibraryEngine {
    fn probe(&self) -> BrowserEngineProbe {
        let env = self.config.env_override.clone().unwrap_or_else(Env::from_process);
        self.probe_in_env(&env)
    }

    fn probe_in_env(&self, env: &Env) -> BrowserEngineProbe {
        let rt = self.discover(env);

        if rt.node_bin.is_none() {
            let detail = match rt.node_issue {
                Some(NodeIssue::TooOld { ref detected }) => format!(
                    "Found Node.js {detected}, but ConsensFlow Browser Use requires Node.js {MIN_NODE_MAJOR_VERSION} or newer."
                ),
                _ => format!(
                    "Node.js (>={MIN_NODE_MAJOR_VERSION}) was not found on this host (or binary is not usable). Install Node.js {MIN_NODE_MAJOR_VERSION} or newer."
                ),
            };
            return BrowserEngineProbe {
                available: false,
                engine_name: ENGINE_NAME.to_owned(),
                browser_version: rt.browser_version,
                detail: Some(detail),
            };
        }

        if rt.test_adapter_script().is_some() {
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
                detail: Some(
                    "CF4-provisioned Playwright library was not found on this host. Set up Browser Use from Host Settings."
                        .to_owned(),
                ),
            };
        }

        if rt.revision_mismatch {
            return BrowserEngineProbe {
                available: false,
                engine_name: ENGINE_NAME.to_owned(),
                browser_version: None,
                detail: Some(revision_mismatch_detail(&rt)),
            };
        }

        if rt.browser_executable.is_none() {
            return BrowserEngineProbe {
                available: false,
                engine_name: ENGINE_NAME.to_owned(),
                browser_version: None,
                detail: Some(
                    "CF4-managed Chromium browser binary was not found on this host (personal Chrome profiles are intentionally never used). Set up Browser Use from Host Settings."
                        .to_owned(),
                ),
            };
        }

        BrowserEngineProbe {
            available: true,
            engine_name: ENGINE_NAME.to_owned(),
            browser_version: rt.browser_version,
            detail: None,
        }
    }

    fn runtime_status_in_env(&self, env: &Env, disposable_verified: bool) -> BrowserRuntimeStatusView {
        self.runtime_status_in_env_inner(env, disposable_verified, false)
    }

    fn runtime_status_after_provision(
        &self,
        env: &Env,
        disposable_verified: bool,
        guard: &ProvisionLockGuard,
    ) -> BrowserRuntimeStatusView {
        self.runtime_status_in_env_inner(env, disposable_verified, guard.holds(&self.provisioning))
    }

    fn requires_initialized_profile_storage(&self) -> bool {
        true
    }

    fn verify_profile_binding_available(&self, browser_root: &Path, profile_dir: &Path) -> Result<(), String> {
        self.verify_profile_binding_available_inner(browser_root, profile_dir)
    }

    fn acquire_provision_lock(&self) -> Result<ProvisionLockGuard, BrowserProvisionError> {
        if self.provisioning.compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst).is_err() {
            return Err(BrowserProvisionError::Busy(
                "browser runtime setup is already running on this host".to_owned(),
            ));
        }
        Ok(ProvisionLockGuard::new(Arc::clone(&self.provisioning)).with_detail(Arc::clone(&self.provision_detail)))
    }

    fn provision_in_env_locked(
        &self,
        env: &Env,
        guard: &ProvisionLockGuard,
    ) -> Result<BrowserEngineProbe, BrowserProvisionError> {
        let local_guard;
        let guard = if guard.holds(&self.provisioning) {
            guard
        } else {
            local_guard = self.acquire_provision_lock()?;
            &local_guard
        };

        // A failed self-test can leave all files present. Read its status before clearing the error.
        let ready = self.runtime_status_in_env_inner(env, false, true).state == BrowserRuntimeState::Ready;
        let rt = self.discover(env);
        let probe = if ready {
            guard.mark_repair_only();
            self.probe_in_env(env)
        } else {
            *self.last_provision_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            if let Err(err) = provision_runtime_and_browser(
                &rt,
                self.config.playwright_module_override.as_deref(),
                env,
                self.config.provision_timeout_override,
                Some(&|detail| guard.set_detail(Some(detail))),
            ) {
                if let BrowserProvisionError::Failed(ref msg) = err {
                    self.record_provision_failure(env, msg.clone());
                }
                return Err(err);
            }

            // The freshly unpacked browser's first launch gets the cold-start budget.
            guard.set_detail(Some("Step 3 of 4: Running browser self-test…".to_owned()));
            let probe = self.self_test_in_env_with_timeout(env, self.provision_self_test_timeout());
            if !probe.available {
                let msg =
                    probe.detail.unwrap_or_else(|| "browser runtime self-test failed after provisioning".to_owned());
                self.record_provision_failure(env, msg.clone());
                return Err(BrowserProvisionError::Failed(msg));
            }
            probe
        };

        if self.manages_playwright(env) {
            guard.set_detail(Some(format!("Step 4 of 4: Installing Lighthouse {PINNED_LIGHTHOUSE_VERSION}…")));
            let result = provision_lighthouse(&rt, env, self.config.provision_timeout_override);
            *self.last_lighthouse_error.lock().unwrap_or_else(std::sync::PoisonError::into_inner) =
                result.err().map(|why| sanitize_error_message(&why));
        }
        Ok(probe)
    }

    /// Runs the disposable self-test with the warm `Verify` budget ([`SELF_TEST_TIMEOUT`]).
    fn self_test_in_env(&self, env: &Env) -> BrowserEngineProbe {
        self.self_test_in_env_with_timeout(env, self.self_test_timeout())
    }

    /// Computes a stable SHA-256 fingerprint over resolved Node, Playwright module/version,
    /// `browsers.json` expected revision, managed Chromium binary, optional adapter override,
    /// and embedded `browser-adapter.mjs`.
    fn runtime_fingerprint_in_env(&self, env: &Env) -> String {
        let rt = self.discover(env);
        let mut hasher = Sha256::new();
        hasher.update(b"cf4-browser-rt-v2\n");
        hasher.update(b"adapter:");
        hasher.update(ADAPTER_SCRIPT_SOURCE.as_bytes());
        hasher.update(b"\n");

        hash_file_meta(&mut hasher, "node", rt.node_bin.as_deref());
        if let Some(nv) = &rt.node_version {
            hasher.update(b"node-version:");
            hasher.update(nv.as_bytes());
            hasher.update(b"\n");
        }
        hash_file_meta(&mut hasher, "override-script", rt.test_adapter_script());
        hash_file_meta(&mut hasher, "playwright", rt.playwright_module.as_deref());
        if let Some(pkg_ver) = &rt.installed_playwright_version {
            hasher.update(b"playwright-version:");
            hasher.update(pkg_ver.as_bytes());
            hasher.update(b"\n");
        }
        if let Some(exp_rev) = &rt.expected_chromium_revision {
            hasher.update(b"expected-chromium-rev:");
            hasher.update(exp_rev.as_bytes());
            hasher.update(b"\n");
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

    fn persistent_browser_disclosure_in_env(
        &self,
        env: &Env,
    ) -> (Option<PersistentBrowserKind>, Option<String>, Option<String>) {
        let rt = self.discover(env);
        let persistent = self.resolve_persistent_browser_for_status(env, &rt);
        (Some(persistent.kind), persistent.label, persistent.notice)
    }

    fn persistent_runtime_ready_in_env(&self, env: &Env) -> Result<(), String> {
        let rt = self.discover(env);
        if rt.node_bin.is_none() {
            return Err(self
                .probe_in_env(env)
                .detail
                .unwrap_or_else(|| format!("Node.js (>={MIN_NODE_MAJOR_VERSION}) was not found on this host.")));
        }
        if rt.test_adapter_script().is_some() {
            return Ok(());
        }
        if rt.playwright_module.is_none() {
            return Err(
                "CF4-provisioned Playwright library was not found on this host. Set up Browser Use from Host Settings."
                    .to_owned(),
            );
        }
        let persistent = self.resolve_persistent_browser_for_status(env, &rt);
        if persistent.executable.is_some() {
            return Ok(());
        }
        Err(persistent.notice.unwrap_or_else(|| {
            "No supported browser binary is installed on this host. Install Chrome, Edge, or Brave, or set up Browser Use from Host Settings."
                .to_owned()
        }))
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
                let profile_dir = launch.profile_dir.as_deref().ok_or_else(|| {
                    BrowserEngineError::Refused(
                        "manual sign-in requires a host-managed persistent profile directory".to_owned(),
                    )
                })?;
                let executable = self
                    .resolve_and_bind_persistent_executable(env, &rt, profile_dir)
                    // Profile preparation and binding finish before ManualOnly
                    // can spawn. These errors may release this launch's reservation.
                    .map_err(|error| match error {
                        BrowserEngineError::Internal(detail) => BrowserEngineError::Unavailable(detail),
                        other => other,
                    })?
                    .ok_or_else(|| {
                        BrowserEngineError::Unavailable(
                            "no supported persistent browser binary is installed on this host (install Chrome, Edge, or Brave, or set up ConsensFlow Browser Use)"
                                .to_owned(),
                        )
                    })?;
                let session = ManualBrowserSession::spawn(
                    &executable,
                    profile_dir,
                    &launch,
                    &rt.browser_root,
                    env,
                    display,
                    allow_no_sandbox,
                )?;
                Ok(Box::new(session))
            }
            BrowserLaunchMode::Disposable => {
                // Disposable (`Verify` & `Isolated`) ALWAYS uses CF4-managed revision-matched CfT.
                let probe = self.probe_in_env(env);
                if !probe.available {
                    return Err(BrowserEngineError::Unavailable(
                        probe.detail.unwrap_or_else(|| "Playwright library adapter is unavailable".to_owned()),
                    ));
                }
                let node_bin = rt
                    .node_bin
                    .clone()
                    .ok_or_else(|| BrowserEngineError::Unavailable("Node.js runtime not found".to_owned()))?;
                let script_path = resolve_adapter_script(&rt)?;
                let session = PipeBrowserSession::spawn_with_timeout(
                    &node_bin,
                    &script_path,
                    &rt,
                    rt.browser_executable.as_deref(),
                    &launch,
                    env,
                    allow_no_sandbox,
                    INIT_TIMEOUT,
                )?;
                Ok(Box::new(session))
            }
            BrowserLaunchMode::ControlledPersistent => {
                let profile_dir = launch.profile_dir.as_deref().ok_or_else(|| {
                    BrowserEngineError::Refused(
                        "controlled persistent browser requires a host-managed persistent profile directory".to_owned(),
                    )
                })?;
                let node_bin = rt.node_bin.clone().ok_or_else(|| {
                    BrowserEngineError::Unavailable(format!(
                        "Node.js (>={MIN_NODE_MAJOR_VERSION}) runtime not found on this host"
                    ))
                })?;
                if rt.test_adapter_script().is_none() && rt.playwright_module.is_none() {
                    return Err(BrowserEngineError::Unavailable(
                        "CF4-provisioned Playwright library was not found on this host".to_owned(),
                    ));
                }
                let persistent_executable = self.resolve_and_bind_persistent_executable(env, &rt, profile_dir)?;
                if rt.test_adapter_script().is_none() && persistent_executable.is_none() {
                    return Err(BrowserEngineError::Unavailable(
                        "no supported persistent browser binary is installed on this host".to_owned(),
                    ));
                }
                let script_path = resolve_adapter_script(&rt)?;
                let session = PipeBrowserSession::spawn_with_timeout(
                    &node_bin,
                    &script_path,
                    &rt,
                    persistent_executable.as_deref(),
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
    completed_count: Option<u32>,
    #[serde(default)]
    failed_index: Option<u32>,
    #[serde(default)]
    failed_ref: Option<String>,
    #[serde(default)]
    field_results: Option<Vec<BrowserFillFieldResult>>,
    /// Name of the file a download saved in the folder it was given.
    #[serde(default)]
    download_name: Option<String>,
}

enum RpcOutcome {
    Reply(RpcResponse),
    Cancelled,
    Closed,
}

/// Live host-private stdio JSON-RPC session with non-blocking out-of-band cancellation.
pub struct PipeBrowserSession {
    target: BrowserTarget,
    browser_root: PathBuf,
    lighthouse_module: Option<PathBuf>,
    /// Private to this session, and removed when it closes.
    temp_dir: PathBuf,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    stdin: Mutex<Option<ChildStdin>>,
    pending: Arc<Mutex<HashMap<u64, mpsc::SyncSender<RpcOutcome>>>>,
    child: Mutex<Option<TrackedChild>>,
    stderr_tail: Arc<Mutex<String>>,
}

/// Maximum Unix `TMPDIR` length for a Chromium adapter session directory.
/// Chromium appends `/org.chromium.Chromium.XXXXXX/SingletonSocket` (45 bytes), and Unix
/// `sockaddr_un.sun_path` is capped at 104 bytes on macOS and 108 bytes on Linux (`56 + 45 = 101`).
#[cfg(unix)]
const MAX_UNIX_SESSION_TMP_LEN: usize = 56;

/// Creates a brand-new `0700` directory atomically (`recursive(false)`), failing with
/// `AlreadyExists` rather than reusing any pre-existing directory or symlink.
pub(super) fn create_new_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

/// Creates a private per-session `TMPDIR` for a Playwright/Chromium adapter child.
/// Keeps it inside `<browser_root>/tmp/s-<12hex>` when short enough for Chromium's Unix
/// `SingletonSocket`, falling back on Unix to a short `0700` `cf4b-<12hex>` directory under
/// `std::env::temp_dir()` or `/tmp` when `<browser_root>/tmp/s-<12hex>` would exceed `sun_path`.
pub(super) fn create_session_temp_dir(browser_root: &Path) -> std::io::Result<PathBuf> {
    let preferred_parent = browser_root.join("tmp");
    let use_short_fallback = {
        #[cfg(unix)]
        {
            preferred_parent.join("s-000000000000").as_os_str().len() > MAX_UNIX_SESSION_TMP_LEN
        }
        #[cfg(not(unix))]
        {
            false
        }
    };

    if !use_short_fallback {
        ensure_private_dir(&preferred_parent)?;
    }

    #[cfg(unix)]
    let fallback_parent = if use_short_fallback {
        let sys_tmp = std::env::temp_dir();
        if sys_tmp.join("cf4b-000000000000").as_os_str().len() <= MAX_UNIX_SESSION_TMP_LEN {
            sys_tmp
        } else {
            PathBuf::from("/tmp")
        }
    } else {
        PathBuf::new()
    };

    for _ in 0..8 {
        let short = &uuid::Uuid::new_v4().simple().to_string()[..12];
        #[cfg(unix)]
        let candidate = if use_short_fallback {
            fallback_parent.join(format!("cf4b-{short}"))
        } else {
            preferred_parent.join(format!("s-{short}"))
        };
        #[cfg(not(unix))]
        let candidate = preferred_parent.join(format!("s-{short}"));

        match create_new_private_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(err) => return Err(err),
        }
    }

    Err(std::io::Error::new(
        std::io::ErrorKind::AlreadyExists,
        "exhausted retries creating unique private browser session temp directory",
    ))
}

impl PipeBrowserSession {
    #[allow(clippy::too_many_arguments)]
    fn spawn_with_timeout(
        node_bin: &Path,
        script_path: &Path,
        rt: &DiscoveredRuntime,
        executable_path: Option<&Path>,
        launch: &BrowserLaunchRequest,
        env: &Env,
        allow_no_sandbox: bool,
        init_timeout: Duration,
    ) -> Result<Self, BrowserEngineError> {
        let browser_root = &rt.browser_root;
        prune_downloads(browser_root);
        let temp_dir = create_session_temp_dir(browser_root)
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

        let mut tracked = match spawn_tracked(TrackedSpawn {
            kind,
            program: node_bin.to_path_buf(),
            args: vec![script_path.as_os_str().to_os_string()],
            cwd: Some(temp_dir.clone()),
            env: child_env,
            clear_env: true,
            stdio: SpawnStdio::PipedAll,
            hide_window: true,
            browser_root: browser_root.to_path_buf(),
            owned_temp_root: Some(temp_dir.clone()),
        }) {
            Ok(tracked) => tracked,
            Err(e) => {
                let _ = remove_owned_temp_dir(browser_root, &temp_dir);
                return Err(BrowserEngineError::Unavailable(format!("failed to start browser adapter: {e}")));
            }
        };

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
            browser_root: browser_root.to_path_buf(),
            lighthouse_module: rt.lighthouse_module.clone(),
            temp_dir,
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
            "sessionKey": launch.session_key,
            "profileDir": launch.profile_dir.as_ref().map(|p| p.to_string_lossy().into_owned()),
            "executablePath": executable_path.map(|p| p.to_string_lossy().into_owned()),
            "playwrightModule": rt.playwright_module.as_deref().map(Path::to_string_lossy),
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

impl PipeBrowserSession {
    /// `detail` for an isolated session; fixed words for a signed-in one.
    fn internal_error(&self, detail: impl std::fmt::Display) -> BrowserEngineError {
        BrowserEngineError::Internal(match self.target {
            BrowserTarget::Authenticated => "authenticated browser action failed".to_owned(),
            BrowserTarget::Isolated => detail.to_string(),
        })
    }

    fn take_screenshot(&self, scope: u64, action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
        let path = self.temp_dir.join(format!("page-{}.png", uuid::Uuid::new_v4().simple()));
        let params = serde_json::json!({ "scope": scope, "action": action, "imagePath": path });
        let taken = self.call_perform(params, action);
        let file = std::fs::File::open(&path);
        let _ = std::fs::remove_file(&path);
        let (mut result, _) = taken?;
        if result.ok {
            let image = file.map_err(|_| "the page picture was not saved".to_owned());
            let image = image.and_then(|file| bounded_image(BufReader::new(file)));
            result.image = Some(image.map_err(|why| self.internal_error(why))?);
        }
        Ok(result)
    }

    fn download(&self, scope: u64, action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
        let dir = create_download_dir(&self.browser_root)
            .map_err(|_| self.internal_error("the download folder could not be created"))?;
        let params = serde_json::json!({ "scope": scope, "action": action, "downloadDir": dir });
        let saved = self.call_perform(params, action).map(|(mut result, file_name)| {
            result.download = file_name.and_then(|name| saved_download(&dir, &name));
            result
        });
        if !saved.as_ref().is_ok_and(|result| result.download.is_some()) {
            let _ = std::fs::remove_dir_all(&dir);
        }
        saved
    }

    /// Runs `perform` in the adapter: its result, and the name of the file it saved, if any.
    fn call_perform(
        &self,
        params: serde_json::Value,
        action: &BrowserAction,
    ) -> Result<(BrowserActionResult, Option<String>), BrowserEngineError> {
        let reply = self.call_rpc("perform", params, PERFORM_TIMEOUT)?;
        let parsed: AdapterPerformReply = serde_json::from_value(reply)
            .map_err(|e| self.internal_error(format_args!("invalid adapter action reply: {e}")))?;

        let raw = BrowserActionResult {
            ok: parsed.ok,
            target: self.target,
            tab_ref: parsed.tab_ref,
            open_tabs: parsed.open_tabs,
            url: parsed.url,
            title: parsed.title,
            observation: parsed.observation,
            failure: parsed.failure,
            completed_count: parsed.completed_count,
            failed_index: parsed.failed_index,
            failed_ref: parsed.failed_ref,
            field_results: parsed.field_results,
            image: None,
            download: None,
        };
        Ok((sanitize_action_result(raw, self.target, &typed_inputs(action)), parsed.download_name))
    }
}

impl OwnedBrowserSession for PipeBrowserSession {
    fn perform(&self, action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
        self.perform_in_scope(0, action)
    }

    fn perform_in_scope(&self, scope: u64, action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
        match action {
            BrowserAction::Screenshot { .. } => self.take_screenshot(scope, action),
            BrowserAction::Download { .. } => self.download(scope, action),
            _ => self
                .call_perform(serde_json::json!({ "scope": scope, "action": action }), action)
                .map(|(result, _)| result),
        }
    }

    fn close_scope(&self, scope: u64, deadline_ms: u64) -> Result<(), BrowserEngineError> {
        self.call_rpc("closeScope", serde_json::json!({ "scope": scope }), Duration::from_millis(deadline_ms)).map(drop)
    }

    fn diagnose(
        &self,
        kind: BrowserDiagnosticKind,
        url: Option<&str>,
    ) -> Result<BrowserDiagnosticResult, BrowserEngineError> {
        let params = serde_json::json!({
            "kind": kind,
            "url": url,
            "lighthouseModule": self.lighthouse_module.as_deref().map(Path::to_string_lossy),
        });
        let result_val = self.call_rpc("diagnose", params, DIAGNOSE_TIMEOUT)?;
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
        let stdin_closed = if let Ok(mut guard) = self.stdin.try_lock() { guard.take().is_some() } else { false };

        let mut child_guard = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(mut tracked) = child_guard.take() else {
            return Ok(if was_closed { BrowserShutdownState::AlreadyClosed } else { BrowserShutdownState::Closed });
        };

        let total_budget_ms = deadline_ms.clamp(200, 15_000);
        let started = Instant::now();
        let deadline = started + Duration::from_millis(total_budget_ms);
        let mut exited_on_eof = false;
        if stdin_closed {
            // Give the adapter a bounded orderly EOF grace window to finish
            // `rl.on("close") -> shutdownAndExit(0) -> context.close()` and flush Chromium cookies
            // cleanly WITHOUT receiving a competing `SIGTERM`, while reserving escalation room
            // inside the single absolute `deadline` for stuck adapters (`T-1717`, `T-1725`).
            let eof_grace_ms = (total_budget_ms.saturating_mul(2) / 3)
                .min(2_000)
                .min(total_budget_ms.saturating_sub(1_800).max(total_budget_ms / 3));
            let eof_deadline = (started + Duration::from_millis(eof_grace_ms)).min(deadline);
            loop {
                match tracked.child.try_wait() {
                    Ok(Some(_)) => {
                        exited_on_eof = true;
                        break;
                    }
                    Ok(None) => {
                        let now = Instant::now();
                        if now >= eof_deadline {
                            break;
                        }
                        let sleep_for = Duration::from_millis(20).min(eof_deadline.saturating_duration_since(now));
                        std::thread::sleep(sleep_for);
                    }
                    Err(_) => break,
                }
            }
        }

        // Even when the child exited cleanly during the EOF grace window, still call
        // `stop_tracked_child_until(..., false, deadline)` so `tree::end`, `identity_gone`,
        // temp-dir cleanup, and recovery-manifest removal confirm zero orphans under the SAME
        // single absolute deadline. Otherwise escalate with `graceful_first = true`.
        let state = stop_tracked_child_until(&mut tracked, !exited_on_eof, deadline);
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

const CREDENTIAL_STORE_DEFINITE_FAILURES: &[&[u8]] = &[
    b"encryption is not available",
    b"keychain not found",
    b"errsecnosuchkeychain",
    b"errsecinteractionnotallowed",
    b"errsecauthfailed",
    b"failed to initialize keychain",
    b"cannot access keychain",
    b"failed to initialize password store",
    b"password store failed",
    b"password-store failed",
    b"secret service is not available",
    b"failed to connect to secret service",
    b"failed to unlock secret service",
    b"cryptprotectdata failed",
    b"cryptunprotectdata failed",
    b"failed to initialize os_crypt",
    b"os_crypt initialization failed",
    b"os_crypt_failed",
    b"key storage initialization failed",
];

const CREDENTIAL_STORE_SUBSYSTEMS: &[&[u8]] = &[
    b"os_crypt",
    b"oscrypt",
    b"keychain",
    b"secret service",
    b"org.freedesktop.secrets",
    b"gnome-keyring",
    b"gnome keyring",
    b"kwallet",
    b"password store",
    b"password-store",
    b"dpapi",
];

const CREDENTIAL_STORE_FAILURE_WORDS: &[&[u8]] = &[
    b"fail",
    b"error",
    b"unavailable",
    b"denied",
    b"cannot",
    b"could not",
    b"unable",
    b"locked",
    b"not found",
    b"not available",
    b"rejected",
    b"refused",
    b"no such",
];

fn contains_subslice(haystack: &[u8], needle: &[u8]) -> bool {
    if needle.is_empty() {
        return true;
    }
    if needle.len() > haystack.len() {
        return false;
    }
    let first = needle[0];
    let mut pos = 0;
    let last_start = haystack.len() - needle.len();
    while pos <= last_start {
        if let Some(rel) = haystack[pos..=last_start].iter().position(|&b| b == first) {
            let start = pos + rel;
            if &haystack[start..start + needle.len()] == needle {
                return true;
            }
            pos = start + 1;
        } else {
            break;
        }
    }
    false
}

/// Scans one Chromium stderr line strictly in-memory for known OS credential-store / OSCrypt
/// initialization failures (`m-5361` E). Raw stderr text is NEVER stored, returned, or logged.
#[cfg(test)]
pub(crate) fn stderr_line_indicates_credential_store_failure(line: &str) -> bool {
    let lower = line.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    if CREDENTIAL_STORE_DEFINITE_FAILURES.iter().any(|needle| contains_subslice(bytes, needle)) {
        return true;
    }
    CREDENTIAL_STORE_SUBSYSTEMS.iter().any(|sub| contains_subslice(bytes, sub))
        && CREDENTIAL_STORE_FAILURE_WORDS.iter().any(|w| contains_subslice(bytes, w))
}

/// Scans `reader` using bounded overlapping chunk windows (constant memory, ZERO unscanned tail
/// on arbitrarily long lines) and flips `failed` if any line matches a Chromium OS credential-store
/// failure signature. Zeroes all scratch buffers before returning; returns `true` iff clean EOF
/// was reached with zero I/O errors.
pub(crate) fn scan_manual_stderr_stream<R: std::io::Read>(mut reader: R, failed: &AtomicBool) -> bool {
    let mut chunk = [0u8; MANUAL_STDERR_CHUNK_BYTES];
    let mut overlap: Vec<u8> = Vec::with_capacity(MANUAL_STDERR_OVERLAP_BYTES);
    let mut window: Vec<u8> = Vec::with_capacity(MANUAL_STDERR_OVERLAP_BYTES + MANUAL_STDERR_CHUNK_BYTES);
    let mut line_saw_subsystem = false;
    let mut line_saw_failure = false;

    let reached_eof = loop {
        match reader.read(&mut chunk) {
            Ok(0) => break true,
            Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break false,
            Ok(n) => {
                let mut rest = &chunk[..n];
                while !rest.is_empty() {
                    let (segment, ended_with_nl) = match rest.iter().position(|&b| b == b'\n') {
                        Some(pos) => {
                            let seg = &rest[..pos];
                            rest = &rest[pos + 1..];
                            (seg, true)
                        }
                        None => {
                            let seg = rest;
                            rest = &[];
                            (seg, false)
                        }
                    };

                    if !failed.load(Ordering::Relaxed) {
                        window.clear();
                        window.extend_from_slice(&overlap);
                        window.extend_from_slice(segment);
                        window.make_ascii_lowercase();

                        if CREDENTIAL_STORE_DEFINITE_FAILURES.iter().any(|p| contains_subslice(&window, p)) {
                            failed.store(true, Ordering::SeqCst);
                        } else {
                            if !line_saw_subsystem
                                && CREDENTIAL_STORE_SUBSYSTEMS.iter().any(|s| contains_subslice(&window, s))
                            {
                                line_saw_subsystem = true;
                            }
                            if !line_saw_failure
                                && CREDENTIAL_STORE_FAILURE_WORDS.iter().any(|w| contains_subslice(&window, w))
                            {
                                line_saw_failure = true;
                            }
                            if line_saw_subsystem && line_saw_failure {
                                failed.store(true, Ordering::SeqCst);
                            }
                        }

                        overlap.fill(0);
                        overlap.clear();
                        if ended_with_nl {
                            line_saw_subsystem = false;
                            line_saw_failure = false;
                        } else if !failed.load(Ordering::Relaxed) {
                            let keep_from = window.len().saturating_sub(MANUAL_STDERR_OVERLAP_BYTES);
                            overlap.extend_from_slice(&window[keep_from..]);
                        }
                        window.fill(0);
                        window.clear();
                    } else if ended_with_nl {
                        overlap.fill(0);
                        overlap.clear();
                        line_saw_subsystem = false;
                        line_saw_failure = false;
                    }
                }
                chunk.fill(0);
            }
        }
    };

    chunk.fill(0);
    overlap.fill(0);
    overlap.clear();
    window.fill(0);
    window.clear();
    reached_eof
}

/// Standalone CF4-managed browser launched directly for owner manual sign-in (`eval-bcu-04b`).
///
/// Zero Playwright driver, zero debugging pipe/port, zero automation/capture/tracing; stdin/stdout
/// discarded and stderr scanned strictly in-memory for static credential-store failure signatures
/// into a single boolean flag (never storing, returning, or logging raw stderr). Refuses all
/// `perform` and `diagnose` calls by construction.
pub struct ManualBrowserSession {
    child: Mutex<Option<TrackedChild>>,
    closed: AtomicBool,
    clean_exited: AtomicBool,
    credential_store_failed: Arc<AtomicBool>,
    scan_incomplete: Arc<AtomicBool>,
    stderr_eof: Arc<(Mutex<bool>, Condvar)>,
}

impl ManualBrowserSession {
    #[cfg(test)]
    pub(crate) fn for_scan_state_test(credential_store_failed: bool, scan_incomplete: bool, stderr_eof: bool) -> Self {
        Self {
            child: Mutex::new(None),
            closed: AtomicBool::new(false),
            clean_exited: AtomicBool::new(false),
            credential_store_failed: Arc::new(AtomicBool::new(credential_store_failed)),
            scan_incomplete: Arc::new(AtomicBool::new(scan_incomplete)),
            stderr_eof: Arc::new((Mutex::new(stderr_eof), Condvar::new())),
        }
    }

    pub(super) fn spawn(
        executable: &Path,
        profile_dir: &Path,
        launch: &BrowserLaunchRequest,
        browser_root: &Path,
        env: &Env,
        display: Option<&str>,
        allow_no_sandbox: bool,
    ) -> Result<Self, BrowserEngineError> {
        ensure_private_dir(profile_dir).map_err(|e| {
            BrowserEngineError::Unavailable(format!("failed to prepare persistent profile directory: {e}"))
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
        if let Some(target_url) = launch.url.as_deref() {
            args.push(OsString::from(target_url));
        }

        let child_env = build_clean_child_env(env, None, display);

        // BrowserService assigns a fresh non-secret launch identifier.
        // Never persist arbitrary session labels supplied by a direct engine caller.
        let record_id = match launch.session_key.strip_prefix("manual-") {
            Some(id) if uuid::Uuid::parse_str(id).is_ok() => launch.session_key.clone(),
            _ => format!("bp-{}", uuid::Uuid::new_v4().simple()),
        };
        let mut tracked = super::process::spawn_recorded(
            TrackedSpawn {
                kind: OwnedProcessKind::ManualBrowser,
                program: executable.to_path_buf(),
                args,
                cwd: None,
                env: child_env,
                clear_env: true,
                stdio: SpawnStdio::NullInOutPipedErr,
                hide_window: false,
                browser_root: browser_root.to_path_buf(),
                // NEVER set `owned_temp_root` to `profile_dir`: crash reconciliation must preserve profiles!
                owned_temp_root: None,
            },
            record_id,
        )
        .map_err(|err| match err {
            SpawnError::NotStarted(_) => BrowserEngineError::Unavailable("failed to launch CF4 manual browser".into()),
            SpawnError::AfterStart(_) => BrowserEngineError::ManualLaunchUnconfirmed,
        })?;

        let credential_store_failed = Arc::new(AtomicBool::new(false));
        let scan_incomplete = Arc::new(AtomicBool::new(false));
        let stderr_eof = Arc::new((Mutex::new(false), Condvar::new()));

        if let Some(err_stream) = tracked.child.stderr.take() {
            let failed_ref = Arc::clone(&credential_store_failed);
            let incomplete_ref = Arc::clone(&scan_incomplete);
            let eof_ref = Arc::clone(&stderr_eof);
            let spawn_res = std::thread::Builder::new().name("cf-browser-manual-err".to_owned()).spawn(move || {
                let reached_eof = scan_manual_stderr_stream(err_stream, &failed_ref);
                if !reached_eof {
                    incomplete_ref.store(true, Ordering::SeqCst);
                }
                let (lock, cvar) = &*eof_ref;
                let mut done = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                *done = true;
                cvar.notify_all();
            });
            if spawn_res.is_err() {
                scan_incomplete.store(true, Ordering::SeqCst);
                let (lock, cvar) = &*stderr_eof;
                *lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
                cvar.notify_all();
            }
        } else {
            scan_incomplete.store(true, Ordering::SeqCst);
            let (lock, cvar) = &*stderr_eof;
            *lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = true;
            cvar.notify_all();
        }

        Ok(Self {
            child: Mutex::new(Some(tracked)),
            closed: AtomicBool::new(false),
            clean_exited: AtomicBool::new(false),
            credential_store_failed,
            scan_incomplete,
            stderr_eof,
        })
    }

    fn wait_stderr_drain(&self, max_wait: Duration) -> bool {
        let (lock, cvar) = &*self.stderr_eof;
        let deadline = Instant::now() + max_wait;
        let mut done = lock.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while !*done {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                self.scan_incomplete.store(true, Ordering::SeqCst);
                return false;
            }
            let (next, _) = cvar.wait_timeout(done, rem).unwrap_or_else(std::sync::PoisonError::into_inner);
            done = next;
        }
        true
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

    fn is_running(&self) -> bool {
        if self.closed.load(Ordering::SeqCst) || self.clean_exited.load(Ordering::SeqCst) {
            return false;
        }
        let mut guard = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.as_mut().is_some_and(is_tracked_child_running)
    }

    fn focus_window(&self) -> Result<bool, BrowserEngineError> {
        let mut guard = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(tracked) = guard.as_mut() else {
            return Ok(false);
        };
        Ok(focus_tracked_child_window(tracked))
    }

    fn close_gracefully(&self, timeout_ms: u64) -> Result<CleanExitStatus, BrowserEngineError> {
        let mut guard = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(tracked) = guard.as_mut() else {
            self.wait_stderr_drain(Duration::from_millis(500));
            return Ok(if self.clean_exited.load(Ordering::SeqCst) {
                CleanExitStatus::CleanZero
            } else {
                CleanExitStatus::Interrupted { detail: "manual browser session was already terminated".to_owned() }
            });
        };
        let outcome = graceful_close_tracked_child(tracked, timeout_ms);
        if matches!(outcome, CleanExitStatus::CleanZero) {
            let _ = guard.take();
            self.closed.store(true, Ordering::SeqCst);
            self.clean_exited.store(true, Ordering::SeqCst);
            drop(guard);
            self.wait_stderr_drain(Duration::from_millis(500));
        } else if matches!(outcome, CleanExitStatus::Interrupted { .. }) {
            drop(guard);
            self.wait_stderr_drain(Duration::from_millis(250));
        }
        Ok(outcome)
    }

    fn wait_clean_exit(&self, timeout_ms: u64) -> Result<CleanExitStatus, BrowserEngineError> {
        let mut guard = self.child.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(tracked) = guard.as_mut() else {
            self.wait_stderr_drain(Duration::from_millis(500));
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
            drop(guard);
            self.wait_stderr_drain(Duration::from_millis(500));
        } else if matches!(outcome, CleanExitStatus::Interrupted { .. }) {
            drop(guard);
            self.wait_stderr_drain(Duration::from_millis(250));
        }
        Ok(outcome)
    }

    fn credential_store_failed(&self) -> bool {
        if self.closed.load(Ordering::SeqCst) || self.clean_exited.load(Ordering::SeqCst) {
            let _ = self.wait_stderr_drain(Duration::from_millis(250));
        }
        let eof_reached = *self.stderr_eof.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.credential_store_failed.load(Ordering::SeqCst)
            || self.scan_incomplete.load(Ordering::SeqCst)
            || !eof_reached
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn self_test_budgets_are_bounded_and_the_cold_start_one_is_longer() {
        let warm = if cfg!(windows) { Duration::from_secs(10) } else { Duration::from_secs(5) };
        assert_eq!(SELF_TEST_TIMEOUT, warm);
        assert_eq!(PROVISION_SELF_TEST_TIMEOUT, Duration::from_secs(20));
        let engine = PlaywrightLibraryEngine::new();
        assert_eq!(engine.self_test_timeout(), SELF_TEST_TIMEOUT);
        assert_eq!(engine.provision_self_test_timeout(), PROVISION_SELF_TEST_TIMEOUT);
    }

    /// `T-1729`: the self-test right after provisioning gets the cold-start budget, so a browser
    /// whose first launch is slow (Windows Defender unpacking it) still provisions, while a warm
    /// `Verify` keeps its tighter bound and a cold start past its own bound still fails.
    #[cfg(unix)]
    #[test]
    fn provisioning_self_test_uses_the_cold_start_budget_and_verify_keeps_the_warm_one() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("PATH", "/usr/bin:/bin")]);
        let executable = |path: &Path, body: &str| {
            std::fs::write(path, body).unwrap();
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
        };

        // An adapter whose `init` answers only after a slow first launch.
        let slow_adapter = tmp.path().join("slow-adapter.sh");
        executable(
            &slow_adapter,
            r#"#!/bin/sh
while IFS= read -r line; do
  id=$(printf '%s\n' "$line" | sed -n 's/.*"id":\([0-9][0-9]*\).*/\1/p')
  [ -z "$id" ] && id=1
  case "$line" in
    *'"method":"init"'*)
      sleep 1
      printf '{"id":%s,"ok":true,"result":{"ready":true}}\n' "$id"
      ;;
    *'"method":"close"'*)
      printf '{"id":%s,"ok":true,"result":{"closed":true}}\n' "$id"
      exit 0
      ;;
    *)
      printf '{"id":%s,"ok":true,"result":{}}\n' "$id"
      ;;
  esac
done
"#,
        );
        // An `npm` that installs a `playwright-core` whose CLI (run by `/bin/sh` as "node")
        // installs nothing and succeeds.
        let fake_npm = tmp.path().join("fake-npm.sh");
        executable(
            &fake_npm,
            r#"#!/bin/sh
set -eu
prefix=""
prev=""
for a in "$@"; do
  [ "$prev" = "--prefix" ] && prefix="$a"
  prev="$a"
done
if [ "$prev" = "lighthouse@12.8.2" ]; then
  mkdir -p "$prefix/node_modules/lighthouse/core"
  printf '{"version":"12.8.2"}\n' > "$prefix/node_modules/lighthouse/package.json"
  printf 'export default async () => ({});\n' > "$prefix/node_modules/lighthouse/core/index.js"
  exit 0
fi
mkdir -p "$prefix/node_modules/playwright-core"
printf 'exit 0\n' > "$prefix/node_modules/playwright-core/cli.js"
"#,
        );

        let engine_for = |root: &str, cold: Duration| {
            PlaywrightLibraryEngine::with_config(PlaywrightEngineConfig {
                env_override: Some(env.clone()),
                browser_root_override: Some(tmp.path().join(root)),
                node_override: Some(PathBuf::from("/bin/sh")),
                npm_override: Some(fake_npm.clone()),
                adapter_script_override: Some(slow_adapter.clone()),
                disable_vendor_discovery: true,
                provision_timeout_override: Some(Duration::from_secs(20)),
                self_test_timeout_override: Some(Duration::from_millis(150)),
                provision_self_test_timeout_override: Some(cold),
                ..PlaywrightEngineConfig::default()
            })
        };

        // Warm `Verify` enforces its tighter bound on the slow first launch.
        let engine = engine_for("cold-ok", Duration::from_secs(15));
        let warm = engine.self_test_in_env(&env);
        assert!(!warm.available, "warm self-test must time out within its bound: {warm:?}");
        assert!(warm.detail.as_deref().is_some_and(|d| d.contains("self-test failed")), "{warm:?}");

        // With a recorded failure even a discoverable adapter must run the full install.
        engine.record_provision_failure(&env, "previous self-test failed".to_owned());
        let provisioned = engine.provision_in_env(&env).expect("cold-start self-test must pass after provisioning");
        assert!(provisioned.available, "{provisioned:?}");
        assert!(tmp.path().join("cold-ok/runtime/node_modules/playwright-core/cli.js").is_file());
        assert!(tmp.path().join("cold-ok/lighthouse/.cf4-lighthouse-complete").is_file());
        assert!(engine.active_provision_failure(&env).is_none());

        // A cold start past its own bound still fails provisioning and is recorded as failed.
        let engine = engine_for("cold-too-short", Duration::from_millis(150));
        engine.record_provision_failure(&env, "previous self-test failed".to_owned());
        let err = engine.provision_in_env(&env).expect_err("cold-start budget must still be enforced");
        assert!(matches!(err, BrowserProvisionError::Failed(ref msg) if msg.contains("self-test")), "{err:?}");
        assert!(engine.active_provision_failure(&env).is_some());
        assert!(!tmp.path().join("cold-too-short/lighthouse").exists());
    }
}
