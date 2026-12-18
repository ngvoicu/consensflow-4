//! Zero-orphan process tracking, verified process-tree teardown, `StartGate` reservation fences,
//! and host-restart reconciliation for host-managed browser adapters, manual sign-in windows,
//! diagnostic children, and `Xvnc` viewers (`BCU-08`, `eval-bcu-04` §Crash containment,
//! `eval-bcu-06` R3/R7).
//!
//! Every spawned child is started strictly under [`cf_process::while_starting`], placed in its own
//! process group on Unix, and persisted in `<browser_root>/owned-processes.json` with ONLY
//! non-secret process identity metadata (`pid`, `start_unique`, `start_version`, `started_at`,
//! `boot_id`, and ephemeral `owned_temp_root`). Persistent user profiles are NEVER recorded as
//! `owned_temp_root`, PIDs are NEVER killed without verified identity match, and manifest entries
//! are NEVER removed while descendant or temp-dir cleanup remains unconfirmed.

use std::collections::HashMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::{Clock as _, SystemClock};
use serde::{Deserialize, Serialize};

use super::sanitize::verify_path_under_root;
use super::{BrowserShutdownState, CleanExitStatus};

/// Filename of the non-secret host-restart recovery manifest under `<browser_root>/`.
pub const OWNED_PROCESSES_FILE: &str = "owned-processes.json";

/// Global serialization lock protecting atomic updates to `owned-processes.json` files.
fn manifest_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Resolves the host-owned browser root directory from `env` (or explicit override).
pub fn resolve_browser_root(env: &Env, override_root: Option<&Path>) -> PathBuf {
    if let Some(root) = override_root {
        return root.to_path_buf();
    }
    if let Some(path) = env.path("CF4_BROWSER_ROOT") {
        return path;
    }
    if let Some(home) = env.cf_home() {
        return home.join("browser");
    }
    std::env::temp_dir().join(format!("cf4-browser-{}", std::process::id()))
}

/// Resolves the browser root from the `data_dir` argument passed to `reconcile_orphans`.
/// Supports passing either `<cf_home>` (manifest at `<data_dir>/browser/owned-processes.json`)
/// or `<browser_root>` directly (manifest at `<data_dir>/owned-processes.json`).
pub fn browser_root_for_reconcile(data_dir: &Path) -> PathBuf {
    if data_dir.join(OWNED_PROCESSES_FILE).is_file() {
        data_dir.to_path_buf()
    } else {
        data_dir.join("browser")
    }
}

/// Ensures a host-private directory exists with `0700` permissions on Unix.
pub fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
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

/// Atomically writes `bytes` to `path` with `0600` permissions on Unix via temp file + rename.
pub fn write_private_file_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;

    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let file_name = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("file");
    let tmp_name = format!(".{file_name}.{}.{}.tmp", std::process::id(), uuid::Uuid::new_v4().simple());
    let tmp_path = path.with_file_name(tmp_name);

    let mut opts = std::fs::OpenOptions::new();
    opts.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut file = opts.open(&tmp_path)?;
    if let Err(err) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    drop(file);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = std::fs::set_permissions(&tmp_path, std::fs::Permissions::from_mode(0o600));
    }
    if let Err(err) = std::fs::rename(&tmp_path, path) {
        #[cfg(windows)]
        {
            if path.exists() {
                let _ = std::fs::remove_file(path);
                if std::fs::rename(&tmp_path, path).is_ok() {
                    return Ok(());
                }
            }
        }
        let _ = std::fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

/// Classification of a host-owned browser/viewer subprocess.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum OwnedProcessKind {
    Adapter,
    ManualBrowser,
    Diagnostic,
    ViewerXvnc,
    Provisioner,
}

/// Strictly non-secret recovery metadata persisted in `<browser_root>/owned-processes.json`.
/// Never stores URLs, credentials, cookies, tokens, or personal browser PIDs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedProcessRecord {
    pub record_id: String,
    pub kind: OwnedProcessKind,
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_unique: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    pub group: u32,
    pub session: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
    /// Ephemeral temp/socket root safe to remove during orphan cleanup.
    /// NEVER points to the persistent host profile directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owned_temp_root: Option<PathBuf>,
    pub recorded_at_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct OwnedProcessesManifest {
    version: u32,
    records: Vec<OwnedProcessRecord>,
}

/// How stdio is wired for a spawned host-private subprocess.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpawnStdio {
    /// Stdin, stdout, and stderr all piped (used by private JSON-RPC adapter).
    PipedAll,
    /// Stdin and stdout discarded to `/dev/null`, stderr privately piped (used by manual sign-in
    /// browser so credential-store failure patterns can be detected in-memory without storing raw stderr).
    NullInOutPipedErr,
    /// Stdin discarded to `/dev/null`, stdout and stderr piped (used by tracked provisioning commands
    /// so children never block waiting on stdin while output pipes are drained).
    NullInPipedOutErr,
    /// Stdin, stdout, and stderr all discarded to `/dev/null` (used by `Xvnc`).
    NullAll,
}

/// Spawn configuration for [`spawn_tracked`].
#[derive(Debug, Clone)]
pub struct TrackedSpawn {
    pub kind: OwnedProcessKind,
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub cwd: Option<PathBuf>,
    pub env: Vec<(OsString, OsString)>,
    pub clear_env: bool,
    pub stdio: SpawnStdio,
    /// On Windows, whether to set `CREATE_NO_WINDOW` (true for headless adapters/diagnostics, false
    /// for interactive manual browser windows).
    pub hide_window: bool,
    pub browser_root: PathBuf,
    /// Ephemeral temp directory owned by this process (cleaned up after verified exit).
    pub owned_temp_root: Option<PathBuf>,
}

/// Live tracked subprocess handle holding both its OS [`Child`] and verified start identity.
#[derive(Debug)]
pub struct TrackedChild {
    pub child: Child,
    pub record: OwnedProcessRecord,
    pub tree_root: Option<cf_process::tree::Root>,
    pub identity: Option<cf_process::identity::Identity>,
    pub browser_root: PathBuf,
}

