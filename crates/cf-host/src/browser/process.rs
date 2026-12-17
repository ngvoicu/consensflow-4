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
    /// NEVER points to a persistent project profile directory.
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
    /// Stdin, stdout, and stderr all discarded to `/dev/null` (used by manual sign-in browser & `Xvnc`).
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
    if spec.hide_window {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = cf_process::while_starting(|| cmd.spawn())?;
    let pid = child.id();
    let identity = cf_process::identity::of(pid);
    let tree_root = cf_process::tree::known(pid);
    let boot_id = cf_process::identity::boot();
    let record_id = format!("bp-{}", uuid::Uuid::new_v4().simple());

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
            "failed to persist owned browser process record to recovery manifest"
        );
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
    let deadline = Instant::now() + Duration::from_millis(deadline_ms.clamp(200, 15_000));
    let mut already_exited = matches!(tracked.child.try_wait(), Ok(Some(_)));

    // 1. If requested (e.g. manual browser flushing cookies/storage), send graceful TERM first.
    if !already_exited && graceful_first {
        if let Some(id) = &tracked.identity {
            let _ = cf_process::identity::ask_to_end(id);
        }
        let grace_end = (Instant::now() + Duration::from_millis(1200)).min(deadline);
        while Instant::now() < grace_end {
            if matches!(tracked.child.try_wait(), Ok(Some(_))) {
                already_exited = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
    }

    // 2. End the whole process tree (catches Chrome renderer/GPU/helper descendants even if root exited).
    //    Do NOT assume `tree_confirmed = true` when `tree_root` is None: only confirm when
    //    `tree::end` explicitly confirms `Nothing`/`Under(true)` OR (when no tree handle exists)
    //    both `already_exited && identity_gone`.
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
                let _ = cf_process::identity::end_now(id);
            }
            let _ = tracked.child.kill();
        }
        while Instant::now() < deadline {
            match tracked.child.try_wait() {
                Ok(Some(_)) => {
                    already_exited = true;
                    break;
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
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

    // 4. Verify identity no longer lives on the OS.
    let identity_gone = match &tracked.identity {
        Some(id) => !is_same_live_process(id.pid, Some(id.unique), Some(id.version)),
        None => already_exited,
    };
    let tree_confirmed = tree_end_confirmed.unwrap_or(already_exited && identity_gone);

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
            reasons.push(format!("process {} did not confirm exit within {deadline_ms} ms", tracked.record.pid));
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
    let identity_gone = match &tracked.identity {
        Some(id) => !is_same_live_process(id.pid, Some(id.unique), Some(id.version)),
        None => true,
    };
    let desc_deadline = Instant::now() + Duration::from_millis(1_500);
    let tree_gone = match &tracked.tree_root {
        Some(root) => match cf_process::tree::end(root) {
            cf_process::tree::Ending::Nothing => true,
            cf_process::tree::Ending::Under(handle) => join_within(handle, desc_deadline),
            cf_process::tree::Ending::Unknown => false,
        },
        None => identity_gone,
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

/// Checks whether `pid` is currently running with the EXACT recorded `(unique, version)` identity.
pub fn is_same_live_process(pid: u32, expected_unique: Option<u64>, expected_version: Option<u32>) -> bool {
    if pid <= 1 || pid == std::process::id() {
        return false;
    }
    let Some(now) = cf_process::identity::of(pid) else {
        return false;
    };
    match (expected_unique, expected_version) {
        (Some(u), Some(v)) => now.unique == u && now.version == v,
        (Some(u), None) => now.unique == u,
        (None, _) => false,
    }
}

/// Host-startup orphan reconciliation (`eval-bcu-04` §Crash containment, `eval-bcu-06` R3/R7).
///
/// Inspects `<browser_root>/owned-processes.json`, verifies exact `(pid, start_unique, start_version)`
/// and `boot_id` against live processes before sending any signal (never killing reused PIDs or
/// unrelated processes; never signalling when neither confirmed matching `boot_id` nor exact
/// `(start_unique, start_version)` can prove identity), terminates confirmed stale owned processes,
/// cleans safe ephemeral temp dirs, and rewrites the manifest. Returns the count of confirmed stale
/// processes reaped.
pub fn reconcile_orphans(data_dir: &Path) -> usize {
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
            // Exact `(pid, start_unique, start_version)` verification works even when `boot_id` is absent.
            if let Some(live) = cf_process::identity::of(rec.pid) {
                if live.unique == unique && live.version == version {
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
                        let _ = cf_process::identity::ask_to_end(&live);
                        wait_until_gone(rec.pid, unique, version, Duration::from_millis(500));
                    }
                    if is_same_live_process(rec.pid, Some(unique), Some(version)) {
                        let _ = cf_process::identity::end_now(&live);
                        wait_until_gone(rec.pid, unique, version, Duration::from_millis(800));
                    }
                    if is_same_live_process(rec.pid, Some(unique), Some(version)) {
                        still_alive = true;
                        tree_confirmed = false;
                    } else {
                        reaped += 1;
                        tree_confirmed = tree_res.unwrap_or(true);
                    }
                } else {
                    // PID was reused by a completely different process -> original owned process is dead!
                    tree_confirmed = true;
                }
            } else {
                // PID is no longer live on the OS -> confirmed exited.
                tree_confirmed = true;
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
/// `<browser_root>/diag`, or a `cf4v-*` directory in the OS temp dir (and NEVER touches `profiles/`).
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

#[derive(Default)]
struct StartGateState {
    global_gen: u64,
    project_gens: HashMap<String, u64>,
    member_task_gens: HashMap<(i64, Option<i64>), u64>,
    member_all_gens: HashMap<i64, u64>,
    in_flight_project: HashMap<String, usize>,
    in_flight_member: HashMap<i64, usize>,
    in_flight_total: usize,
}

/// Coordinates generation fences and in-flight `engine.start_in_env` reservations so
/// `BrowserAuthOpen`, `BrowserAuthStop`, `BrowserAuthClear`, `stop_member_sessions`, and
/// `stop_all_sessions` never race a concurrent `engine.start` call.
#[derive(Default)]
pub struct StartGate {
    state: Mutex<StartGateState>,
    drained: Condvar,
}

/// RAII reservation held across one `engine.start_in_env` invocation.
pub struct StartReservation {
    gate: Arc<StartGate>,
    project_slug: String,
    member_id: Option<i64>,
    task_id: Option<i64>,
    global_gen: u64,
    project_gen: u64,
    member_task_gen: u64,
    member_all_gen: u64,
}

impl StartGate {
    pub fn reserve(
        self: &Arc<Self>,
        project_slug: &str,
        member_id: Option<i64>,
        task_id: Option<i64>,
    ) -> StartReservation {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let global_gen = st.global_gen;
        let project_gen = st.project_gens.get(project_slug).copied().unwrap_or(0);
        let member_task_gen = member_id.and_then(|m| st.member_task_gens.get(&(m, task_id)).copied()).unwrap_or(0);
        let member_all_gen = member_id.and_then(|m| st.member_all_gens.get(&m).copied()).unwrap_or(0);

        *st.in_flight_project.entry(project_slug.to_owned()).or_insert(0) += 1;
        if let Some(m) = member_id {
            *st.in_flight_member.entry(m).or_insert(0) += 1;
        }
        st.in_flight_total += 1;

        StartReservation {
            gate: Arc::clone(self),
            project_slug: project_slug.to_owned(),
            member_id,
            task_id,
            global_gen,
            project_gen,
            member_task_gen,
            member_all_gen,
        }
    }

    /// Reserves an in-flight close slot on `project_slug` BEFORE detaching a session from its
    /// registry so a concurrent `BrowserAuthOpen` / `Clear` / `Stop` calling `wait_project_drained`
    /// waits until `session.close(...)` finishes AND any `CleanupPending` handle is published into
    /// `pending_cleanup` (closing the detach-to-pending-cleanup race window).
    pub fn reserve_close(self: &Arc<Self>, project_slug: &str) -> StartReservation {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let global_gen = st.global_gen;
        let project_gen = st.project_gens.get(project_slug).copied().unwrap_or(0);
        *st.in_flight_project.entry(project_slug.to_owned()).or_insert(0) += 1;
        st.in_flight_total += 1;

        StartReservation {
            gate: Arc::clone(self),
            project_slug: project_slug.to_owned(),
            member_id: None,
            task_id: None,
            global_gen,
            project_gen,
            member_task_gen: 0,
            member_all_gen: 0,
        }
    }

    /// Bumps the generation fence for `project_slug` (invalidating any in-flight starts on it).
    pub fn bump_project(&self, project_slug: &str) {
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = st.project_gens.entry(project_slug.to_owned()).or_insert(0);
        *entry = entry.saturating_add(1);
    }

    /// Waits (bounded by `timeout`) until all in-flight starts for `project_slug` finish and self-close.
    pub fn wait_project_drained(&self, project_slug: &str, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut st = self.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        while st.in_flight_project.get(project_slug).copied().unwrap_or(0) > 0 {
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
    /// Returns `true` iff no project/member/global stop or auth handover invalidated this start
    /// while `engine.start_in_env` was in flight.
    pub fn is_valid(&self) -> bool {
        let st = self.gate.state.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if st.global_gen != self.global_gen {
            return false;
        }
        if st.project_gens.get(&self.project_slug).copied().unwrap_or(0) != self.project_gen {
            return false;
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
        if let Some(cnt) = st.in_flight_project.get_mut(&self.project_slug) {
            *cnt = cnt.saturating_sub(1);
            if *cnt == 0 {
                st.in_flight_project.remove(&self.project_slug);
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

/// Active subprocess registry mapping project slugs to live (and cleanup-pending) diagnostic
/// sessions for `BrowserService`.
#[derive(Default)]
pub struct ActiveDiagnosticRegistry {
    by_project: Mutex<HashMap<String, Vec<ActiveDiagnosticEntry>>>,
}

pub struct ActiveDiagnosticEntry {
    pub id: String,
    pub member_id: Option<i64>,
    pub task_id: Option<i64>,
    pub session: Arc<dyn super::OwnedBrowserSession>,
}

impl ActiveDiagnosticRegistry {
    pub fn register(
        &self,
        project_slug: &str,
        member_id: Option<i64>,
        task_id: Option<i64>,
        session: Arc<dyn super::OwnedBrowserSession>,
    ) -> String {
        let id = format!("diag-{}", uuid::Uuid::new_v4().simple());
        let mut map = self.by_project.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        map.entry(project_slug.to_owned()).or_default().push(ActiveDiagnosticEntry {
            id: id.clone(),
            member_id,
            task_id,
            session,
        });
        id
    }

    pub fn unregister(&self, project_slug: &str, id: &str) {
        let mut map = self.by_project.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(list) = map.get_mut(project_slug) {
            list.retain(|e| e.id != id);
            if list.is_empty() {
                map.remove(project_slug);
            }
        }
    }

    pub fn has_active_for_project(&self, project_slug: &str) -> bool {
        let map = self.by_project.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        map.get(project_slug).is_some_and(|list| !list.is_empty())
    }

    /// Stops all diagnostic sessions for `project_slug`. Any session whose `close` returns
    /// `CleanupPending` or `Err` is RETAINED in the registry so subsequent `Stop`/`Clear` retries!
    pub fn stop_project(&self, project_slug: &str, deadline_ms: u64) -> (usize, Option<String>) {
        let entries = {
            let mut map = self.by_project.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.remove(project_slug).unwrap_or_default()
        };
        let (stopped, pending_detail, retained) = stop_entries(entries, deadline_ms);
        if !retained.is_empty() {
            let mut map = self.by_project.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.entry(project_slug.to_owned()).or_default().extend(retained);
        }
        (stopped, pending_detail)
    }

    pub fn stop_member(
        &self,
        member_id: i64,
        task_id: Option<i64>,
        deadline_ms: u64,
        start_gate: &Arc<StartGate>,
    ) -> usize {
        let mut matched: Vec<(String, ActiveDiagnosticEntry, StartReservation)> = Vec::new();
        {
            let mut map = self.by_project.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.retain(|slug, list| {
                let mut keep = Vec::new();
                for entry in list.drain(..) {
                    let matches_member = entry.member_id == Some(member_id);
                    let matches_task = task_id.is_none() || entry.task_id == task_id;
                    if matches_member && matches_task {
                        let close_res = start_gate.reserve_close(slug);
                        matched.push((slug.clone(), entry, close_res));
                    } else {
                        keep.push(entry);
                    }
                }
                *list = keep;
                !list.is_empty()
            });
        }
        let mut stopped = 0;
        for (slug, entry, close_res) in matched {
            let (s, _, retained) = stop_entries(vec![entry], deadline_ms);
            stopped += s;
            if !retained.is_empty() {
                let mut map = self.by_project.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                map.entry(slug).or_default().extend(retained);
            }
            drop(close_res);
        }
        stopped
    }

    pub fn stop_all(&self, deadline_ms: u64, start_gate: &Arc<StartGate>) -> usize {
        let entries: Vec<(String, ActiveDiagnosticEntry, StartReservation)> = {
            let mut map = self.by_project.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            map.drain()
                .flat_map(|(slug, list)| {
                    list.into_iter().map(move |e| {
                        let close_res = start_gate.reserve_close(&slug);
                        (slug.clone(), e, close_res)
                    })
                })
                .collect()
        };
        let mut stopped = 0;
        for (slug, entry, close_res) in entries {
            let (s, _, retained) = stop_entries(vec![entry], deadline_ms);
            stopped += s;
            if !retained.is_empty() {
                let mut map = self.by_project.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                map.entry(slug).or_default().extend(retained);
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
