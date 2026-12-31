//! Choice B host-private browser runtime provisioning (`m-5361`, `m-5423`).
//!
//! Installs pinned `playwright-core` into `<browser_root>/runtime` and matching full Chrome for
//! Testing (`--no-shell`) into `<browser_root>/browsers` via tracked, bounded child processes
//! with verified process-tree teardown and recovery-manifest cleanup. Optional page checks
//! install into a separate npm prefix so npm cannot prune Playwright.

use std::ffi::OsString;
use std::io::{BufReader, Read};
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use cf_base::env::Env;

use super::discovery::{
    build_clean_child_env, build_npm_invocation, find_playwright_cli, is_nonempty_file, lighthouse_package,
    node_manual_prerequisite, npm_manual_prerequisite, npm_manual_prerequisite_for_lighthouse, DiscoveredNpm,
    DiscoveredRuntime, LIGHTHOUSE_COMPLETE,
};
use super::playwright::create_new_private_dir;
use super::process::{
    ensure_private_dir, spawn_tracked, stop_tracked_child, write_private_file_atomic, OwnedProcessKind, SpawnStdio,
    TrackedSpawn,
};
use super::sanitize::{sanitize_error_message, sanitize_installer_stderr, verify_path_under_root};
use super::{BrowserProvisionError, BrowserShutdownState};

/// Pinned `playwright-core` npm package version installed by Choice B provisioning (`m-5361`).
pub const PINNED_PLAYWRIGHT_VERSION: &str = "1.66.0";
/// Lighthouse 13 requires a newer Node than the host's supported Node 20.
pub const PINNED_LIGHTHOUSE_VERSION: &str = "12.8.2";

/// Bounded timeout for Choice B step 1 (`npm install playwright-core@...`).
const PROVISION_NPM_TIMEOUT: Duration = Duration::from_secs(180);
/// Bounded timeout for Choice B step 2 (`playwright-core install chromium --no-shell`).
const PROVISION_BROWSER_TIMEOUT: Duration = Duration::from_secs(300);
const PROVISION_LIGHTHOUSE_TIMEOUT: Duration = Duration::from_secs(300);
/// Name starts of the folders beside `lighthouse` that an install uses while it runs.
const LIGHTHOUSE_STAGING: &str = ".lighthouse-staging-";
const LIGHTHOUSE_PREVIOUS: &str = ".lighthouse-previous-";
/// Maximum stderr bytes buffered privately from a provisioning child for failure diagnostics.
const MAX_PROVISION_STDERR_BYTES: usize = 2048;
const MAX_PROGRESS_LINE_BYTES: usize = 512;

fn installer_failure_hint(tail: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(tail);
    let mut lines = text.lines();
    if tail.len() == MAX_PROVISION_STDERR_BYTES {
        // The first line may have lost its URL scheme or secret key at the tail boundary.
        lines.next();
    }
    lines.rev().map(str::trim).find(|line| !line.is_empty()).map(|line| sanitize_installer_stderr(line, 180))
}

/// Only accept Playwright's piped progress rows, e.g. `|■■■     |  40% of 162.3 MiB`.
fn download_percent(line: &str) -> Option<u8> {
    let (_, value) = line.strip_prefix('|')?.split_once('|')?;
    let (percent, size) = value.trim_start().split_once("% of ")?;
    if !percent.bytes().all(|b| b.is_ascii_digit()) || !size.starts_with(|c: char| c.is_ascii_digit()) {
        return None;
    }
    percent.parse().ok().filter(|&pct| pct <= 100)
}

/// Keep draining even for oversized or invalid lines. Only increasing percentages from the
/// primary archive cross the thread boundary, never URLs, paths or other installer output.
fn drain_download_progress(stdout: impl Read, mut report: impl FnMut(u8)) {
    let mut line = [0; MAX_PROGRESS_LINE_BYTES];
    let mut len = 0;
    let mut primary = true;
    let mut max_pct = None;
    for byte in BufReader::new(stdout).bytes().map_while(Result::ok) {
        if !matches!(byte, b'\r' | b'\n') {
            if let Some(slot) = line.get_mut(len) {
                *slot = byte;
            }
            len += 1;
            continue;
        }
        let bytes = line.get(..len);
        len = 0;
        let Some(text) = bytes.and_then(|b| std::str::from_utf8(b).ok()).map(str::trim) else {
            continue;
        };
        if let Some(archive) = text.strip_prefix("Downloading ") {
            primary = archive.starts_with("Chrome for Testing") || archive.starts_with("Chromium");
        } else if primary {
            if let Some(pct) = download_percent(text).filter(|pct| Some(*pct) > max_pct) {
                max_pct = Some(pct);
                report(pct);
            }
        }
    }
}