/// Single centralized subprocess spawner for the `browser` module.
///
/// Serialized under [`cf_process::while_starting`], puts Unix children into their own process
/// group (`process_group(0)`), captures exact OS start identity (`cf_process::identity::of` +
/// `cf_process::tree::known`), and atomically records non-secret recovery metadata in
/// `<browser_root>/owned-processes.json`.
#[allow(
    clippy::disallowed_methods,
    reason = "single browser subprocess spawner requiring process_group(0), null stdio, and PID identity tracking under cf_process::while_starting"
)]
pub fn spawn_tracked(spec: TrackedSpawn) -> std::io::Result<TrackedChild> {
    let mut cmd = std::process::Command::new(&spec.program);
    cmd.args(&spec.args);
    if let Some(dir) = &spec.cwd {
        cmd.current_dir(dir);
    }
    if spec.clear_env {
        cmd.env_clear();
    }
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    match spec.stdio {
        SpawnStdio::PipedAll => {
            cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        SpawnStdio::NullInOutPipedErr => {
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::piped());
        }
        SpawnStdio::NullInPipedOutErr => {
            cmd.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        }
        SpawnStdio::NullAll => {
            cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        cmd.process_group(0);
    }
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // Spawn suspended on Windows so the child is assigned to its kill-on-close Job Object and
        // recorded in `owned-processes.json` BEFORE executing a single instruction (zero window
        // for immediate helper processes to escape containment; `T-1660` #5).
        const CREATE_SUSPENDED: u32 = 0x0000_0004;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut flags = CREATE_SUSPENDED;
        if spec.hide_window {
            flags |= CREATE_NO_WINDOW;
        }
        cmd.creation_flags(flags);
    }

    let mut child = cf_process::while_starting(|| cmd.spawn())?;
    let pid = child.id();
    let identity = cf_process::identity::of(pid);
    let tree_root = cf_process::tree::known_contained(pid);
    let boot_id = cf_process::identity::boot();
    let record_id = format!("bp-{}", uuid::Uuid::new_v4().simple());

    // Fail closed on Windows whenever owned Job Object containment or process creation identity
    // cannot be established, terminating the still-suspended child before any helper can spawn.
    #[cfg(windows)]
    if tree_root.is_none() || identity.is_none() {
        if let Some(root) = &tree_root {
            let _ = cf_process::tree::end(root);
        }
        let _ = child.kill();
        let _ = child.wait();
        return Err(std::io::Error::other(
            "failed to attach Windows Job Object / process identity tracking for browser child",
        ));
    }

    let record = OwnedProcessRecord {
        record_id,
        kind: spec.kind,
        pid,
        start_unique: identity.map(|id| id.unique),
        start_version: identity.map(|id| id.version),
        started_at: tree_root.as_ref().map(|r| r.started.clone()),
        group: tree_root.as_ref().map_or(pid, |r| r.group),
        session: tree_root.as_ref().map_or(0, |r| r.session),
        boot_id,
        owned_temp_root: spec.owned_temp_root,
        recorded_at_ms: SystemClock.now_ms(),
    };
    if let Err(err) = record_owned_process(&spec.browser_root, &record) {
        tracing::warn!(
            pid,
            kind = ?record.kind,
            error = %err,
            "failed to persist owned browser process record to recovery manifest; failing closed"
        );
        if let Some(root) = &tree_root {
            let _ = cf_process::tree::end(root);
        }
        let _ = child.kill();
        let _ = child.wait();
        return Err(std::io::Error::other(format!(
            "failed to persist owned browser process record to recovery manifest: {err}"
        )));
    }

    #[cfg(windows)]
    if !cf_process::tree::resume_suspended(pid) {
        if let Some(root) = &tree_root {
            let _ = cf_process::tree::end(root);
        }
        let _ = child.kill();
        let _ = child.wait();
        unrecord_owned_process(&spec.browser_root, &record.record_id);
        return Err(std::io::Error::other("failed to resume Windows browser child after Job Object attachment"));
    }

    Ok(TrackedChild { child, record, tree_root, identity, browser_root: spec.browser_root })
}

/// Appends one non-secret [`OwnedProcessRecord`] to `<browser_root>/owned-processes.json`.
pub fn record_owned_process(browser_root: &Path, record: &OwnedProcessRecord) -> std::io::Result<()> {
    let _guard = manifest_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let manifest_path = browser_root.join(OWNED_PROCESSES_FILE);
    let mut manifest = read_manifest(&manifest_path);
    manifest.version = 1;
    manifest.records.retain(|r| r.record_id != record.record_id);
    manifest.records.push(record.clone());
    write_manifest(&manifest_path, &manifest)
}

/// Removes `record_id` from `<browser_root>/owned-processes.json`.
pub fn unrecord_owned_process(browser_root: &Path, record_id: &str) {
    let _guard = manifest_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let manifest_path = browser_root.join(OWNED_PROCESSES_FILE);
    if !manifest_path.is_file() {
        return;
    }
    let mut manifest = read_manifest(&manifest_path);
    let before = manifest.records.len();
    manifest.records.retain(|r| r.record_id != record_id);
    if manifest.records.len() != before {
        if let Err(err) = write_manifest(&manifest_path, &manifest) {
            tracing::warn!(record_id, error = %err, "failed to update browser recovery manifest after unrecord");
        }
    }
}

/// Terminates a tracked child and its entire process tree with verified exit, cleans up any
/// ephemeral `owned_temp_root`, and removes its recovery record from `owned-processes.json` ONLY
/// when process exit, process-tree teardown, AND temp-dir removal are ALL confirmed.
pub fn stop_tracked_child(tracked: &mut TrackedChild, graceful_first: bool, deadline_ms: u64) -> BrowserShutdownState {
    let clamped_ms = deadline_ms.clamp(200, 15_000);
    let deadline = Instant::now() + Duration::from_millis(clamped_ms);
    stop_tracked_child_until(tracked, graceful_first, deadline)
}

/// Same as [`stop_tracked_child`], honoring a single caller-supplied absolute `deadline` without
/// re-clamping remaining time (`T-1725`).
pub(crate) fn stop_tracked_child_until(
    tracked: &mut TrackedChild,
    graceful_first: bool,
    deadline: Instant,
) -> BrowserShutdownState {
    let started = Instant::now();
    let remaining_ms = u64::try_from(deadline.saturating_duration_since(started).as_millis()).unwrap_or(u64::MAX);
    let mut already_exited = matches!(tracked.child.try_wait(), Ok(Some(_)));

    // 1. If requested (e.g. manual browser flushing cookies/storage or stuck adapter escalation),
    //    send graceful TERM first while reserving enough room inside `deadline` for `tree::end` +
    //    `SIGKILL` escalation.
    if !already_exited && graceful_first {
        let delivered = match &tracked.identity {
            Some(id) => send_signal_to_same_process(id, false) != cf_process::identity::Sent::NotThere,
            None => true,
        };
        if delivered {
            let kill_reserve_ms = if cfg!(unix) && tracked.tree_root.is_some() { 1_600 } else { remaining_ms / 3 };
            let term_grace_ms = 1_200u64.min(remaining_ms.saturating_sub(kill_reserve_ms));
            let grace_end = (Instant::now() + Duration::from_millis(term_grace_ms)).min(deadline);
            while Instant::now() < grace_end {
                if matches!(tracked.child.try_wait(), Ok(Some(_))) {
                    already_exited = true;
                    break;
                }
                let sleep_for = Duration::from_millis(25).min(grace_end.saturating_duration_since(Instant::now()));
                if !sleep_for.is_zero() {
                    std::thread::sleep(sleep_for);
                }
            }
        } else if matches!(tracked.child.try_wait(), Ok(Some(_))) {
            already_exited = true;
        }
    }

    // 2. End the whole process tree (catches Chrome renderer/GPU/helper descendants even if root exited).
    //    Do NOT assume `tree_confirmed = true` when `tree_root` is None: only confirm when
    //    `tree::end` explicitly confirms `Nothing`/`Under(true)` OR (on Unix when no tree handle
    //    exists) both `already_exited && identity_gone`. On Windows, missing Job Object containment
    //    always fails closed (`false`).
    let tree_end_confirmed: Option<bool> = match &tracked.tree_root {
        Some(root) => match cf_process::tree::end(root) {
            cf_process::tree::Ending::Nothing => Some(true),
            cf_process::tree::Ending::Under(handle) => Some(join_within(handle, deadline)),
            cf_process::tree::Ending::Unknown => Some(false),
        },
        None => None,
    };

    // 3. Reap direct child handle (forcing kill if still running).
    if !already_exited {
        if matches!(tracked.child.try_wait(), Ok(None)) {
            if let Some(id) = &tracked.identity {
                let _ = send_signal_to_same_process(id, true);
            }
            let _ = tracked.child.kill();
        }
        while Instant::now() < deadline {
            match tracked.child.try_wait() {
                Ok(Some(_)) => {
                    already_exited = true;
                    break;
                }
                Ok(None) => {
                    let sleep_for = Duration::from_millis(20).min(deadline.saturating_duration_since(Instant::now()));
                    if !sleep_for.is_zero() {
                        std::thread::sleep(sleep_for);
                    }
                }
                Err(_) => {
                    // Never treat a `try_wait` I/O error as confirmed exit!
                    break;
                }
            }
        }
        if !already_exited {
            let _ = tracked.child.kill();
            already_exited = matches!(tracked.child.try_wait(), Ok(Some(_)));
        }
    }

    // 4. Verify identity no longer lives on the OS. On Windows, `tracked.child` still holds its
    //    process handle until dropped, so a confirmed `try_wait()` exit (`already_exited`) paired
    //    with confirmed empty Job Object (`tree_confirmed`) is authoritative (and `windows::started`
    //    also checks signaled state via `WaitForSingleObject`; `T-1660` #5).
    let identity_gone = if cfg!(windows) && already_exited {
        true
    } else {
        match &tracked.identity {
            Some(id) => !is_same_live_process(id.pid, Some(id.unique), Some(id.version)),
            None => already_exited,
        }
    };
    let tree_confirmed = if cfg!(windows) {
        tree_end_confirmed.unwrap_or(false)
    } else {
        tree_end_confirmed.unwrap_or(already_exited && identity_gone)
    };

    // 5. Remove ephemeral temp root ONLY when process AND descendant tree exit are confirmed!
    //    Never delete `owned_temp_root` while process/tree teardown is still unconfirmed.
    let temp_error = if identity_gone && tree_confirmed {
        match tracked.record.owned_temp_root.as_deref() {
            Some(temp_root) => remove_owned_temp_dir(&tracked.browser_root, temp_root).err(),
            None => None,
        }
    } else {
        None
    };

    if identity_gone && tree_confirmed && temp_error.is_none() {
        unrecord_owned_process(&tracked.browser_root, &tracked.record.record_id);
        BrowserShutdownState::Closed
    } else {
        // Retain recovery record in `owned-processes.json` whenever exit, descendant tree teardown,
        // or temp directory removal is unconfirmed so startup reconciliation can retry safely.
        let mut reasons = Vec::new();
        if !identity_gone {
            reasons.push(format!("process {} did not confirm exit within {remaining_ms} ms", tracked.record.pid));
        }
        if !tree_confirmed {
            reasons
                .push(format!("descendant process tree for pid {} could not be confirmed exited", tracked.record.pid));
        }
        if let Some(err) = temp_error {
            reasons.push(format!("ephemeral temp cleanup failed: {err}"));
        }
        BrowserShutdownState::CleanupPending { detail: reasons.join("; ") }
    }
}