/// Installs pinned `playwright-core` into `<browser_root>/runtime` and its exact matching Chrome
/// for Testing binary into `<browser_root>/browsers`. Caller runs disposable `self_test_in_env`
/// afterwards before declaring success.
pub(crate) fn provision_runtime_and_browser(
    rt: &DiscoveredRuntime,
    playwright_module_override: Option<&Path>,
    env: &Env,
    timeout_override: Option<Duration>,
    on_progress: Option<&dyn Fn(String)>,
) -> Result<(), BrowserProvisionError> {
    let Some(ref node_bin) = rt.node_bin else {
        return Err(BrowserProvisionError::PrerequisiteMissing(node_manual_prerequisite(rt.node_issue.as_ref())));
    };
    let Some(ref npm_runner) = rt.npm_runner else {
        return Err(BrowserProvisionError::PrerequisiteMissing(npm_manual_prerequisite()));
    };

    let runtime_dir = rt.browser_root.join("runtime");
    let browsers_dir = rt.browser_root.join("browsers");
    ensure_private_dir(&runtime_dir).and_then(|()| ensure_private_dir(&browsers_dir)).map_err(|err| {
        BrowserProvisionError::Failed(format!("failed to prepare host-private browser directories: {err}"))
    })?;

    let browser_timeout = timeout_override.unwrap_or(PROVISION_BROWSER_TIMEOUT);

    // Step 1: Install pinned `playwright-core@<PINNED_PLAYWRIGHT_VERSION>` into `<browser_root>/runtime`.
    if let Some(report) = on_progress {
        report(format!("Step 1 of 4: Installing browser runtime (playwright-core {PINNED_PLAYWRIGHT_VERSION})…"));
    }
    install_npm_package(
        rt,
        node_bin,
        npm_runner,
        env,
        &runtime_dir,
        format!("playwright-core@{PINNED_PLAYWRIGHT_VERSION}"),
        timeout_override.unwrap_or(PROVISION_NPM_TIMEOUT),
    )
    .map_err(BrowserProvisionError::Failed)?;

    // Step 2: Locate `playwright-core/cli.js` and install matching full Chromium (`--no-shell`)
    // strictly into `<browser_root>/browsers`.
    let Some(cli_path) = find_playwright_cli(&rt.browser_root, playwright_module_override, env) else {
        return Err(BrowserProvisionError::Failed(
            "playwright-core CLI entry point was not found after runtime install".to_owned(),
        ));
    };

    let browser_args: Vec<OsString> = vec![
        cli_path.into_os_string(),
        OsString::from("install"),
        OsString::from("chromium"),
        OsString::from("--no-shell"),
    ];
    if let Some(report) = on_progress {
        report("Step 2 of 4: Downloading Chrome for Testing…".to_owned());
    }
    run_tracked_provisioning_step(
        "Chrome for Testing install",
        node_bin,
        browser_args,
        &rt.browser_root,
        env,
        node_bin.parent(),
        &[(OsString::from("PLAYWRIGHT_BROWSERS_PATH"), browsers_dir.as_os_str().to_os_string())],
        browser_timeout,
        on_progress,
    )
    .map_err(BrowserProvisionError::Failed)
}