/// Checks whether a manual sign-in browser exited cleanly on its own (exit code 0) WITHOUT
/// sending any termination signal (`eval-bcu-04b` §4: no forced handover on timeout).
///
/// - Polls `child.try_wait()` up to `timeout_ms` (clamped to `0..=2_000` ms).
/// - If still running -> returns [`CleanExitStatus::StillRunning`] without disturbing the child.
/// - If exited non-zero or killed by signal -> returns [`CleanExitStatus::Interrupted`].
/// - If exited with status 0 -> verifies OS identity and owned descendant tree are gone, removes
///   the recovery manifest entry, and returns [`CleanExitStatus::CleanZero`].
pub fn check_tracked_child_clean_exit(tracked: &mut TrackedChild, timeout_ms: u64) -> CleanExitStatus {
    let wait_deadline = Instant::now() + Duration::from_millis(timeout_ms.min(2_000));
    let status = loop {
        match tracked.child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) => {
                if Instant::now() >= wait_deadline {
                    return CleanExitStatus::StillRunning;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(err) => {
                return CleanExitStatus::Interrupted {
                    detail: format!("failed to inspect manual browser exit status: {err}"),
                };
            }
        }
    };

    if !status.success() {
        return CleanExitStatus::Interrupted { detail: format!("manual browser exited abnormally ({status})") };
    }

    // Root exited cleanly with status 0; confirm OS identity and any helper descendants are also gone.
    // On Windows, `tracked.child.try_wait()` already reaped the clean exit and the Job Object poll
    // below confirms 0 active processes (avoiding false negatives from a retained `Child` handle;
    // `T-1660` #5).
    #[cfg(windows)]
    let identity_gone = true;
    #[cfg(not(windows))]
    let identity_gone = match &tracked.identity {
        Some(id) => !is_same_live_process(id.pid, Some(id.unique), Some(id.version)),
        None => true,
    };
    #[cfg(windows)]
    let tree_gone = {
        let Some(root) = &tracked.tree_root else {
            return CleanExitStatus::Interrupted {
                detail: "Windows browser Job Object containment tracking is unavailable".to_owned(),
            };
        };
        let desc_deadline = wait_deadline.max(Instant::now() + Duration::from_millis(1_500));
        loop {
            match cf_process::tree::active_job_processes(root) {
                Some(0) => {
                    cf_process::tree::forget_terminal(root);
                    break true;
                }
                Some(_) => {
                    if Instant::now() >= desc_deadline {
                        // Helper processes are still running inside the Job Object after launcher
                        // exit: NEVER force-kill on Resume and NEVER falsely report `CleanZero`!
                        return CleanExitStatus::StillRunning;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                None => {
                    return CleanExitStatus::Interrupted {
                        detail: "Windows browser Job Object tracking was lost before helpers exited".to_owned(),
                    };
                }
            }
        }
    };
    #[cfg(not(windows))]
    let tree_gone = {
        let desc_deadline = Instant::now() + Duration::from_millis(1_500);
        match &tracked.tree_root {
            Some(root) => match cf_process::tree::end(root) {
                cf_process::tree::Ending::Nothing => true,
                cf_process::tree::Ending::Under(handle) => join_within(handle, desc_deadline),
                cf_process::tree::Ending::Unknown => false,
            },
            None => identity_gone,
        }
    };

    if identity_gone && tree_gone {
        unrecord_owned_process(&tracked.browser_root, &tracked.record.record_id);
        CleanExitStatus::CleanZero
    } else {
        CleanExitStatus::Interrupted {
            detail: "manual browser helper processes did not finish exiting cleanly".to_owned(),
        }
    }
}

/// Returns the current live [`cf_process::identity::Identity`] when `pid` still belongs to the
/// exact kernel process instance recorded at spawn time.
///
/// On macOS, `unique` (`proc_uniqidentifierinfo.uniqueid`) is boot-unique and preserved across
/// `exec` while `version` (`idversion`) increments on every `exec`. Returning the refreshed live
/// `Identity` lets `proc_signal_with_audittoken` (`ask_to_end` / `end_now`) deliver signals
/// reliably after `exec` without weakening PID-reuse protection. On Linux and Windows, both
/// `unique` and `version` derive from immutable creation time and must match exactly.
fn live_same_process(
    pid: u32,
    expected_unique: Option<u64>,
    expected_version: Option<u32>,
) -> Option<cf_process::identity::Identity> {
    if pid <= 1 || pid == std::process::id() {
        return None;
    }
    let now = cf_process::identity::of(pid)?;
    let matches = match (expected_unique, expected_version) {
        #[cfg(target_os = "macos")]
        (Some(u), _) => now.unique == u,
        #[cfg(not(target_os = "macos"))]
        (Some(u), Some(v)) => now.unique == u && now.version == v,
        #[cfg(not(target_os = "macos"))]
        (Some(u), None) => now.unique == u,
        (None, _) => false,
    };
    matches.then_some(now)
}

/// Delivers `TERM` (`force == false`) or `KILL` (`force == true`) to the verified live process
/// matching `id`, refreshing macOS's `idversion` once on `Sent::NotThere` in case the child just
/// executed `exec`.
fn send_signal_to_same_process(id: &cf_process::identity::Identity, force: bool) -> cf_process::identity::Sent {
    for _ in 0..2 {
        let Some(live) = live_same_process(id.pid, Some(id.unique), Some(id.version)) else {
            return cf_process::identity::Sent::NotThere;
        };
        let sent = if force { cf_process::identity::end_now(&live) } else { cf_process::identity::ask_to_end(&live) };
        if sent != cf_process::identity::Sent::NotThere {
            return sent;
        }
    }
    cf_process::identity::Sent::NotThere
}

/// Checks whether `pid` is currently running as the recorded process instance (allowing macOS
/// post-`exec` `idversion` increments while preserving boot-unique `uniqueid` matching).
pub fn is_same_live_process(pid: u32, expected_unique: Option<u64>, expected_version: Option<u32>) -> bool {
    live_same_process(pid, expected_unique, expected_version).is_some()
}

/// Host-startup orphan reconciliation (`eval-bcu-04` §Crash containment, `eval-bcu-06` R3/R7).
///
/// Inspects `<browser_root>/owned-processes.json`, verifies exact `(pid, start_unique, start_version)`
/// and `boot_id` against live processes before sending any signal (never killing reused PIDs or
/// unrelated processes; never signalling when neither confirmed matching `boot_id` nor exact
/// `(start_unique, start_version)` can prove identity; never signalling leaderless Linux process
/// groups without independent surviving ownership proof), terminates confirmed stale owned
/// processes, cleans safe ephemeral temp dirs, and rewrites the manifest. Returns the count of
/// confirmed stale processes reaped.
pub fn reconcile_orphans(data_dir: &Path) -> usize {
    reconcile_orphans_with_linux_inspector(data_dir, cf_process::identity::inspect_linux_recorded_leader)
}

pub(super) fn reconcile_orphans_with_linux_inspector<F>(data_dir: &Path, mut inspect_linux_leader: F) -> usize
where
    F: FnMut(u32, u32, u64, u32, bool) -> cf_process::identity::LinuxRecordedLeaderState,
{
    let browser_root = browser_root_for_reconcile(data_dir);
    let manifest_path = browser_root.join(OWNED_PROCESSES_FILE);
    let _guard = manifest_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if !manifest_path.is_file() {
        return 0;
    }

    let manifest = read_manifest(&manifest_path);
    if manifest.records.is_empty() {
        return 0;
    }

    let current_boot = cf_process::identity::boot();
    let me = std::process::id();
    let mut reaped = 0usize;
    let mut remaining = Vec::new();

    for rec in manifest.records {
        // Confirmed host reboot -> PIDs belong to a new boot, never signal; clean ephemeral temp.
        let confirmed_same_boot = match (&rec.boot_id, &current_boot) {
            (Some(recorded_boot), Some(now_boot)) => {
                if recorded_boot != now_boot {
                    if let Some(temp) = rec.owned_temp_root.as_deref() {
                        if let Err(err) = remove_owned_temp_dir(&browser_root, temp) {
                            tracing::warn!(error = %err, "failed to clean post-reboot ephemeral browser temp dir");
                            remaining.push(rec);
                        }
                    }
                    continue;
                }
                true
            }
            _ => false,
        };

        if rec.pid <= 1 || rec.pid == me {
            if let Some(temp) = rec.owned_temp_root.as_deref() {
                let _ = remove_owned_temp_dir(&browser_root, temp);
            }
            continue;
        }

        let mut still_alive = false;
        let tree_confirmed;
        if let (Some(unique), Some(version)) = (rec.start_unique, rec.start_version) {
            // Verified kernel-process identity matching works even when `boot_id` is absent
            // (and refreshes macOS post-`exec` `idversion` when `unique` matches).
            if let Some(live) = live_same_process(rec.pid, Some(unique), Some(version)) {
                let deadline = Instant::now() + Duration::from_secs(3);
                let tree_res = if let Some(started) = rec.started_at.as_ref().filter(|s| !s.is_empty()) {
                    let root = cf_process::tree::Root {
                        pid: rec.pid,
                        started: started.clone(),
                        tty: None,
                        group: rec.group,
                        session: rec.session,
                    };
                    match cf_process::tree::end(&root) {
                        cf_process::tree::Ending::Nothing => Some(true),
                        cf_process::tree::Ending::Under(handle) => Some(join_within(handle, deadline)),
                        cf_process::tree::Ending::Unknown => Some(false),
                    }
                } else {
                    None
                };
                if is_same_live_process(rec.pid, Some(unique), Some(version)) {
                    let _ = send_signal_to_same_process(&live, false);
                    wait_until_gone(rec.pid, unique, version, Duration::from_millis(500));
                }
                if is_same_live_process(rec.pid, Some(unique), Some(version)) {
                    let _ = send_signal_to_same_process(&live, true);
                    wait_until_gone(rec.pid, unique, version, Duration::from_millis(800));
                }
                if is_same_live_process(rec.pid, Some(unique), Some(version)) {
                    still_alive = true;
                    tree_confirmed = false;
                } else {
                    reaped += 1;
                    tree_confirmed = tree_res.unwrap_or(!cfg!(windows));
                }
            } else {
                use cf_process::identity::LinuxRecordedLeaderState;
                match inspect_linux_leader(rec.pid, rec.group, unique, version, confirmed_same_boot) {
                    LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: true } => {
                        // On Linux, `cf_process::identity::of()` rejects zombie/dead (`Z`/`X`/`x`)
                        // states. Because `/proc/<pid>/stat` still proves this exact recorded
                        // `(unique, version)` zombie leader owns `rec.group == rec.pid`, terminate
                        // that confirmed process tree and retain the recovery record unless
                        // teardown is confirmed (`T-1725`).
                        let deadline = Instant::now() + Duration::from_secs(3);
                        let root = cf_process::tree::Root {
                            pid: rec.pid,
                            started: rec.started_at.clone().unwrap_or_default(),
                            tty: None,
                            group: rec.group,
                            session: rec.session,
                        };
                        let (tree_ok, terminated_any) = match cf_process::tree::end(&root) {
                            cf_process::tree::Ending::Nothing => (true, false),
                            cf_process::tree::Ending::Under(handle) => (join_within(handle, deadline), true),
                            cf_process::tree::Ending::Unknown => (false, false),
                        };
                        let helpers_remain = matches!(
                            inspect_linux_leader(rec.pid, rec.group, unique, version, confirmed_same_boot),
                            LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: true }
                                | LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers
                        );
                        if tree_ok && !helpers_remain {
                            if terminated_any {
                                reaped += 1;
                            }
                            tree_confirmed = true;
                        } else {
                            still_alive = true;
                            tree_confirmed = false;
                        }
                    }
                    LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers => {
                        // Leader `/proc/<pid>/stat` is already reaped, so PGID `rec.group` could
                        // have been reused on the same boot and its new leader reaped too. NEVER
                        // call `cf_process::tree::end` or send any signal without independent
                        // surviving ownership proof; retain the recovery record and temp dir
                        // safely until the group empties (`GoneOrReused`) or after reboot
                        // (`T-1728`).
                        tracing::warn!(
                            pid = rec.pid,
                            group = rec.group,
                            record_id = %rec.record_id,
                            "skipping orphan signalling for reaped Linux leader with unconfirmed live process-group members; retaining recovery entry"
                        );
                        still_alive = true;
                        tree_confirmed = false;
                    }
                    LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: false }
                    | LinuxRecordedLeaderState::GoneOrReused => {
                        // PID is gone, reused by another process, or a Linux zombie with zero live helpers.
                        tree_confirmed = true;
                    }
                }
            }
        } else if confirmed_same_boot {
            // Only use `started_at` fallback when `boot_id` is confirmed identical on both sides!
            if let Some(started) = rec.started_at.as_ref().filter(|s| !s.is_empty()) {
                let root = cf_process::tree::Root {
                    pid: rec.pid,
                    started: started.clone(),
                    tty: None,
                    group: rec.group,
                    session: rec.session,
                };
                match cf_process::tree::end(&root) {
                    cf_process::tree::Ending::Nothing => {
                        tree_confirmed = true;
                    }
                    cf_process::tree::Ending::Under(handle) => {
                        if join_within(handle, Instant::now() + Duration::from_secs(3)) {
                            reaped += 1;
                            tree_confirmed = true;
                        } else {
                            still_alive = true;
                            tree_confirmed = false;
                        }
                    }
                    cf_process::tree::Ending::Unknown => {
                        tree_confirmed = false;
                    }
                }
            } else {
                // No `started_at` and no `(unique, version)` -> cannot confirm exit; retain entry.
                tree_confirmed = false;
            }
        } else {
            // Neither `boot_id` nor `(start_unique, start_version)` can prove process identity ->
            // skip signalling AND retain the unconfirmed recovery record without deleting temp dirs!
            tracing::warn!(
                pid = rec.pid,
                record_id = %rec.record_id,
                "skipping orphan process signalling because neither boot_id nor unique process identity is available; retaining recovery entry"
            );
            tree_confirmed = false;
        }

        if still_alive || !tree_confirmed {
            remaining.push(rec);
        } else if let Some(temp) = rec.owned_temp_root.as_deref() {
            if let Err(err) = remove_owned_temp_dir(&browser_root, temp) {
                tracing::warn!(error = %err, "failed to remove ephemeral temp dir during orphan reconciliation");
                remaining.push(rec);
            }
        }
    }

    let updated = OwnedProcessesManifest { version: 1, records: remaining };
    if let Err(err) = write_manifest(&manifest_path, &updated) {
        tracing::warn!(error = %err, "failed to persist updated browser recovery manifest after reconciliation");
    }
    reaped
}

/// Safely removes an ephemeral temp directory owned by a browser session or viewer.
/// Refuses symlinks and refuses any path outside `<browser_root>/tmp`, `<browser_root>/viewers`,
/// `<browser_root>/diag`, or a `cf4v-*` directory in the OS temp dir (and NEVER touches
/// `host-profile` or any legacy `profiles/` directory).
pub fn remove_owned_temp_dir(browser_root: &Path, target: &Path) -> Result<(), String> {
    if !target.exists() && std::fs::symlink_metadata(target).is_err() {
        return Ok(());
    }
    let meta = std::fs::symlink_metadata(target).map_err(|e| format!("stat temp dir failed: {e}"))?;
    if meta.file_type().is_symlink() {
        return Err("refusing to delete symlinked temp dir".to_owned());
    }
    if !meta.is_dir() {
        return Err("refusing to delete non-directory temp root".to_owned());
    }

    let allowed_roots = [browser_root.join("tmp"), browser_root.join("viewers"), browser_root.join("diag")];
    let under_browser_ephemeral =
        allowed_roots.iter().any(|root| root.exists() && verify_path_under_root(root, target).is_ok());
    let is_short_viewer_tmp =
        target.parent().is_some_and(|p| {
            let cp = std::fs::canonicalize(p).ok();
            cp == std::fs::canonicalize(std::env::temp_dir()).ok()
                || (cfg!(unix) && cp == std::fs::canonicalize("/tmp").ok())
        }) && target.file_name().and_then(std::ffi::OsStr::to_str).is_some_and(|name| name.starts_with("cf4v-"));

    if !under_browser_ephemeral && !is_short_viewer_tmp {
        return Err("refusing to delete directory outside owned ephemeral browser roots".to_owned());
    }

    std::fs::remove_dir_all(target).map_err(|e| format!("failed to remove owned temp dir: {e}"))
}