/// Step 4 uses a separate prefix because a second `npm install --no-save` in the
/// runtime prefix would remove Playwright, even on an otherwise healthy host.
pub(crate) fn provision_lighthouse(
    rt: &DiscoveredRuntime,
    env: &Env,
    timeout_override: Option<Duration>,
) -> Result<(), String> {
    let (Some(node_bin), Some(npm_runner)) = (&rt.node_bin, &rt.npm_runner) else {
        return Err(npm_manual_prerequisite_for_lighthouse());
    };
    let prefix = rt.browser_root.join("lighthouse");
    verify_path_under_root(&rt.browser_root, &prefix)?;
    verify_path_under_root(&prefix, &prefix.join("node_modules"))?;
    if !rt.browser_root.exists() {
        ensure_private_dir(&rt.browser_root).map_err(|err| format!("failed to prepare browser directory: {err}"))?;
    }

    remove_lighthouse_leftovers(&rt.browser_root);

    // npm may leave the correct entry point and version behind on interruption.
    // Never install into a prefix that can be used by diagnostics.
    let staging = rt.browser_root.join(format!("{LIGHTHOUSE_STAGING}{}", uuid::Uuid::new_v4().simple()));
    create_new_private_dir(&staging).map_err(|err| format!("failed to stage Lighthouse: {err}"))?;
    let result = (|| {
        install_npm_package(
            rt,
            node_bin,
            npm_runner,
            env,
            &staging,
            format!("lighthouse@{PINNED_LIGHTHOUSE_VERSION}"),
            timeout_override.unwrap_or(PROVISION_LIGHTHOUSE_TIMEOUT),
        )?;
        verify_staged_lighthouse(&staging)?;
        write_private_file_atomic(&staging.join(LIGHTHOUSE_COMPLETE), PINNED_LIGHTHOUSE_VERSION.as_bytes())
            .map_err(|err| format!("failed to mark Lighthouse complete: {err}"))?;
        replace_lighthouse(&staging, &prefix)
    })();
    if result.is_err() {
        if let Err(err) = std::fs::remove_dir_all(&staging) {
            tracing::warn!(error = %err, "failed to clean Lighthouse staging directory");
        }
    }
    result
}

/// Removes what an install left behind when its host ended in the middle. The caller holds the
/// install lock, so nobody else uses these folders.
fn remove_lighthouse_leftovers(browser_root: &Path) {
    for entry in std::fs::read_dir(browser_root).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let is_leftover = name
            .to_str()
            .is_some_and(|name| name.starts_with(LIGHTHOUSE_STAGING) || name.starts_with(LIGHTHOUSE_PREVIOUS));
        if is_leftover && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
            if let Err(err) = std::fs::remove_dir_all(entry.path()) {
                tracing::warn!(error = %err, "failed to clean up after an interrupted Lighthouse install");
            }
        }
    }
}

fn verify_staged_lighthouse(staging: &Path) -> Result<(), String> {
    let modules = staging.join("node_modules");
    verify_path_under_root(staging, &modules)?;
    if !matches!(lighthouse_package(staging), Some((_, version)) if version == PINNED_LIGHTHOUSE_VERSION) {
        return Err(format!("npm did not install Lighthouse {PINNED_LIGHTHOUSE_VERSION}"));
    }

    // Some dependencies are loaded only when a check runs. Importing the entry point
    // alone misses an empty axe-core package. npm can hoist or nest dependencies.
    let package = modules.join("lighthouse");
    let manifest = std::fs::read(package.join("package.json")).map_err(|err| err.to_string())?;
    let manifest: serde_json::Value = serde_json::from_slice(&manifest).map_err(|err| err.to_string())?;
    if let Some(dependencies) = manifest["dependencies"].as_object() {
        let nested = package.join("node_modules");
        for name in dependencies.keys() {
            let installed = [&nested, &modules].iter().any(|dir| {
                let dep = dir.join(name);
                is_nonempty_file(&dep.join("package.json"))
                    && (name != "axe-core" || is_nonempty_file(&dep.join("axe.min.js")))
            });
            if !installed {
                return Err("npm left an incomplete Lighthouse dependency".to_owned());
            }
        }
    }
    Ok(())
}