fn wait_until_gone(pid: u32, unique: u64, version: u32, max_wait: Duration) {
    let end = Instant::now() + max_wait;
    while Instant::now() < end {
        if !is_same_live_process(pid, Some(unique), Some(version)) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn join_within(handle: std::thread::JoinHandle<bool>, deadline: Instant) -> bool {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let ok = handle.join().unwrap_or(false);
        let _ = tx.send(ok);
    });
    let wait = deadline.saturating_duration_since(Instant::now());
    rx.recv_timeout(wait).unwrap_or(false)
}

fn read_manifest(path: &Path) -> OwnedProcessesManifest {
    let Ok(bytes) = std::fs::read(path) else {
        return OwnedProcessesManifest { version: 1, records: Vec::new() };
    };
    serde_json::from_slice(&bytes).unwrap_or(OwnedProcessesManifest { version: 1, records: Vec::new() })
}

fn write_manifest(path: &Path, manifest: &OwnedProcessesManifest) -> std::io::Result<()> {
    let bytes = serde_json::to_vec_pretty(manifest).map_err(std::io::Error::other)?;
    write_private_file_atomic(path, &bytes)
}

// ---------------------------------------------------------------------------
// StartGate — pre-start reservation fences eliminating `engine.start` TOCTOU races
// ---------------------------------------------------------------------------

/// Scope distinguishing host-shared persistent auth & diagnostic starts (which MUST fence and
/// drain on `BrowserAuthOpen` / `Stop` / `Clear`) from independent `Isolated` disposable starts
/// (which stay unblocked during `AwaitingLogin` while still obeying project-incarnation,
/// member/task, and global stop fences).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartScope {
    HostAuth,
    Isolated,
}

#[derive(Default)]
struct StartGateState {
    global_gen: u64,
    host_auth_gen: u64,
    project_incarnation_gens: HashMap<u64, u64>,
    member_task_gens: HashMap<(i64, Option<i64>), u64>,
    member_all_gens: HashMap<i64, u64>,
    in_flight_host_auth: usize,
    in_flight_project_incarnation: HashMap<u64, usize>,
    in_flight_member: HashMap<i64, usize>,
    in_flight_total: usize,
}

/// Coordinates generation fences and in-flight `engine.start_in_env` reservations so
/// `BrowserAuthOpen`, `BrowserAuthStop`, `BrowserAuthClear`, `invalidate_project_incarnation`,
/// `stop_member_sessions`, and `stop_all_sessions` never race a concurrent `engine.start` call.
#[derive(Default)]
pub struct StartGate {
    state: Mutex<StartGateState>,
    drained: Condvar,
}

/// RAII reservation held across one `engine.start_in_env` or detached-close invocation.
pub struct StartReservation {
    gate: Arc<StartGate>,
    scope: StartScope,
    project_incarnation: Option<u64>,
    member_id: Option<i64>,
    task_id: Option<i64>,
    global_gen: u64,
    host_auth_gen: u64,
    project_incarnation_gen: u64,
    member_task_gen: u64,
    member_all_gen: u64,
}

impl StartGate {
    pub fn reserve(
        self: &Arc<Self>,
        scope: StartScope,
        project_incarnation: Option<u64>,
        member_id: Option<i64>,
        task_id: Option<i64>,
    ) -> StartReservation {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let global_gen = st.global_gen;
        let host_auth_gen = st.host_auth_gen;
        let project_incarnation_gen =
            project_incarnation.and_then(|inc| st.project_incarnation_gens.get(&inc).copied()).unwrap_or(0);
        let member_task_gen = member_id.and_then(|m| st.member_task_gens.get(&(m, task_id)).copied()).unwrap_or(0);
        let member_all_gen = member_id.and_then(|m| st.member_all_gens.get(&m).copied()).unwrap_or(0);

        if scope == StartScope::HostAuth {
            st.in_flight_host_auth += 1;
        }
        if let Some(inc) = project_incarnation {
            *st.in_flight_project_incarnation.entry(inc).or_insert(0) += 1;
        }
        if let Some(m) = member_id {
            *st.in_flight_member.entry(m).or_insert(0) += 1;
        }
        st.in_flight_total += 1;

        StartReservation {
            gate: Arc::clone(self),
            scope,
            project_incarnation,
            member_id,
            task_id,
            global_gen,
            host_auth_gen,
            project_incarnation_gen,
            member_task_gen,
            member_all_gen,
        }
    }

    /// Reserves an in-flight close slot BEFORE detaching a session from its registry so a
    /// concurrent `BrowserAuthOpen` / `Clear` / `Stop` (`wait_host_auth_drained`) or
    /// `ProjectRemove` (`wait_project_incarnation_drained`) waits until `session.close(...)`
    /// finishes AND any `CleanupPending` handle is published into `pending_cleanup`.
    pub fn reserve_close(self: &Arc<Self>, scope: StartScope, project_incarnation: Option<u64>) -> StartReservation {
        self.reserve(scope, project_incarnation, None, None)
    }

    /// Bumps the host-wide auth/diagnostic generation fence (invalidating any in-flight
    /// `HostAuth` starts across all projects while leaving `Isolated` runs unaffected).
    pub fn bump_host_auth(&self) {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.host_auth_gen = st.host_auth_gen.saturating_add(1);
    }

    /// Waits (bounded by `timeout`) until all in-flight `HostAuth` starts/closes finish.
    pub fn wait_host_auth_drained(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while st.in_flight_host_auth > 0 {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let (guard, _) = self.drained.wait_timeout(st, rem).unwrap_or_else(std::sync::PoisonError::into_inner);
            st = guard;
        }
        true
    }

    /// Bumps the generation fence for one deleted `project_incarnation` (invalidating any
    /// in-flight starts belonging to that deleted project without affecting other projects or an
    /// owner's host-level `ManualOnly` browser).
    pub fn bump_project_incarnation(&self, project_incarnation: u64) {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.project_incarnation_gens.entry(project_incarnation).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    /// Waits (bounded by `timeout`) until all in-flight starts/closes for `project_incarnation`
    /// finish and self-close.
    pub fn wait_project_incarnation_drained(&self, project_incarnation: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while st.in_flight_project_incarnation.get(&project_incarnation).copied().unwrap_or(0) > 0 {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let (guard, _) = self.drained.wait_timeout(st, rem).unwrap_or_else(std::sync::PoisonError::into_inner);
            st = guard;
        }
        true
    }

    /// Bumps the generation fence for `(member_id, task_id)`.
    pub fn bump_member(&self, member_id: i64, task_id: Option<i64>) {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(tid) = task_id {
            let entry = st.member_task_gens.entry((member_id, Some(tid))).or_insert(0);
            *entry = entry.saturating_add(1);
        } else {
            let entry = st.member_all_gens.entry(member_id).or_insert(0);
            *entry = entry.saturating_add(1);
        }
    }

    /// Waits (bounded by `timeout`) until all in-flight starts for `member_id` finish and self-close.
    pub fn wait_member_drained(&self, member_id: i64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while st.in_flight_member.get(&member_id).copied().unwrap_or(0) > 0 {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let (guard, _) = self.drained.wait_timeout(st, rem).unwrap_or_else(std::sync::PoisonError::into_inner);
            st = guard;
        }
        true
    }

    /// Bumps the global generation fence (invalidating every in-flight start across all projects/members).
    pub fn bump_all(&self) {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        st.global_gen = st.global_gen.saturating_add(1);
    }

    /// Waits (bounded by `timeout`) until all in-flight starts across the entire host finish.
    pub fn wait_all_drained(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while st.in_flight_total > 0 {
            let rem = deadline.saturating_duration_since(Instant::now());
            if rem.is_zero() {
                return false;
            }
            let (guard, _) = self.drained.wait_timeout(st, rem).unwrap_or_else(std::sync::PoisonError::into_inner);
            st = guard;
        }
        true
    }
}

impl StartReservation {
    /// Returns `true` iff no host-auth, project-incarnation, member, or global fence invalidated
    /// this start while `probe_in_env` or `engine.start_in_env` was in flight.
    pub fn is_valid(&self) -> bool {
        let st = self.gate.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.global_gen != self.global_gen {
            return false;
        }
        if self.scope == StartScope::HostAuth && st.host_auth_gen != self.host_auth_gen {
            return false;
        }
        if let Some(inc) = self.project_incarnation {
            if st.project_incarnation_gens.get(&inc).copied().unwrap_or(0) != self.project_incarnation_gen {
                return false;
            }
        }
        if let Some(m) = self.member_id {
            if st.member_all_gens.get(&m).copied().unwrap_or(0) != self.member_all_gen {
                return false;
            }
            if st.member_task_gens.get(&(m, self.task_id)).copied().unwrap_or(0) != self.member_task_gen {
                return false;
            }
        }
        true
    }
}

impl Drop for StartReservation {
    fn drop(&mut self) {
        let mut st = self.gate.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.scope == StartScope::HostAuth {
            st.in_flight_host_auth = st.in_flight_host_auth.saturating_sub(1);
        }
        if let Some(inc) = self.project_incarnation {
            if let Some(cnt) = st.in_flight_project_incarnation.get_mut(&inc) {
                *cnt = cnt.saturating_sub(1);
                if *cnt == 0 {
                    st.in_flight_project_incarnation.remove(&inc);
                }
            }
        }
        if let Some(m) = self.member_id {
            if let Some(cnt) = st.in_flight_member.get_mut(&m) {
                *cnt = cnt.saturating_sub(1);
                if *cnt == 0 {
                    st.in_flight_member.remove(&m);
                }
            }
        }
        st.in_flight_total = st.in_flight_total.saturating_sub(1);
        self.gate.drained.notify_all();
    }
}

// ---------------------------------------------------------------------------
// ActiveDiagnosticRegistry (retains unclosed diagnostic children on CleanupPending)
// ---------------------------------------------------------------------------

/// Active host-wide subprocess registry holding live (and cleanup-pending) Layer 3 diagnostic
/// sessions for `BrowserService`.
#[derive(Default)]
pub struct ActiveDiagnosticRegistry {
    entries: Mutex<Vec<ActiveDiagnosticEntry>>,
}

pub struct ActiveDiagnosticEntry {
    pub id: String,
    pub project_incarnation: u64,
    pub member_id: Option<i64>,
    pub task_id: Option<i64>,
    pub session: Arc<dyn super::OwnedBrowserSession>,
}

impl ActiveDiagnosticRegistry {
    pub fn register(
        &self,
        project_incarnation: u64,
        member_id: Option<i64>,
        task_id: Option<i64>,
        session: Arc<dyn super::OwnedBrowserSession>,
    ) -> String {
        let id = format!("diag-{}", uuid::Uuid::new_v4().simple());
        let mut list = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        list.push(ActiveDiagnosticEntry { id: id.clone(), project_incarnation, member_id, task_id, session });
        id
    }