/// Windows cannot rename over a populated directory. Keep the old tree until
/// the fully verified sibling is in place, restoring it if publication fails.
fn replace_lighthouse(staging: &Path, prefix: &Path) -> Result<(), String> {
    let backup = prefix.with_file_name(format!("{LIGHTHOUSE_PREVIOUS}{}", uuid::Uuid::new_v4().simple()));
    let had_previous = prefix.is_dir();
    if had_previous {
        std::fs::rename(prefix, &backup).map_err(|err| format!("failed to move previous Lighthouse aside: {err}"))?;
    }
    if let Err(err) = std::fs::rename(staging, prefix) {
        if had_previous {
            std::fs::rename(&backup, prefix).map_err(|restore| {
                format!("failed to publish Lighthouse ({err}) and restore the previous install ({restore})")
            })?;
        }
        return Err(format!("failed to publish Lighthouse: {err}"));
    }
    if had_previous {
        if let Err(err) = std::fs::remove_dir_all(&backup) {
            tracing::warn!(error = %err, "failed to clean previous Lighthouse directory");
        }
    }
    Ok(())
}

fn install_npm_package(
    rt: &DiscoveredRuntime,
    node_bin: &Path,
    npm_runner: &DiscoveredNpm,
    env: &Env,
    prefix: &Path,
    package: String,
    timeout: Duration,
) -> Result<(), String> {
    let args = vec![
        OsString::from("install"),
        OsString::from("--prefix"),
        prefix.as_os_str().to_os_string(),
        OsString::from("--no-audit"),
        OsString::from("--no-fund"),
        OsString::from("--no-save"),
        OsString::from("--ignore-scripts"),
        OsString::from(package),
    ];
    let (program, args) = build_npm_invocation(node_bin, npm_runner, args, env);
    run_tracked_provisioning_step(
        "npm runtime install",
        &program,
        args,
        &rt.browser_root,
        env,
        node_bin.parent(),
        &[(OsString::from("PLAYWRIGHT_SKIP_BROWSER_DOWNLOAD"), OsString::from("1"))],
        timeout,
        None,
    )
}