    pub fn unregister(&self, id: &str) {
        let mut list = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        list.retain(|e| e.id != id);
    }

    pub fn has_active(&self) -> bool {
        !self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner).is_empty()
    }

    /// Stops ALL diagnostic sessions on this host (used during host-wide `BrowserAuthOpen` /
    /// `Resume` / `Stop` / `Clear`). Any session whose `close` returns `CleanupPending` or `Err`
    /// is RETAINED so subsequent `Stop` / `Clear` retries.
    pub fn stop_host_diagnostics(&self, deadline_ms: u64) -> (usize, Option<String>) {
        let entries = {
            let mut list = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            std::mem::take(&mut *list)
        };
        let (stopped, pending_detail, retained) = stop_entries(entries, deadline_ms);
        if !retained.is_empty() {
            let mut list = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            list.extend(retained);
        }
        (stopped, pending_detail)
    }

    /// Stops ONLY diagnostic sessions owned by removed `project_incarnation`. Retains any
    /// `CleanupPending` handle so host `Stop`/`Clear` can still retry it.
    pub fn stop_project_incarnation(
        &self,
        project_incarnation: u64,
        deadline_ms: u64,
        start_gate: &Arc<StartGate>,
    ) -> (usize, Option<String>) {
        let matched: Vec<(ActiveDiagnosticEntry, StartReservation)> = {
            let mut list = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut keep = Vec::new();
            let mut take = Vec::new();
            for entry in list.drain(..) {
                if entry.project_incarnation == project_incarnation {
                    let close_res = start_gate.reserve_close(StartScope::HostAuth, Some(entry.project_incarnation));
                    take.push((entry, close_res));
                } else {
                    keep.push(entry);
                }
            }
            *list = keep;
            take
        };
        let mut stopped = 0;
        let mut pending = None;
        for (entry, close_res) in matched {
            let (s, detail, retained) = stop_entries(vec![entry], deadline_ms);
            stopped += s;
            if let Some(d) = detail {
                pending.get_or_insert(d);
            }
            if !retained.is_empty() {
                let mut list = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                list.extend(retained);
            }
            drop(close_res);
        }
        (stopped, pending)
    }

    pub fn stop_member(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        deadline_ms: u64,
        start_gate: &Arc<StartGate>,
    ) -> usize {
        let matched: Vec<(ActiveDiagnosticEntry, StartReservation)> = {
            let mut list = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut keep = Vec::new();
            let mut take = Vec::new();
            for entry in list.drain(..) {
                let matches_member = entry.member_id == Some(member_id);
                let matches_task = task_id.is_none() || entry.task_id == task_id;
                if matches_member && matches_task {
                    let close_res = start_gate.reserve_close(StartScope::HostAuth, Some(entry.project_incarnation));
                    take.push((entry, close_res));
                } else {
                    keep.push(entry);
                }
            }
            *list = keep;
            take
        };
        let mut stopped = 0;
        for (entry, close_res) in matched {
            let (s, _, retained) = stop_entries(vec![entry], deadline_ms);
            stopped += s;
            if !retained.is_empty() {
                let mut list = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                list.extend(retained);
            }
            drop(close_res);
        }
        stopped
    }

    pub fn stop_all(&self, deadline_ms: u64, start_gate: &Arc<StartGate>) -> usize {
        let entries: Vec<(ActiveDiagnosticEntry, StartReservation)> = {
            let mut list = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            list.drain(..)
                .map(|e| {
                    let close_res = start_gate.reserve_close(StartScope::HostAuth, Some(e.project_incarnation));
                    (e, close_res)
                })
                .collect()
        };
        let mut stopped = 0;
        for (entry, close_res) in entries {
            let (s, _, retained) = stop_entries(vec![entry], deadline_ms);
            stopped += s;
            if !retained.is_empty() {
                let mut list = self.entries.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                list.extend(retained);
            }
            drop(close_res);
        }
        stopped
    }
}

fn stop_entries(
    entries: Vec<ActiveDiagnosticEntry>,
    deadline_ms: u64,
) -> (usize, Option<String>, Vec<ActiveDiagnosticEntry>) {
    let mut stopped = 0;
    let mut pending = None;
    let mut retained = Vec::new();
    for entry in entries {
        match entry.session.close(deadline_ms) {
            Ok(BrowserShutdownState::CleanupPending { detail }) => {
                pending.get_or_insert(detail);
                retained.push(entry);
            }
            Ok(BrowserShutdownState::Closed | BrowserShutdownState::AlreadyClosed) => {
                stopped += 1;
            }
            Err(err) => {
                pending.get_or_insert_with(|| err.to_string());
                retained.push(entry);
            }
        }
    }
    (stopped, pending, retained)
}