/// Runs one tracked Choice B provisioning child process with bounded timeout, drained stdio pipes,
/// verified process-tree teardown, and recovery-manifest cleanup (`browser/process.rs`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn run_tracked_provisioning_step(
    label: &str,
    program: &Path,
    args: Vec<OsString>,
    browser_root: &Path,
    env: &Env,
    prepend_path_dir: Option<&Path>,
    extra_env: &[(OsString, OsString)],
    timeout: Duration,
    on_download_progress: Option<&dyn Fn(String)>,
) -> Result<(), String> {
    let step_temp = browser_root.join("tmp").join(format!("prov-{}", uuid::Uuid::new_v4().simple()));
    ensure_private_dir(&step_temp).map_err(|e| format!("{label} failed to create temp dir: {e}"))?;

    let mut child_env = build_clean_child_env(env, Some(&step_temp), None);
    if let Some(bin_dir) = prepend_path_dir {
        if let Some((_, path_val)) = child_env.iter_mut().find(|(k, _)| k.eq_ignore_ascii_case("PATH")) {
            let mut entries = vec![bin_dir.to_path_buf()];
            entries.extend(std::env::split_paths(path_val.as_os_str()));
            if let Ok(joined) = std::env::join_paths(entries) {
                *path_val = joined;
            }
        }
    }
    for (ek, ev) in extra_env {
        child_env.retain(|(k, _)| !k.eq_ignore_ascii_case(ek));
        child_env.push((ek.clone(), ev.clone()));
    }

    let mut tracked = spawn_tracked(TrackedSpawn {
        kind: OwnedProcessKind::Provisioner,
        program: program.to_path_buf(),
        args,
        cwd: Some(step_temp.clone()),
        env: child_env,
        clear_env: true,
        stdio: SpawnStdio::NullInPipedOutErr,
        hide_window: true,
        browser_root: browser_root.to_path_buf(),
        owned_temp_root: Some(step_temp),
    })
    .map_err(|e| sanitize_error_message(&format!("{label} failed to start: {e}")))?;

    // The detached reader can outlive a timed-out child. Publish only from the waiting
    // thread so late output can never overwrite the self-test or a subsequent install.
    let (tx, rx) = mpsc::channel();
    let track_download = on_download_progress.is_some();
    if let Some(mut stdout) = tracked.child.stdout.take() {
        let _ = std::thread::Builder::new().name("cf-browser-prov-out".to_owned()).spawn(move || {
            if track_download {
                drain_download_progress(stdout, |pct| {
                    let _ = tx.send(pct);
                });
            } else {
                let _ = std::io::copy(&mut stdout, &mut std::io::sink());
            }
        });
    }
    // Drain stderr completely while retaining only a bounded tail for sanitized failure diagnosis.
    let (hint_tx, hint_rx) = mpsc::channel();
    if let Some(mut stderr) = tracked.child.stderr.take() {
        let _ = std::thread::Builder::new().name("cf-browser-prov-err".to_owned()).spawn(move || {
            let mut buf = [0u8; 1024];
            let mut tail = Vec::new();
            while let Ok(n @ 1..) = stderr.read(&mut buf) {
                tail.extend_from_slice(&buf[..n]);
                let excess = tail.len().saturating_sub(MAX_PROVISION_STDERR_BYTES);
                tail.drain(..excess);
            }
            if let Some(hint) = installer_failure_hint(&tail) {
                let _ = hint_tx.send(hint);
            }
        });
    }

    let deadline = Instant::now() + timeout;
    let status = loop {
        if let (Some(report), Some(pct)) = (on_download_progress, rx.try_iter().last()) {
            report(format!("Step 2 of 4: Downloading Chrome for Testing ({pct}%)…"));
        }
        match tracked.child.try_wait() {
            Ok(Some(st)) => break Some(st),
            Ok(None) => {
                if Instant::now() >= deadline {
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                let _ = stop_tracked_child(&mut tracked, true, 3_000);
                return Err(sanitize_error_message(&format!("{label} failed while waiting: {err}")));
            }
        }
    };

    match status {
        None => {
            let teardown = stop_tracked_child(&mut tracked, true, 5_000);
            match teardown {
                BrowserShutdownState::CleanupPending { detail } => Err(sanitize_error_message(&format!(
                    "{label} timed out after {} seconds; cleanup is still pending: {detail}",
                    timeout.as_secs()
                ))),
                BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed => {
                    Err(format!("{label} timed out after {} seconds", timeout.as_secs()))
                }
            }
        }
        Some(st) => {
            let cleanup = match stop_tracked_child(&mut tracked, false, 3_000) {
                BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed => Ok(()),
                BrowserShutdownState::CleanupPending { .. } => match stop_tracked_child(&mut tracked, true, 3_000) {
                    BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed => Ok(()),
                    BrowserShutdownState::CleanupPending { detail } => Err(detail),
                },
            };
            if st.success() {
                if let Err(detail) = cleanup {
                    return Err(sanitize_error_message(&format!("{label} cleanup is still pending: {detail}")));
                }
                Ok(())
            } else {
                // Never use a partial read or wait indefinitely for an inherited pipe to close.
                let base = match hint_rx.recv_timeout(Duration::from_millis(100)) {
                    Ok(hint) => format!("{label} failed ({st}): {hint}"),
                    Err(_) => format!("{label} failed ({st})"),
                };
                if let Err(detail) = cleanup {
                    Err(sanitize_error_message(&format!("{base}; cleanup is still pending: {detail}")))
                } else {
                    Err(sanitize_error_message(&base))
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lighthouse_staging_checks_declared_dependencies_in_hoisted_and_nested_layouts() {
        let staging = tempfile::tempdir().unwrap();
        let modules = staging.path().join("node_modules");
        let lighthouse = modules.join("lighthouse");
        std::fs::create_dir_all(lighthouse.join("core")).unwrap();
        std::fs::write(lighthouse.join("core/index.js"), "export default async () => ({});").unwrap();
        std::fs::write(
            lighthouse.join("package.json"),
            r#"{"version":"12.8.2","dependencies":{"axe-core":"^4.10.3","other":"1.0.0"}}"#,
        )
        .unwrap();
        let axe = modules.join("axe-core");
        std::fs::create_dir(&axe).unwrap();
        std::fs::write(axe.join("package.json"), "{}").unwrap();
        let other = lighthouse.join("node_modules/other");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::write(other.join("package.json"), "{}").unwrap();
        assert!(verify_staged_lighthouse(staging.path()).is_err(), "missing axe.min.js");
        std::fs::write(axe.join("axe.min.js"), "/* test */").unwrap();
        verify_staged_lighthouse(staging.path()).unwrap();
        std::fs::remove_file(other.join("package.json")).unwrap();
        assert!(verify_staged_lighthouse(staging.path()).is_err(), "missing nested dependency");
    }

    #[test]
    fn lighthouse_replacement_restores_on_rename_failure_and_removes_the_backup_on_success() {
        let root = tempfile::tempdir().unwrap();
        let prefix = root.path().join("lighthouse");
        std::fs::create_dir(&prefix).unwrap();
        std::fs::write(prefix.join("old"), "keep until replaced").unwrap();
        let staging = root.path().join(".lighthouse-staging-test");
        assert!(replace_lighthouse(&staging, &prefix).is_err());
        assert!(prefix.join("old").is_file());
        std::fs::create_dir(&staging).unwrap();
        std::fs::write(staging.join("new"), "new").unwrap();
        replace_lighthouse(&staging, &prefix).unwrap();
        assert!(prefix.join("new").is_file());
        assert!(!prefix.join("old").exists());
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_new_lighthouse_install_removes_what_interrupted_ones_left() {
        let root = tempfile::tempdir().unwrap();
        for folder in [".lighthouse-staging-1", ".lighthouse-previous-2", "lighthouse", "runtime"] {
            std::fs::create_dir(root.path().join(folder)).unwrap();
            std::fs::write(root.path().join(folder).join("file"), "").unwrap();
        }
        remove_lighthouse_leftovers(root.path());
        let mut left: Vec<_> =
            std::fs::read_dir(root.path()).unwrap().map(|entry| entry.unwrap().file_name()).collect();
        left.sort();
        assert_eq!(left, ["lighthouse", "runtime"]);
    }

    #[test]
    fn installer_hint_skips_a_url_cut_by_the_stderr_tail_boundary() {
        let mut tail = vec![b'x'; MAX_PROVISION_STDERR_BYTES];
        assert_eq!(installer_failure_hint(&tail), None);
        let last = b"\nfailed https://example.invalid/private\n";
        tail[MAX_PROVISION_STDERR_BYTES - last.len()..].copy_from_slice(last);
        assert_eq!(installer_failure_hint(&tail).as_deref(), Some("failed [redacted-url]"));
    }

    #[test]
    fn download_percent_accepts_only_progress_rows() {
        assert_eq!(download_percent("|         |   0% of 162.3 MiB"), Some(0));
        assert_eq!(download_percent("|■■■■     |  40% of 162.3 MiB"), Some(40));
        assert_eq!(download_percent("|■■■■■■■■■| 100% of 162.3 MiB"), Some(100));
        for line in [
            "https://example.invalid/|■■| 20% of 162.3 MiB",
            "Downloading Chrome for Testing from https://example.invalid",
            "40% of 162.3 MiB",
            "| 40% of 162.3 MiB",
            "|■■|  50% of https://example.invalid",
            "|■■| 101% of 162.3 MiB",
            "|■■| -10% of 162.3 MiB",
            "|■■|  +1% of 162.3 MiB",
            "|■■|  20%",
        ] {
            assert_eq!(download_percent(line), None, "{line}");
        }
    }

    #[test]
    fn download_progress_ignores_noise_retries_and_helper_downloads() {
        let stdout = format!(
            "Downloading Chrome for Testing from https://example.invalid/private\r\n\
             |    | 0% of 162.3 MiB\r\
             |■■  | 40% of 162.3 MiB\n\
             |■■  | 40% of 162.3 MiB\n\
             |■■  | 90% of 162.3 MiB{}\n\
             Downloading FFMPEG from https://example.invalid\n\
             |■■■■| 100% of 1 MiB\n\
             Downloading Chromium from https://example.invalid/retry\n\
             |    | 0% of 162.3 MiB\n\
             |■■■ | 70% of 162.3 MiB\n\
             |■■■■| 100% of 162.3 MiB\n\
             Downloading WinLDD from https://example.invalid\n\
             |    | 0% of 2 MiB\n\
             |■■■■| 100% of 2 MiB\n",
            " ".repeat(MAX_PROGRESS_LINE_BYTES)
        );
        let mut updates = Vec::new();
        drain_download_progress(stdout.as_bytes(), |pct| updates.push(pct));
        assert_eq!(updates, [0, 40, 70, 100]);
    }
}
