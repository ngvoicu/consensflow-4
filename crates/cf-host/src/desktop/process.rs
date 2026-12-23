//! Owned process supervision, Unix start-gate pipe & independent EOF watchdog, Windows suspended
//! resume gate & Job Object verification, crash-safe ownership manifest, immediate kill-and-verify
//! teardown, and fail-closed host-startup crash reconciliation for Computer Use (`[BCU-09]`,
//! `eval-bcu-05` §Host ownership #5).
//!
//! Design invariants:
//! - **Unix:** spawns an independent EOF watchdog sibling process first (holding ONLY the read-end
//!   of a `FD_CLOEXEC` parent-liveness pipe that is NEVER inherited by the worker or descendants),
//!   then spawns the worker paused in `pre_exec` on a start-gate pipe (`FD_CLOEXEC` on both ends)
//!   inside its own private process group (`setpgid(0, 0)`). Before releasing the start-gate
//!   (`b"G"`), the parent captures OS identity, arms the watchdog with `worker_pgid`, persists &
//!   fsyncs `desktop-owned-processes.json` (`0o600`, atomic) + the session-lock sibling manifest,
//!   and runs the final atomic cancel/deadline/authorization gate. Aborting before releasing the
//!   gate guarantees ZERO worker execution (`NotDelivered`). On parent `SIGKILL`, the watchdog
//!   immediately observes EOF and runs `kill -9 -$WORKER_PGID` even if the worker is blocked in AX.
//! - **Windows:** spawns with `CREATE_SUSPENDED | CREATE_NO_WINDOW`, attaches to a non-inheritable
//!   kill-on-close Job Object via `cf_process::tree::known_contained`, captures OS identity,
//!   persists & fsyncs the crash record, runs the final atomic cancel/deadline/authorization gate,
//!   and ONLY THEN calls `cf_process::tree::resume_suspended`. Exit confirmation strictly requires
//!   `active_job_processes == Some(0)` or positive `cf_process::tree::end` confirmation (never
//!   treating `None` query failure as empty).
//! - **Fail-closed crash reconciliation:** `reconcile_owned_leftovers` coordinates across CF homes
//!   via `DesktopSessionLock`, refuses to kill any PID when `boot_id` is unknown/missing, refuses
//!   to treat missing/unreadable identity, unverified executable path, or corrupt manifest JSON as
//!   clean (preserving the corrupt file/uncertain record and returning `Err` so the host stays in
//!   `CleanupFailed` and blocks admission).

use std::ffi::OsString;
#[cfg(any(unix, windows))]
use std::io::Read as _;
use std::io::Write as _;
use std::path::{Component, Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use cf_base::env::Env;
use cf_base::time::{Clock as _, SystemClock};
use cf_proto::DesktopErrorCode;
use serde::{Deserialize, Serialize};

use super::session_lock::{DesktopSessionLock, SessionLockAcquireError, SessionLockMetadata};
use crate::lease::{PreStartFence, SpawnGate};

/// Crash-safe ownership manifest persisted atomically (`0o600` on Unix) under `<state_root>/`.
pub const OWNED_DESKTOP_PROCESSES_FILE: &str = "desktop-owned-processes.json";

/// Environment variable passing the inherited parent-liveness pipe read-end FD on Unix.
pub const PARENT_LIVENESS_FD_ENV: &str = "CF4_DESKTOP_PARENT_FD";
/// Environment variable selecting the hidden release-only held-input guard entrypoint (`T-1929` §3.3).
pub const RELEASE_GUARD_ENV: &str = "CF4_DESKTOP_RELEASE_GUARD";
/// Environment variable carrying the private guard request pipe FD (worker write / guard read).
pub const GUARD_REQ_FD_ENV: &str = "CF4_DESKTOP_GUARD_REQ_FD";
/// Environment variable carrying the private guard ack pipe FD (guard write / worker read).
pub const GUARD_ACK_FD_ENV: &str = "CF4_DESKTOP_GUARD_ACK_FD";
/// Environment variable carrying the guard -> host release status pipe write FD.
pub const GUARD_STATUS_FD_ENV: &str = "CF4_DESKTOP_GUARD_STATUS_FD";
/// Environment variable carrying the host -> guard liveness/cancel pipe read FD.
pub const GUARD_HOST_FD_ENV: &str = "CF4_DESKTOP_GUARD_HOST_FD";
/// Environment variable carrying the worker PID monitored by the independent release guard.
pub const GUARD_WORKER_PID_ENV: &str = "CF4_DESKTOP_GUARD_WORKER_PID";

/// Default bounded verification window after immediate `SIGKILL` / `TerminateJobObject`.
pub const DEFAULT_KILL_VERIFY_TIMEOUT: Duration = Duration::from_millis(800);

/// Maximum manifest size accepted before failing closed as corrupt/oversized (1 MiB).
const MAX_MANIFEST_BYTES: u64 = 1024 * 1024;

/// Serializes atomic manifest updates across threads within this host process.
fn manifest_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Reason a pre-release gate callback aborted worker startup strictly BEFORE `execve` / resume.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreReleaseAbort {
    Cancelled,
    TimedOut,
    Unauthorized(String),
}

/// Typed worker launch error distinguishing guaranteed pre-start (`NotDelivered`) failures from
/// post-gate (`Unknown` for mutations) failures (`[BCU-09]`, Blocker #2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DesktopSpawnError {
    /// Failed or aborted strictly BEFORE releasing the Unix start-gate / Windows resume gate (or
    /// `execve` itself failed): guaranteed zero worker execution (`NotDelivered`).
    PreStart { code: DesktopErrorCode, message: String },
    /// Failed AFTER releasing the Unix start-gate / Windows resume gate: worker may have started
    /// executing, so mutating ops MUST report `Unknown` (never `NotDelivered`!).
    PostStart { code: DesktopErrorCode, message: String },
}

impl std::fmt::Display for DesktopSpawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::PreStart { message, .. } | Self::PostStart { message, .. } => f.write_str(message),
        }
    }
}

impl std::error::Error for DesktopSpawnError {}

/// Non-secret OS identity of the host process that spawned a desktop worker (`[BCU-09]`, #9).
/// Used on Windows startup reconciliation to independently verify whether the previous host's
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` handle has been closed by the kernel on host exit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerHostIdentity {
    pub pid: u32,
    pub start_unique: u64,
    pub start_version: u32,
}

impl OwnerHostIdentity {
    pub fn current() -> Option<Self> {
        let id = cf_process::identity::of(std::process::id())?;
        Some(Self { pid: id.pid, start_unique: id.unique, start_version: id.version })
    }
}

/// Strictly non-secret ownership record persisted before releasing worker execution (`eval-bcu-05`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnedDesktopProcessRecord {
    pub record_id: String,
    /// The host removes this record only after receiving a verified release receipt.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub release_pending: bool,
    pub pid: u32,
    pub pgid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_unique: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_id: Option<String>,
    pub executable_path: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_exe_path: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    pub host_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_host: Option<OwnerHostIdentity>,
    pub state_dir: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ad_home: Option<PathBuf>,
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct OwnedDesktopManifest {
    version: u32,
    records: Vec<OwnedDesktopProcessRecord>,
}

/// Configuration for spawning one supervised desktop worker child.
#[derive(Debug, Clone)]
pub struct DesktopWorkerSpawn {
    pub program: PathBuf,
    pub args: Vec<OsString>,
    pub env: Vec<(OsString, OsString)>,
    pub pipe_stdin: bool,
    pub host_id: String,
    pub state_root: PathBuf,
    pub state_dir: PathBuf,
    pub ad_home: PathBuf,
    /// Optional OS physical session lock path used to mirror ownership records into the shared
    /// session crash manifest across ConsensFlow homes (`[BCU-09]`, Blocker #8).
    pub session_lock_path: Option<PathBuf>,
    /// Optional mutex-synchronized spawn-commit gate + deadline shared with `DesktopLeaseManager`
    /// so `Stop`/revocation and OS start-gate (`b'G'` / `resume_suspended`) are strictly
    /// serialized with ZERO race window (`[BCU-09]`, Blocker #2/#16).
    pub spawn_gate: Option<(Arc<SpawnGate>, Instant)>,
    /// When `true`, spawns an independent release-only held-input guard outside the worker's
    /// process group (`T-1929` §3.3) so Stop / SIGKILL / timeout / EOF always issues pending ups
    /// in reverse order and fails closed into `CleanupPending` if cleanup cannot be proven.
    pub use_release_guard: bool,
}

/// Sibling process manifest co-located with [`DesktopSessionLock`] (`<lock_path>.processes.json`)
/// so separate ConsensFlow homes sharing one physical desktop session coordinate crash recovery.
pub(crate) fn session_manifest_path(lock_path: &Path) -> PathBuf {
    let mut os = lock_path.as_os_str().to_os_string();
    os.push(".processes.json");
    PathBuf::from(os)
}

/// Dedicated independent Unix EOF watchdog process holding ONLY the read-end of a `FD_CLOEXEC`
/// parent-liveness pipe. On parent `SIGKILL` (or abrupt death), the watchdog observes EOF on its
/// stdin pipe and immediately runs `kill -9 -$WORKER_PGID` even if the worker is blocked in AX.
#[cfg(unix)]
struct UnixWatchdog {
    child: Child,
    pgid: u32,
    stdin: Option<std::process::ChildStdin>,
    stopped: bool,
}

#[cfg(unix)]
impl UnixWatchdog {
    #[allow(
        clippy::disallowed_methods,
        reason = "independent POSIX EOF watchdog ensuring worker process group dies on host SIGKILL"
    )]
    fn spawn() -> std::io::Result<(Self, std::process::ChildStdout)> {
        use std::os::unix::process::CommandExt as _;

        // Wait for one line naming `pgid`, emit `R\n` ack and close stdout, then block waiting for
        // EOF on stdin (which arrives automatically if the parent host dies via SIGKILL).
        const SCRIPT: &str = concat!(
            "IFS= read -r pgid || exit 0; ",
            "printf 'R\\n'; ",
            "exec 1>&-; ",
            "while IFS= read -r _; do :; done; ",
            "case \"$pgid\" in ''|*[!0-9]*|0|1) exit 0 ;; esac; ",
            "kill -9 -\"$pgid\" 2>/dev/null; ",
            "sleep 0.05 2>/dev/null || :; ",
            "kill -9 -\"$pgid\" 2>/dev/null; ",
            "exit 0",
        );

        let sh = if Path::new("/bin/sh").is_file() { "/bin/sh" } else { "sh" };
        let mut cmd = std::process::Command::new(sh);
        cmd.args(["-c", SCRIPT])
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        cf_process::hold_only_the_streams(&mut cmd);
        // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates the watchdog in its own PGID
        // so killing the worker PGID never kills the watchdog and vice versa.
        unsafe {
            cmd.pre_exec(unix_sys::enter_private_group);
        }

        let mut child = cf_process::while_starting(|| cmd.spawn())?;
        let pgid = child.id();
        let stdin = child.stdin.take().ok_or_else(|| std::io::Error::other("watchdog stdin pipe unavailable"))?;
        let stdout = child.stdout.take().ok_or_else(|| std::io::Error::other("watchdog stdout pipe unavailable"))?;
        Ok((Self { child, pgid, stdin: Some(stdin), stopped: false }, stdout))
    }

    fn stdin_raw_fd(&self) -> std::ffi::c_int {
        self.stdin.as_ref().map_or(-1, std::os::fd::AsRawFd::as_raw_fd)
    }

    fn arm(&mut self, worker_pgid: u32, mut stdout: std::process::ChildStdout) -> std::io::Result<()> {
        let Some(stdin) = self.stdin.as_mut() else {
            return Err(std::io::Error::other("watchdog stdin closed before arming"));
        };
        writeln!(stdin, "{worker_pgid}")?;
        stdin.flush()?;
        let mut ack = [0u8; 2];
        stdout.read_exact(&mut ack)?;
        drop(stdout);
        if &ack != b"R\n" {
            return Err(std::io::Error::other("unexpected watchdog ready handshake"));
        }
        Ok(())
    }

    /// Terminates and reaps the watchdog cleanly BEFORE closing `stdin`, ensuring zero zombie
    /// watchdogs and guaranteeing a normally-stopped watchdog never observes EOF or signals a
    /// recycled PGID.
    fn stop_cleanly(&mut self) {
        if self.stopped {
            return;
        }
        self.stopped = true;
        kill_unix_group_now(self.pgid);
        let _ = self.child.kill();
        let _ = self.child.wait();
        // Drop `stdin` strictly AFTER the watchdog is reaped.
        self.stdin.take();
    }
}

#[cfg(unix)]
impl Drop for UnixWatchdog {
    fn drop(&mut self) {
        self.stop_cleanly();
    }
}

#[cfg(any(unix, windows))]
fn valid_guard_receipt(bytes: &[u8]) -> bool {
    #[derive(Deserialize)]
    #[serde(deny_unknown_fields)]
    struct Receipt {
        cleared: bool,
        released: u8,
    }
    // A derived struct also accepts a positional sequence. Require an object and
    // decode the original bytes so duplicate fields are still rejected.
    bytes.len() < 1024
        && matches!(serde_json::from_slice(bytes), Ok(serde_json::Value::Object(_)))
        && serde_json::from_slice::<Receipt>(bytes).is_ok_and(|r| r.cleared && r.released <= 16)
}

/// Independent short-lived release-only held-input guard running in its OWN process group
/// outside the worker kill group (`T-1929` §3.3). Survives worker `SIGKILL`, receives bounded
/// arm/disarm release plans over private pipes before any button/key down, and issues pending
/// ups in reverse order on Stop / SIGKILL / timeout / worker EOF / host EOF.
#[cfg(any(unix, windows))]
struct ReleaseGuard {
    child: Child,
    #[cfg(unix)]
    pgid: u32,
    host_write: Option<std::io::PipeWriter>,
    status_read: Option<std::io::PipeReader>,
    settled: Option<Result<(), String>>,
}

#[cfg(any(unix, windows))]
impl ReleaseGuard {
    #[cfg(unix)]
    #[allow(
        clippy::disallowed_methods,
        clippy::too_many_arguments,
        reason = "independent release-only held-input guard outside worker kill group"
    )]
    fn spawn(
        program: &Path,
        clean_env: &[(OsString, OsString)],
        worker_pid: u32,
        req_read: std::io::PipeReader,
        ack_write: std::io::PipeWriter,
        status_write: std::io::PipeWriter,
        host_read: std::io::PipeReader,
        status_read: std::io::PipeReader,
        host_write: std::io::PipeWriter,
    ) -> std::io::Result<Self> {
        use std::os::fd::AsRawFd as _;
        use std::os::unix::process::CommandExt as _;

        let req_read_fd = req_read.as_raw_fd();
        let ack_write_fd = ack_write.as_raw_fd();
        let status_write_fd = status_write.as_raw_fd();
        let host_read_fd = host_read.as_raw_fd();

        let mut cmd = std::process::Command::new(program);
        cmd.env_clear();
        for (k, v) in clean_env {
            let ks = k.to_string_lossy();
            if ks.starts_with("CF4_DESKTOP_") && ks != "CF4_DESKTOP_EXPECTED_TARGET" {
                continue;
            }
            cmd.env(k, v);
        }
        cmd.env(RELEASE_GUARD_ENV, "1")
            .env(GUARD_REQ_FD_ENV, req_read_fd.to_string())
            .env(GUARD_ACK_FD_ENV, ack_write_fd.to_string())
            .env(GUARD_STATUS_FD_ENV, status_write_fd.to_string())
            .env(GUARD_HOST_FD_ENV, host_read_fd.to_string())
            .env(GUARD_WORKER_PID_ENV, worker_pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        cf_process::hold_only_the_streams(&mut cmd);
        // SAFETY: only async-signal-safe `setpgid` + `fcntl(F_SETFD, 0)` on the 4 inherited FDs.
        unsafe {
            cmd.pre_exec(move || {
                unix_sys::pre_exec_release_guard(req_read_fd, ack_write_fd, status_write_fd, host_read_fd)
            });
        }
        let child = cmd.spawn()?;
        let pgid = child.id();
        drop(req_read);
        drop(ack_write);
        drop(status_write);
        drop(host_read);
        Ok(Self { child, pgid, host_write: Some(host_write), status_read: Some(status_read), settled: None })
    }

    fn terminate(&mut self) {
        #[cfg(unix)]
        kill_unix_group_now(self.pgid);
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    fn signal_cancel(&mut self) {
        self.host_write.take();
    }

    #[cfg(unix)]
    fn abort_before_worker_start(&mut self) {
        self.host_write.take();
        self.status_read.take();
        self.terminate();
        self.settled = Some(Ok(()));
    }

    fn wait_cleared(&mut self, timeout: Duration) -> Result<(), String> {
        if let Some(res) = &self.settled {
            return res.clone();
        }
        self.host_write.take();
        let Some(mut status_read) = self.status_read.take() else {
            let err = Err("Desktop held-input release guard status pipe was missing.".to_owned());
            self.settled = Some(err.clone());
            return err;
        };

        let (tx, rx) = std::sync::mpsc::channel::<std::io::Result<Vec<u8>>>();
        let reader = std::thread::spawn(move || {
            let mut buf = Vec::new();
            let res = (&mut status_read).take(1024).read_to_end(&mut buf).map(|_| buf);
            let _ = tx.send(res);
        });

        let wait_budget = timeout;
        let deadline = Instant::now() + timeout;
        let raw_result = match rx.recv_timeout(wait_budget) {
            Ok(Ok(bytes)) => {
                let _ = reader.join();
                let exited_cleanly = loop {
                    match self.child.try_wait() {
                        Ok(Some(status)) => break status.success(),
                        Ok(None) if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(5)),
                        _ => {
                            self.terminate();
                            break false;
                        }
                    }
                };
                let cleared = exited_cleanly && valid_guard_receipt(&bytes);
                if cleared {
                    Ok(())
                } else {
                    Err("Desktop held-input release guard could not prove all held inputs were released.".to_owned())
                }
            }
            Ok(Err(io_err)) => {
                self.terminate();
                let _ = reader.join();
                Err(format!("Desktop held-input release guard status read failed: {io_err}"))
            }
            Err(_) => {
                self.terminate();
                // A leaked writer cannot extend the cancellation deadline.
                drop(reader);
                Err(format!(
                    "Desktop held-input release guard did not confirm cleanup within {} ms.",
                    wait_budget.as_millis()
                ))
            }
        };
        self.settled = Some(raw_result.clone());
        raw_result
    }
}

#[cfg(any(unix, windows))]
impl Drop for ReleaseGuard {
    fn drop(&mut self) {
        if self.settled.is_none() {
            let _ = self.wait_cleared(Duration::from_millis(300));
        }
    }
}

/// Only these endpoints cross the worker boundary. The release guard is a sibling of
/// the suspended worker, so terminating the worker Job Object cannot terminate the guard.
#[cfg(windows)]
struct WindowsReleaseGuard {
    requests: std::io::PipeReader,
    acknowledgements: std::io::PipeWriter,
}

#[cfg(windows)]
impl WindowsReleaseGuard {
    // All callers hold cf_process::while_starting. The owners drop the child ends inside
    // that lock even on failure. No handle remains inheritable across another spawn.
    fn spawn_inheriting(
        command: &mut std::process::Command,
        pipes: &[(&str, std::os::windows::io::RawHandle)],
    ) -> std::io::Result<Child> {
        use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE_FLAG_INHERIT};
        for &(name, handle) in pipes {
            command.env(name, (handle as usize).to_string());
        }
        let result = pipes
            .iter()
            .try_for_each(|&(_, handle)| {
                // SAFETY: each handle is borrowed from a live pipe exclusively held by the spawner.
                if unsafe { SetHandleInformation(handle, HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
                    Err(std::io::Error::last_os_error())
                } else {
                    Ok(())
                }
            })
            .and_then(|()| command.spawn());
        for &(_, handle) in pipes {
            // SAFETY: same owners as above. Closing the pipe immediately also ends inheritance.
            unsafe {
                SetHandleInformation(handle, HANDLE_FLAG_INHERIT, 0);
            }
        }
        result
    }

    fn spawn_worker(command: &mut std::process::Command) -> std::io::Result<(Child, Self)> {
        use std::os::windows::io::AsRawHandle as _;
        let (requests, send) = std::io::pipe()?;
        let (receive, acknowledgements) = std::io::pipe()?;
        let worker = Self::spawn_inheriting(
            command,
            &[(GUARD_REQ_FD_ENV, send.as_raw_handle()), (GUARD_ACK_FD_ENV, receive.as_raw_handle())],
        )?;
        Ok((worker, Self { requests, acknowledgements }))
    }

    #[allow(clippy::disallowed_methods, reason = "independent release guard under cf_process::while_starting")]
    fn spawn(self, spec: &DesktopWorkerSpawn, pid: u32) -> std::io::Result<ReleaseGuard> {
        use std::os::windows::{io::AsRawHandle as _, process::CommandExt as _};
        use windows_sys::Win32::System::Threading::{CREATE_NEW_PROCESS_GROUP, CREATE_NO_WINDOW};
        let (status_read, status_write) = std::io::pipe()?;
        let (host_read, host_write) = std::io::pipe()?;
        let mut command = std::process::Command::new(&spec.program);
        command.env_clear();
        for (key, value) in &spec.env {
            if !key.to_string_lossy().starts_with("CF4_DESKTOP_") || key == "CF4_DESKTOP_EXPECTED_TARGET" {
                command.env(key, value);
            }
        }
        #[cfg(test)]
        if spec.env.iter().any(|(key, _)| key == "CF4_FAKE_RELEASE_RESULT") {
            command.args(&spec.args);
        }
        command
            .env(RELEASE_GUARD_ENV, "1")
            .env(GUARD_WORKER_PID_ENV, pid.to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
        let child = Self::spawn_inheriting(
            &mut command,
            &[
                (GUARD_REQ_FD_ENV, self.requests.as_raw_handle()),
                (GUARD_ACK_FD_ENV, self.acknowledgements.as_raw_handle()),
                (GUARD_STATUS_FD_ENV, status_write.as_raw_handle()),
                (GUARD_HOST_FD_ENV, host_read.as_raw_handle()),
            ],
        )?;
        Ok(ReleaseGuard { child, host_write: Some(host_write), status_read: Some(status_read), settled: None })
    }
}

/// Independent kill + verification handle shared between the async canceller and blocking waiter.
///
/// Dropping the last `Arc<WorkerKillControl>` closes the parent-liveness pipe and stops the
/// independent EOF watchdog cleanly on Unix.
pub struct WorkerKillControl {
    pub pid: u32,
    pub pgid: u32,
    pub record_id: String,
    identity: Option<cf_process::identity::Identity>,
    #[cfg_attr(not(windows), allow(dead_code))]
    tree_root: Option<cf_process::tree::Root>,
    state_root: PathBuf,
    state_dir: PathBuf,
    ad_home: PathBuf,
    session_lock_path: Option<PathBuf>,
    #[cfg(unix)]
    parent_liveness_write: Mutex<Option<std::io::PipeWriter>>,
    #[cfg(unix)]
    watchdog: Mutex<Option<UnixWatchdog>>,
    #[cfg(any(unix, windows))]
    release_guard: Mutex<Option<ReleaseGuard>>,
    #[cfg(windows)]
    windows_ending: Mutex<Option<cf_process::tree::Ending>>,
    #[cfg(windows)]
    windows_end_confirmed: std::sync::atomic::AtomicBool,
}

impl WorkerKillControl {
    /// Only the disposable macOS fixture may remove the guard mid-operation.
    #[cfg(all(test, target_os = "macos"))]
    pub(super) fn kill_fixture_guard(&self) -> std::io::Result<std::process::ExitStatus> {
        let mut slot = self.release_guard.lock().map_err(|_| std::io::Error::other("guard lock poisoned"))?;
        let guard = slot.as_mut().ok_or_else(|| std::io::Error::other("no release guard"))?;
        guard.child.kill()?;
        guard.child.wait()
    }

    /// Closes the Unix parent-liveness pipe write end (delivering immediate EOF to the worker)
    /// and signals any independent held-input release guard.
    pub fn close_liveness_pipe(&self) {
        #[cfg(unix)]
        {
            if let Ok(mut slot) = self.parent_liveness_write.lock() {
                slot.take();
            }
        }
        #[cfg(any(unix, windows))]
        {
            if let Ok(mut slot) = self.release_guard.lock() {
                if let Some(guard) = slot.as_mut() {
                    guard.signal_cancel();
                }
            }
        }
    }

    #[cfg(any(unix, windows))]
    fn wait_release_guard(&self, timeout: Duration) -> Result<(), String> {
        let mut guard_opt =
            self.release_guard.lock().map_err(|_| "Desktop held-input release guard lock was poisoned.".to_owned())?;
        if let Some(guard) = guard_opt.as_mut() {
            guard.wait_cleared(timeout)?;
        }
        Ok(())
    }

    /// Cleanly terminates and reaps the independent Unix EOF watchdog (zero zombies).
    fn stop_watchdog(&self) {
        #[cfg(unix)]
        {
            if let Ok(mut slot) = self.watchdog.lock() {
                if let Some(mut wd) = slot.take() {
                    wd.stop_cleanly();
                }
            }
        }
    }

    /// Immediately terminates the entire owned worker process group (Unix `SIGKILL` — zero 700ms
    /// graceful wait!) or Windows Job Object (`TerminateJobObject`).
    pub fn kill_now(&self) {
        self.close_liveness_pipe();
        #[cfg(unix)]
        {
            kill_unix_group_now(self.pgid);
            if let Some(id) = &self.identity {
                let _ = send_kill_to_same_process(id);
            }
        }
        #[cfg(windows)]
        {
            if let Some(root) = &self.tree_root {
                self.end_windows_job(root);
            }
            if let Some(id) = &self.identity {
                let _ = cf_process::identity::end_now(id);
            }
        }
    }

    /// Verifies that the worker process AND all owned descendants have completely exited within
    /// `timeout` (re-issuing immediate kill if anything lingers). Returns `Err` when exit cannot
    /// be confirmed so the caller enters `CleanupFailed` (`cleanup_pending = true`).
    pub fn verify_tree_empty(&self, timeout: Duration) -> Result<(), String> {
        let deadline = Instant::now() + timeout;

        #[cfg(unix)]
        {
            loop {
                let identity_gone = match &self.identity {
                    Some(id) => !is_same_live_process(id.pid, Some(id.unique), Some(id.version)),
                    None => true,
                };
                let group_empty = is_unix_group_empty(self.pgid);
                if identity_gone && group_empty {
                    self.stop_watchdog();
                    let rem = deadline.saturating_duration_since(Instant::now());
                    return self.wait_release_guard(rem);
                }
                if Instant::now() >= deadline {
                    return Err(format!(
                        "desktop worker pid {} / pgid {} did not confirm complete process-group exit within {} ms",
                        self.pid,
                        self.pgid,
                        timeout.as_millis()
                    ));
                }
                // Re-deliver immediate SIGKILL to catch descendants forked right at cancellation.
                kill_unix_group_now(self.pgid);
                if let Some(id) = &self.identity {
                    let _ = send_kill_to_same_process(id);
                }
                let sleep_for = Duration::from_millis(10).min(deadline.saturating_duration_since(Instant::now()));
                if !sleep_for.is_zero() {
                    std::thread::sleep(sleep_for);
                }
            }
        }

        #[cfg(windows)]
        {
            let Some(root) = &self.tree_root else {
                return Err(format!(
                    "Windows Job Object containment was unavailable for desktop worker pid {}",
                    self.pid
                ));
            };
            loop {
                let active_count = cf_process::tree::active_job_processes(root);
                let end_status = self.poll_windows_end_status();
                match classify_windows_job_verify_state(active_count, end_status) {
                    WindowsJobVerify::ConfirmedEmpty => {
                        self.windows_end_confirmed.store(true, std::sync::atomic::Ordering::SeqCst);
                        cf_process::tree::forget_terminal(root);
                        return self.wait_release_guard(deadline.saturating_duration_since(Instant::now()));
                    }
                    WindowsJobVerify::FailedClosed(reason) => {
                        return Err(format!(
                            "Windows desktop worker pid {} exit could not be confirmed ({reason})",
                            self.pid
                        ));
                    }
                    WindowsJobVerify::StillActive => {
                        if Instant::now() >= deadline {
                            return Err(format!(
                                "Windows Job Object for desktop worker pid {} did not confirm empty within {} ms",
                                self.pid,
                                timeout.as_millis()
                            ));
                        }
                        if active_count.is_some_and(|n| n > 0) {
                            self.end_windows_job(root);
                        }
                    }
                }
                let sleep_for = Duration::from_millis(10).min(deadline.saturating_duration_since(Instant::now()));
                if !sleep_for.is_zero() {
                    std::thread::sleep(sleep_for);
                }
            }
        }

        #[cfg(not(any(unix, windows)))]
        {
            let _ = deadline;
            Ok(())
        }
    }

    #[cfg(windows)]
    fn end_windows_job(&self, root: &cf_process::tree::Root) {
        use cf_process::tree::{self, Ending};
        let mut slot = self.windows_ending.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if slot.is_some() || self.windows_end_confirmed.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        // end() forgets a job once it has observed Some(0). A missing job
        // before the call cannot supply that proof, even for Ending::Nothing.
        let tracked = tree::active_job_processes(root).is_some();
        let ending = tree::end(root);
        *slot = Some(if tracked { ending } else { Ending::Unknown });
    }

    #[cfg(windows)]
    fn poll_windows_end_status(&self) -> WindowsEndStatus {
        if self.windows_end_confirmed.load(std::sync::atomic::Ordering::SeqCst) {
            return WindowsEndStatus::Confirmed(true);
        }
        let Ok(mut slot) = self.windows_ending.lock() else {
            return WindowsEndStatus::Confirmed(false);
        };
        match slot.as_ref() {
            None => WindowsEndStatus::NotStarted,
            Some(cf_process::tree::Ending::Nothing) => {
                self.windows_end_confirmed.store(true, std::sync::atomic::Ordering::SeqCst);
                slot.take();
                WindowsEndStatus::Confirmed(true)
            }
            Some(cf_process::tree::Ending::Unknown) => {
                slot.take();
                WindowsEndStatus::Confirmed(false)
            }
            Some(cf_process::tree::Ending::Under(handle)) => {
                if handle.is_finished() {
                    let taken = slot.take();
                    if let Some(cf_process::tree::Ending::Under(h)) = taken {
                        let ok = matches!(h.join(), Ok(true));
                        if ok {
                            self.windows_end_confirmed.store(true, std::sync::atomic::Ordering::SeqCst);
                        }
                        WindowsEndStatus::Confirmed(ok)
                    } else {
                        WindowsEndStatus::Confirmed(false)
                    }
                } else {
                    WindowsEndStatus::InFlight
                }
            }
        }
    }

    /// Checks whether any stray descendants remain after normal child exit; kills and verifies
    /// empty if any are found. Never treats a failed Windows Job query (`None`) as empty!
    pub fn ensure_no_stray_descendants(&self, timeout: Duration) -> Result<(), String> {
        self.close_liveness_pipe();
        #[cfg(unix)]
        {
            if is_unix_group_empty(self.pgid) {
                self.stop_watchdog();
                return self.wait_release_guard(timeout);
            }
            kill_unix_group_now(self.pgid);
            self.verify_tree_empty(timeout)
        }
        #[cfg(windows)]
        {
            let Some(root) = &self.tree_root else {
                return Err(format!("missing Windows Job Object for desktop worker pid {}", self.pid));
            };
            // Strictly require `Some(0)`; `None` (query failure) MUST NOT be treated as empty!
            if cf_process::tree::active_job_processes(root) == Some(0) {
                self.windows_end_confirmed.store(true, std::sync::atomic::Ordering::SeqCst);
                cf_process::tree::forget_terminal(root);
                return self.wait_release_guard(timeout);
            }
            self.kill_now();
            self.verify_tree_empty(timeout)
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = timeout;
            Ok(())
        }
    }

    /// Removes the crash-recovery record (and optionally `ad_home`, strictly bounded inside
    /// `self.state_dir`) strictly AFTER confirmed process and descendant teardown.
    pub fn finalize_confirmed_exit(&self, remove_ad_home: bool) -> Result<(), String> {
        self.close_liveness_pipe();
        self.stop_watchdog();
        #[cfg(windows)]
        if let Some(guard) = self.release_guard.lock().map_err(|_| "release guard lock poisoned")?.as_ref() {
            if !matches!(guard.settled, Some(Ok(()))) {
                return Err("Cannot clear desktop ownership without verified key release.".into());
            }
        }
        if remove_ad_home {
            // Verify `state_dir` lives under `state_root` and remove ONLY `ad_home` inside `state_dir`
            // so sibling lease directories can never be touched (`[BCU-09]`, Blocker #11).
            remove_owned_dir_under(&self.state_dir, &self.ad_home)?;
        }
        unrecord_owned_process_everywhere(&self.state_root, self.session_lock_path.as_deref(), &self.record_id)
    }
}

/// Pure Windows Job Object verification classifier (`[BCU-09]`, Blocker #9).
///
/// Strictly requires confirmed `Some(0)` from `active_job_processes` OR positive `Some(true)`
/// confirmation from `cf_process::tree::end`. Never treats `None` (query failure) as empty!
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsEndStatus {
    NotStarted,
    InFlight,
    Confirmed(bool),
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsJobVerify {
    ConfirmedEmpty,
    StillActive,
    FailedClosed(&'static str),
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn classify_windows_job_verify_state(
    active_job_processes: Option<u32>,
    end_status: WindowsEndStatus,
) -> WindowsJobVerify {
    match (active_job_processes, end_status) {
        (Some(0), _) | (None, WindowsEndStatus::Confirmed(true)) => WindowsJobVerify::ConfirmedEmpty,
        (Some(_), _) | (None, WindowsEndStatus::InFlight) => WindowsJobVerify::StillActive,
        // `active_job_processes == None` (query failed / job handle missing) without positive
        // `tree::end` confirmation MUST fail closed to CleanupPending!
        (None, WindowsEndStatus::Confirmed(false)) => {
            WindowsJobVerify::FailedClosed("Windows Job Object termination failed to confirm zero active processes")
        }
        (None, WindowsEndStatus::NotStarted) => WindowsJobVerify::FailedClosed(
            "Windows Job Object query returned None without positive termination confirmation",
        ),
    }
}

/// Outcome of polling `cf_process::tree::end` during Windows startup crash reconciliation
/// (`[BCU-09]`, Blocker #9). Distinct from [`WindowsEndStatus`] because `Ending::Nothing` on
/// Windows occurs whenever the process-local job table has no entry (`JOBS` is per-process) and
/// therefore MUST NOT be treated as positive empty proof when `active_job_processes` is `None`.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsStartupEndProof {
    NotStarted,
    InFlight,
    TreeEnded(bool),
    NothingFound,
    Failed,
}

#[cfg(windows)]
fn poll_windows_startup_ending(slot: &mut Option<cf_process::tree::Ending>, proof: &mut WindowsStartupEndProof) {
    if matches!(proof, WindowsStartupEndProof::TreeEnded(_) | WindowsStartupEndProof::Failed) {
        return;
    }
    match slot.as_ref() {
        None => {}
        Some(cf_process::tree::Ending::Nothing) => {
            slot.take();
            *proof = WindowsStartupEndProof::NothingFound;
        }
        Some(cf_process::tree::Ending::Unknown) => {
            slot.take();
            *proof = WindowsStartupEndProof::Failed;
        }
        Some(cf_process::tree::Ending::Under(handle)) => {
            if handle.is_finished() {
                if let Some(cf_process::tree::Ending::Under(h)) = slot.take() {
                    *proof = match h.join() {
                        Ok(true) => WindowsStartupEndProof::TreeEnded(true),
                        _ => WindowsStartupEndProof::Failed,
                    };
                } else {
                    *proof = WindowsStartupEndProof::Failed;
                }
            } else {
                *proof = WindowsStartupEndProof::InFlight;
            }
        }
    }
}

/// Pure Windows startup reconciliation classifier for a **live** verified desktop worker
/// (`[BCU-09]`, Blocker #9): requires `started_at` root AND either confirmed `Some(0)` job count
/// or positive `Ending::Under(true)` termination proof alongside `proc_gone`. Never accepts
/// missing root, `None` job count without proof, `Ending::Nothing`, or `Ending::Unknown`!
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn classify_windows_startup_live_outcome(
    has_root: bool,
    proc_gone: bool,
    active_job_processes: Option<u32>,
    end_proof: WindowsStartupEndProof,
) -> WindowsJobVerify {
    if !has_root {
        return WindowsJobVerify::FailedClosed("missing Windows started_at root for live desktop worker");
    }
    if matches!(end_proof, WindowsStartupEndProof::Failed | WindowsStartupEndProof::TreeEnded(false)) {
        return WindowsJobVerify::FailedClosed(
            "Windows tree::end failed to confirm termination of stale desktop worker",
        );
    }
    match (proc_gone, active_job_processes, end_proof) {
        (true, Some(0), _) => WindowsJobVerify::ConfirmedEmpty,
        (true, None, WindowsStartupEndProof::TreeEnded(true)) => WindowsJobVerify::ConfirmedEmpty,
        (_, Some(_), _) | (false, _, _) | (true, None, WindowsStartupEndProof::InFlight) => {
            WindowsJobVerify::StillActive
        }
        (true, None, WindowsStartupEndProof::NothingFound) => WindowsJobVerify::FailedClosed(
            "Windows Job Object unavailable and tree::end returned Nothing without positive termination proof",
        ),
        (true, None, WindowsStartupEndProof::NotStarted) => {
            WindowsJobVerify::FailedClosed("Windows Job Object unavailable and tree::end did not run")
        }
        (true, None, WindowsStartupEndProof::TreeEnded(false) | WindowsStartupEndProof::Failed) => {
            unreachable!("handled above")
        }
    }
}

/// Pure Windows startup reconciliation classifier for an **already-reaped** recorded worker
/// (`[BCU-09]`, Blocker #9): requires `started_at` root AND either confirmed `Some(0)` job count
/// OR independent positive proof that the owning host process holding the non-breakaway
/// `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` handle has already exited (`owner_host_confirmed_dead`).
/// Never treats `None` (process-local lookup miss or query failure) as empty without that proof!
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn classify_windows_startup_reaped_outcome(
    has_root: bool,
    active_job_processes: Option<u32>,
    owner_host_confirmed_dead: bool,
) -> WindowsJobVerify {
    if !has_root {
        return WindowsJobVerify::FailedClosed("missing Windows started_at root for reaped desktop worker");
    }
    match active_job_processes {
        Some(0) => WindowsJobVerify::ConfirmedEmpty,
        Some(_) => WindowsJobVerify::StillActive,
        None if owner_host_confirmed_dead => WindowsJobVerify::ConfirmedEmpty,
        None => WindowsJobVerify::FailedClosed(
            "Windows Job Object count unavailable and owning host exit unconfirmed; retaining uncertain record",
        ),
    }
}

/// Shared Windows startup reconciliation verification for BOTH `LiveProcessProbe::Reaped` AND
/// `LiveProcessProbe::Reused` (`[BCU-09]`, Blocker #9).
///
/// Unlike POSIX process groups, Windows can recycle `rec.pid` to an unrelated process even while
/// descendants in the old worker's Job Object remain alive. Both `Reaped` and `Reused` MUST
/// therefore run this exact proof without ever signalling the replacement process at `rec.pid`.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
fn verify_windows_exited_record_with(
    rec: &OwnedDesktopProcessRecord,
    current_host_pid: u32,
    probe_job_active: impl FnOnce(&cf_process::tree::Root) -> Option<u32>,
    probe_owner_host: impl FnOnce(&OwnerHostIdentity) -> LiveProcessProbe,
    forget_job: impl FnOnce(&cf_process::tree::Root),
) -> Result<(), String> {
    let win_root = rec.started_at.as_ref().filter(|s| !s.is_empty()).map(|started| cf_process::tree::Root {
        pid: rec.pid,
        started: started.clone(),
        tty: None,
        group: rec.pgid,
        session: 0,
    });
    let job_active = win_root.as_ref().and_then(probe_job_active);
    let owner_host_confirmed_dead = rec.owner_host.as_ref().is_some_and(|owner| {
        owner.pid != current_host_pid
            && matches!(probe_owner_host(owner), LiveProcessProbe::Reaped | LiveProcessProbe::Reused)
    });
    match classify_windows_startup_reaped_outcome(win_root.is_some(), job_active, owner_host_confirmed_dead) {
        WindowsJobVerify::ConfirmedEmpty => {
            if let Some(root) = &win_root {
                forget_job(root);
            }
            Ok(())
        }
        WindowsJobVerify::StillActive => Err(format!(
            "Windows Job Object for exited desktop worker pid {} still has active processes; failing closed",
            rec.pid
        )),
        WindowsJobVerify::FailedClosed(why) => {
            Err(format!("Windows startup recovery for exited desktop worker pid {} failed closed: {why}", rec.pid))
        }
    }
}

#[cfg(windows)]
fn verify_windows_exited_record(rec: &OwnedDesktopProcessRecord) -> Result<(), String> {
    verify_windows_exited_record_with(
        rec,
        std::process::id(),
        cf_process::tree::active_job_processes,
        |owner| inspect_live_recorded_process(owner.pid, owner.start_unique, owner.start_version),
        cf_process::tree::forget_terminal,
    )
}

/// Live spawned desktop worker paired with its independent [`WorkerKillControl`].
pub struct SupervisedWorker {
    pub child: Child,
    pub kill: Arc<WorkerKillControl>,
    pub record: OwnedDesktopProcessRecord,
}

/// Ensures a private host-owned directory exists with `0o700` permissions on Unix and a protected
/// owner-only DACL (`current user`, `SYSTEM`, `Administrators`) on Windows so `agent-desktop`
/// accepts `AGENT_DESKTOP_HOME` even when `%USERPROFILE%` / `%TEMP%` carries inherited group ACEs
/// (such as `CodexSandboxUsers`).
pub fn ensure_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut builder, 0o700);
    builder.create(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = std::fs::symlink_metadata(path)?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("desktop private directory {} is not a real directory", path.display()),
            ));
        }
        if meta.permissions().mode() & 0o077 != 0 {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700))?;
        }
    }
    #[cfg(windows)]
    {
        crate::launch_files::make_folder(path)?;
    }
    Ok(())
}

/// Spawns one supervised desktop worker subprocess with no extra pre-release abort predicate.
pub fn spawn_desktop_worker(spec: DesktopWorkerSpawn) -> Result<SupervisedWorker, DesktopSpawnError> {
    spawn_desktop_worker_gated(spec, |_| Ok(()))
}

/// Spawns one supervised desktop worker subprocess under [`cf_process::while_starting`],
/// establishing OS containment, arming the independent Unix EOF watchdog (or Windows Job Object),
/// persisting & fsyncing `<state_root>/desktop-owned-processes.json` (plus session manifest), and
/// running `before_release` STRICTLY BEFORE releasing the Unix start-gate (`execve`) or Windows
/// `resume_suspended` gate (`[BCU-09]`, Blockers #2 & #8).
#[allow(
    clippy::disallowed_methods,
    reason = "single centralized desktop worker spawner requiring private process group, Unix start-gate pipe, independent EOF watchdog, suspended Windows Job Object attachment, and pre-exec crash-record persistence"
)]
pub fn spawn_desktop_worker_gated<F>(
    mut spec: DesktopWorkerSpawn,
    before_release: F,
) -> Result<SupervisedWorker, DesktopSpawnError>
where
    F: FnOnce(&OwnedDesktopProcessRecord) -> Result<(), PreReleaseAbort>,
{
    // Blocker #8 defense-in-depth: refuse bare relative filenames or non-absolute paths so
    // `Command::new` can NEVER perform blind `PATH` resolution!
    if !spec.program.is_absolute() {
        return Err(DesktopSpawnError::PreStart {
            code: DesktopErrorCode::InvalidRequest,
            message: format!("refusing to execute non-absolute desktop worker path {}", spec.program.display()),
        });
    }
    let canonical_program = std::fs::canonicalize(&spec.program).map_err(|e| DesktopSpawnError::PreStart {
        code: DesktopErrorCode::Unsupported,
        message: format!("failed to canonicalize desktop worker executable {}: {e}", spec.program.display()),
    })?;
    if !canonical_program.is_absolute() || !canonical_program.is_file() {
        return Err(DesktopSpawnError::PreStart {
            code: DesktopErrorCode::InvalidRequest,
            message: format!("desktop worker executable {} is not a regular file", canonical_program.display()),
        });
    }
    spec.program = canonical_program;

    ensure_private_dir(&spec.state_root).map_err(|e| DesktopSpawnError::PreStart {
        code: DesktopErrorCode::Unsupported,
        message: format!("failed to prepare desktop state root: {e}"),
    })?;
    ensure_private_dir(&spec.state_dir).map_err(|e| DesktopSpawnError::PreStart {
        code: DesktopErrorCode::Unsupported,
        message: format!("failed to prepare desktop lease state directory: {e}"),
    })?;
    ensure_private_dir(&spec.ad_home).map_err(|e| DesktopSpawnError::PreStart {
        code: DesktopErrorCode::Unsupported,
        message: format!("failed to prepare desktop worker home directory: {e}"),
    })?;
    verify_dir_strictly_inside(&spec.state_root, &spec.state_dir)
        .map_err(|message| DesktopSpawnError::PreStart { code: DesktopErrorCode::InvalidRequest, message })?;
    verify_dir_strictly_inside(&spec.state_dir, &spec.ad_home)
        .map_err(|message| DesktopSpawnError::PreStart { code: DesktopErrorCode::InvalidRequest, message })?;

    // A failed private temp directory must stop the spawn, never fall back to a
    // system-wide path. Validate its parents before creating any descendants.
    ensure_private_dir(&spec.ad_home.join("tmp")).map_err(|e| DesktopSpawnError::PreStart {
        code: DesktopErrorCode::Unsupported,
        message: format!("failed to prepare private desktop temporary directory: {e}"),
    })?;

    #[cfg(unix)]
    {
        spawn_unix_gated(spec, before_release)
    }
    #[cfg(windows)]
    {
        spawn_windows_gated(spec, before_release)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (spec, before_release);
        Err(DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: "Desktop worker supervision is unsupported on this operating system.".to_owned(),
        })
    }
}

#[cfg(unix)]
fn spawn_unix_gated<F>(spec: DesktopWorkerSpawn, before_release: F) -> Result<SupervisedWorker, DesktopSpawnError>
where
    F: FnOnce(&OwnedDesktopProcessRecord) -> Result<(), PreReleaseAbort>,
{
    let (watchdog, wd_stdout) = UnixWatchdog::spawn().map_err(|e| DesktopSpawnError::PreStart {
        code: DesktopErrorCode::Unsupported,
        message: format!("failed to start desktop worker EOF watchdog: {e}"),
    })?;
    // The paused worker cannot finish exec until its release guard is running.
    // Hold the process-wide spawn lock once for the pair, never recursively.
    // Read boot identity first because it can start sysctl on macOS.
    let boot_id = cf_process::identity::boot();
    cf_process::while_starting(|| spawn_unix_locked(spec, before_release, watchdog, wd_stdout, boot_id))
}

#[cfg(unix)]
#[allow(clippy::disallowed_methods, reason = "worker and guard start under the same cf_process::while_starting lock")]
fn spawn_unix_locked<F>(
    spec: DesktopWorkerSpawn,
    before_release: F,
    mut watchdog: UnixWatchdog,
    wd_stdout: std::process::ChildStdout,
    boot_id: Option<String>,
) -> Result<SupervisedWorker, DesktopSpawnError>
where
    F: FnOnce(&OwnedDesktopProcessRecord) -> Result<(), PreReleaseAbort>,
{
    use std::os::fd::AsRawFd as _;
    use std::os::unix::process::CommandExt as _;

    let watchdog_stdin_fd = watchdog.stdin_raw_fd();

    // 2. Create parent-liveness, pid-handoff, and start-gate pipes (all `FD_CLOEXEC`).
    let (liveness_read, liveness_write) = std::io::pipe().map_err(|e| DesktopSpawnError::PreStart {
        code: DesktopErrorCode::Unsupported,
        message: format!("failed to create desktop worker liveness pipe: {e}"),
    })?;
    let (mut pid_read, pid_write) = std::io::pipe().map_err(|e| DesktopSpawnError::PreStart {
        code: DesktopErrorCode::Unsupported,
        message: format!("failed to create desktop worker pid pipe: {e}"),
    })?;
    let (gate_read, mut gate_write) = std::io::pipe().map_err(|e| DesktopSpawnError::PreStart {
        code: DesktopErrorCode::Unsupported,
        message: format!("failed to create desktop worker start-gate pipe: {e}"),
    })?;

    // Optional independent release-only held-input guard pipes (`T-1929` §3.3).
    let guard_pipes = if spec.use_release_guard {
        let (req_read, req_write) = std::io::pipe().map_err(|e| DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: format!("failed to create desktop guard req pipe: {e}"),
        })?;
        let (ack_read, ack_write) = std::io::pipe().map_err(|e| DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: format!("failed to create desktop guard ack pipe: {e}"),
        })?;
        let (status_read, status_write) = std::io::pipe().map_err(|e| DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: format!("failed to create desktop guard status pipe: {e}"),
        })?;
        let (host_read, host_write) = std::io::pipe().map_err(|e| DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: format!("failed to create desktop guard host pipe: {e}"),
        })?;
        for fd in [
            req_read.as_raw_fd(),
            req_write.as_raw_fd(),
            ack_read.as_raw_fd(),
            ack_write.as_raw_fd(),
            status_read.as_raw_fd(),
            status_write.as_raw_fd(),
            host_read.as_raw_fd(),
            host_write.as_raw_fd(),
        ] {
            unix_sys::ensure_cloexec(fd).map_err(|e| DesktopSpawnError::PreStart {
                code: DesktopErrorCode::Unsupported,
                message: format!("failed to mark desktop guard pipe FD_CLOEXEC: {e}"),
            })?;
        }
        Some((req_read, req_write, ack_read, ack_write, status_read, status_write, host_read, host_write))
    } else {
        None
    };

    let (guard_req_write_fd, guard_ack_read_fd) = match guard_pipes.as_ref() {
        Some((_, req_w, ack_r, _, _, _, _, _)) => (req_w.as_raw_fd(), ack_r.as_raw_fd()),
        None => (-1, -1),
    };
    let (guard_req_write, guard_ack_read, mut guard_parent_pipes) = match guard_pipes {
        Some((req_r, req_w, ack_r, ack_w, status_r, status_w, host_r, host_w)) => {
            (Some(req_w), Some(ack_r), Some((req_r, ack_w, status_r, status_w, host_r, host_w)))
        }
        None => (None, None, None),
    };

    for fd in [
        liveness_write.as_raw_fd(),
        pid_read.as_raw_fd(),
        pid_write.as_raw_fd(),
        gate_read.as_raw_fd(),
        gate_write.as_raw_fd(),
    ] {
        unix_sys::ensure_cloexec(fd).map_err(|e| DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: format!("failed to mark desktop worker pipe FD_CLOEXEC: {e}"),
        })?;
    }

    let liveness_read_fd = liveness_read.as_raw_fd();
    let liveness_write_fd = liveness_write.as_raw_fd();
    let pid_read_fd = pid_read.as_raw_fd();
    let pid_write_fd = pid_write.as_raw_fd();
    let gate_read_fd = gate_read.as_raw_fd();
    let gate_write_fd = gate_write.as_raw_fd();

    let resolved_exe_path = resolve_expected_exe_path(&spec.program);
    let mut cmd = std::process::Command::new(&spec.program);
    cmd.args(&spec.args);
    cmd.env_clear();
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    cmd.env(PARENT_LIVENESS_FD_ENV, liveness_read_fd.to_string());
    if guard_req_write_fd >= 0 && guard_ack_read_fd >= 0 {
        cmd.env(GUARD_REQ_FD_ENV, guard_req_write_fd.to_string());
        cmd.env(GUARD_ACK_FD_ENV, guard_ack_read_fd.to_string());
    }
    cmd.stdin(if spec.pipe_stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // Close all unexpected non-FD_CLOEXEC FDs above stdio first, then run our async-signal-safe
    // start-gate `pre_exec` hook (zero Rust heap allocations!).
    cf_process::hold_only_the_streams(&mut cmd);
    // SAFETY: `pre_exec_start_gate` invokes ONLY async-signal-safe POSIX syscalls (`setpgid`,
    // `fcntl`, `close`, `getpid`, `write`, `read`) with zero heap allocations.
    unsafe {
        cmd.pre_exec(move || {
            unix_sys::pre_exec_start_gate(
                liveness_read_fd,
                liveness_write_fd,
                pid_read_fd,
                pid_write_fd,
                gate_read_fd,
                gate_write_fd,
                watchdog_stdin_fd,
                guard_req_write_fd,
                guard_ack_read_fd,
            )
        });
    }

    // 3. Fork child on a helper thread while keeping `liveness_read`, `pid_write`, `gate_read`,
    //    and worker-owned guard pipe ends alive strictly until `cmd.spawn()` completes!
    let spawn_thread = std::thread::spawn(move || {
        let res = cmd.spawn();
        drop(liveness_read);
        drop(pid_write);
        drop(gate_read);
        drop(guard_req_write);
        drop(guard_ack_read);
        res
    });

    // 4. Read the child's PID written from `pre_exec` BEFORE `execve` runs!
    let mut pid_bytes = [0u8; 4];
    if let Err(read_err) = pid_read.read_exact(&mut pid_bytes) {
        drop(pid_read);
        drop(gate_write);
        watchdog.stop_cleanly();
        let spawn_err =
            spawn_thread.join().ok().and_then(Result::err).map_or_else(|| read_err.to_string(), |e| e.to_string());
        let _ = remove_owned_dir_under(&spec.state_dir, &spec.ad_home);
        return Err(DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: format!("failed to launch desktop worker: {spawn_err}"),
        });
    }
    drop(pid_read);

    let pid = u32::from_ne_bytes(pid_bytes);
    let pgid = pid;
    let abort_pre_gate = |mut watchdog: UnixWatchdog,
                          gate_write: std::io::PipeWriter,
                          spawn_thread: std::thread::JoinHandle<std::io::Result<Child>>,
                          state_root: &Path,
                          state_dir: &Path,
                          ad_home: &Path,
                          session_lock_path: Option<&Path>,
                          record_id: Option<&str>| {
        // Closing `gate_write` without writing `b"G"` causes `pre_exec` to receive EOF and abort
        // BEFORE `execve` runs (guaranteed zero worker execution!).
        drop(gate_write);
        kill_unix_group_now(pgid);
        if let Ok(Ok(mut child)) = spawn_thread.join() {
            let _ = child.kill();
            let _ = child.wait();
        }
        watchdog.stop_cleanly();
        if let Some(id) = record_id {
            let _ = unrecord_owned_process_everywhere(state_root, session_lock_path, id);
        }
        let _ = remove_owned_dir_under(state_dir, ad_home);
    };

    if pid <= 1 {
        abort_pre_gate(
            watchdog,
            gate_write,
            spawn_thread,
            &spec.state_root,
            &spec.state_dir,
            &spec.ad_home,
            spec.session_lock_path.as_deref(),
            None,
        );
        return Err(DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: "desktop worker reported invalid process ID before start".to_owned(),
        });
    }

    // 5. Capture OS identity while worker is still paused in `pre_exec` (zero instructions run!).
    let Some(identity) = cf_process::identity::of(pid) else {
        abort_pre_gate(
            watchdog,
            gate_write,
            spawn_thread,
            &spec.state_root,
            &spec.state_dir,
            &spec.ad_home,
            spec.session_lock_path.as_deref(),
            None,
        );
        return Err(DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: "failed to capture OS identity for gated desktop worker".to_owned(),
        });
    };

    // 6. Arm the independent EOF watchdog with `pgid` and confirm ready handshake BEFORE release!
    if let Err(err) = watchdog.arm(pgid, wd_stdout) {
        abort_pre_gate(
            watchdog,
            gate_write,
            spawn_thread,
            &spec.state_root,
            &spec.state_dir,
            &spec.ad_home,
            spec.session_lock_path.as_deref(),
            None,
        );
        return Err(DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: format!("failed to arm desktop worker EOF watchdog: {err}"),
        });
    }

    // 6b. If guarded input is requested, start the independent release-only guard in its OWN
    //     process group BEFORE releasing the worker's start-gate (`T-1929` §3.3).
    let mut release_guard = if let Some((req_r, ack_w, status_r, status_w, host_r, host_w)) = guard_parent_pipes.take()
    {
        match ReleaseGuard::spawn(&spec.program, &spec.env, pid, req_r, ack_w, status_w, host_r, status_r, host_w) {
            Ok(guard) => Some(guard),
            Err(err) => {
                abort_pre_gate(
                    watchdog,
                    gate_write,
                    spawn_thread,
                    &spec.state_root,
                    &spec.state_dir,
                    &spec.ad_home,
                    spec.session_lock_path.as_deref(),
                    None,
                );
                return Err(DesktopSpawnError::PreStart {
                    code: DesktopErrorCode::Unsupported,
                    message: format!("failed to start desktop held-input release guard: {err}"),
                });
            }
        }
    } else {
        None
    };

    let record_id = format!("dw-{}", uuid::Uuid::new_v4().simple());
    let record = OwnedDesktopProcessRecord {
        release_pending: spec.use_release_guard,
        record_id: record_id.clone(),
        pid,
        pgid,
        start_unique: Some(identity.unique),
        start_version: Some(identity.version),
        boot_id,
        executable_path: spec.program.clone(),
        resolved_exe_path,
        started_at: None,
        host_id: spec.host_id,
        owner_host: OwnerHostIdentity::current(),
        state_dir: spec.state_dir.clone(),
        ad_home: Some(spec.ad_home.clone()),
        created_at_ms: SystemClock.now_ms(),
    };

    // 7. Write & fsync `desktop-owned-processes.json` (and shared session manifest) atomically
    //    BEFORE releasing the start-gate!
    if let Err(err) = record_owned_process_everywhere(&spec.state_root, spec.session_lock_path.as_deref(), &record) {
        if let Some(guard) = release_guard.as_mut() {
            guard.abort_before_worker_start();
        }
        abort_pre_gate(
            watchdog,
            gate_write,
            spawn_thread,
            &spec.state_root,
            &spec.state_dir,
            &spec.ad_home,
            spec.session_lock_path.as_deref(),
            Some(&record.record_id),
        );
        let code = if err.kind() == std::io::ErrorKind::InvalidData {
            DesktopErrorCode::CleanupPending
        } else {
            DesktopErrorCode::Unsupported
        };
        return Err(DesktopSpawnError::PreStart {
            code,
            message: format!("failed to persist desktop worker ownership record: {err}"),
        });
    }

    // 8. Run pre-release hook OUTSIDE `SpawnGate` mutex (so test hooks can synchronize with Stop).
    if let Err(abort) = before_release(&record) {
        if let Some(guard) = release_guard.as_mut() {
            guard.abort_before_worker_start();
        }
        abort_pre_gate(
            watchdog,
            gate_write,
            spawn_thread,
            &spec.state_root,
            &spec.state_dir,
            &spec.ad_home,
            spec.session_lock_path.as_deref(),
            Some(&record.record_id),
        );
        let (code, message) = match abort {
            PreReleaseAbort::Cancelled => {
                (DesktopErrorCode::Revoked, "Desktop operation was cancelled before worker execution.".to_owned())
            }
            PreReleaseAbort::TimedOut => {
                (DesktopErrorCode::Timeout, "Desktop operation deadline expired before worker execution.".to_owned())
            }
            PreReleaseAbort::Unauthorized(why) => (DesktopErrorCode::Revoked, why),
        };
        return Err(DesktopSpawnError::PreStart { code, message });
    }

    // 9. ATOMIC GATE COMMIT + RELEASE (`[BCU-09]`, Blocker #2/#16): lock `SpawnGate`, verify
    //    `!cancelled && now < deadline`, and write `b"G"` STRICTLY WHILE HOLDING THE GATE MUTEX!
    //    If Stop/revocation won the gate mutex first, `b"G"` is NEVER written -> guaranteed
    //    zero `execve` -> `NotDelivered`!
    let gate_commit_res = if let Some((gate, deadline)) = spec.spawn_gate.as_ref() {
        gate.try_commit_spawn(*deadline, || gate_write.write_all(b"G").and_then(|()| gate_write.flush()))
    } else {
        Ok(gate_write.write_all(b"G").and_then(|()| gate_write.flush()))
    };
    let gate_write_res = match gate_commit_res {
        Ok(res) => res,
        Err(fence) => {
            if let Some(guard) = release_guard.as_mut() {
                guard.abort_before_worker_start();
            }
            abort_pre_gate(
                watchdog,
                gate_write,
                spawn_thread,
                &spec.state_root,
                &spec.state_dir,
                &spec.ad_home,
                spec.session_lock_path.as_deref(),
                Some(&record.record_id),
            );
            let (code, message) = match fence {
                PreStartFence::Cancelled => {
                    (DesktopErrorCode::Revoked, "Desktop operation was cancelled before worker execution.".to_owned())
                }
                PreStartFence::TimedOut => (
                    DesktopErrorCode::Timeout,
                    "Desktop operation deadline expired before worker execution.".to_owned(),
                ),
            };
            return Err(DesktopSpawnError::PreStart { code, message });
        }
    };
    drop(gate_write);
    if let Err(write_err) = &gate_write_res {
        if let Some(guard) = release_guard.as_mut() {
            guard.abort_before_worker_start();
        }
        kill_unix_group_now(pgid);
        let _ = spawn_thread.join();
        watchdog.stop_cleanly();
        let _ =
            unrecord_owned_process_everywhere(&spec.state_root, spec.session_lock_path.as_deref(), &record.record_id);
        let _ = remove_owned_dir_under(&spec.state_dir, &spec.ad_home);
        return Err(DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: format!("failed to release desktop worker start-gate: {write_err}"),
        });
    }

    let child = match spawn_thread.join() {
        Ok(Ok(child)) => child,
        Ok(Err(exec_err)) => {
            if let Some(guard) = release_guard.as_mut() {
                guard.abort_before_worker_start();
            }
            // `execve()` itself failed -> the target worker binary never ran (`NotDelivered`).
            kill_unix_group_now(pgid);
            watchdog.stop_cleanly();
            let _ = unrecord_owned_process_everywhere(
                &spec.state_root,
                spec.session_lock_path.as_deref(),
                &record.record_id,
            );
            let _ = remove_owned_dir_under(&spec.state_dir, &spec.ad_home);
            return Err(DesktopSpawnError::PreStart {
                code: DesktopErrorCode::Unsupported,
                message: format!("failed to execute desktop worker: {exec_err}"),
            });
        }
        Err(_) => {
            if let Some(guard) = release_guard.as_mut() {
                guard.abort_before_worker_start();
            }
            kill_unix_group_now(pgid);
            watchdog.stop_cleanly();
            let err = if gate_write_res.is_ok() {
                DesktopSpawnError::PostStart {
                    code: DesktopErrorCode::CleanupPending,
                    message: "desktop worker spawn thread panicked after gate release".to_owned(),
                }
            } else {
                let _ = unrecord_owned_process_everywhere(
                    &spec.state_root,
                    spec.session_lock_path.as_deref(),
                    &record.record_id,
                );
                let _ = remove_owned_dir_under(&spec.state_dir, &spec.ad_home);
                DesktopSpawnError::PreStart {
                    code: DesktopErrorCode::Unsupported,
                    message: "desktop worker spawn thread panicked before start".to_owned(),
                }
            };
            return Err(err);
        }
    };

    let kill = Arc::new(WorkerKillControl {
        pid,
        pgid,
        record_id,
        identity: Some(identity),
        tree_root: None,
        state_root: spec.state_root,
        state_dir: spec.state_dir,
        ad_home: spec.ad_home,
        session_lock_path: spec.session_lock_path,
        parent_liveness_write: Mutex::new(Some(liveness_write)),
        watchdog: Mutex::new(Some(watchdog)),
        release_guard: Mutex::new(release_guard),
    });

    Ok(SupervisedWorker { child, kill, record })
}

#[cfg(windows)]
#[allow(
    clippy::disallowed_methods,
    reason = "Windows CREATE_SUSPENDED spawn sequence running inside cf_process::while_starting"
)]
fn spawn_windows_gated<F>(spec: DesktopWorkerSpawn, before_release: F) -> Result<SupervisedWorker, DesktopSpawnError>
where
    F: FnOnce(&OwnedDesktopProcessRecord) -> Result<(), PreReleaseAbort>,
{
    use std::os::windows::process::CommandExt as _;
    const CREATE_SUSPENDED: u32 = 0x0000_0004;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let mut cmd = std::process::Command::new(&spec.program);
    cmd.args(&spec.args);
    cmd.env_clear();
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    cmd.stdin(if spec.pipe_stdin { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .creation_flags(CREATE_SUSPENDED | CREATE_NO_WINDOW);

    let (mut child, tree_root, release_guard) = cf_process::while_starting(|| -> std::io::Result<_> {
        let (mut child, pipes) = if spec.use_release_guard {
            let (worker, pipes) = WindowsReleaseGuard::spawn_worker(&mut cmd)?;
            (worker, Some(pipes))
        } else {
            (cmd.spawn()?, None)
        };
        let pid = child.id();
        let tree_root = cf_process::tree::known_contained(pid);
        let guard = match (pipes, &tree_root) {
            (Some(pipes), Some(root)) => match pipes.spawn(&spec, pid) {
                Ok(guard) => Some(guard),
                Err(err) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    cf_process::tree::forget_terminal(root);
                    return Err(err);
                }
            },
            _ => None,
        };
        Ok((child, tree_root, guard))
    })
    .map_err(|e| DesktopSpawnError::PreStart {
        code: DesktopErrorCode::Unsupported,
        message: format!("failed to launch desktop worker or release guard: {e}"),
    })?;

    let pid = child.id();
    let identity = cf_process::identity::of(pid);
    let boot_id = cf_process::identity::boot();
    let resolved_exe_path = live_executable_path(pid).or_else(|| resolve_expected_exe_path(&spec.program));
    let pgid = tree_root.as_ref().map_or(pid, |r| r.group);

    let abort_suspended = |child: &mut Child,
                           tree_root: &Option<cf_process::tree::Root>,
                           state_root: &Path,
                           state_dir: &Path,
                           ad_home: &Path,
                           session_lock_path: Option<&Path>,
                           record_id: Option<&str>| {
        if let Some(root) = tree_root {
            let _ = cf_process::tree::end(root);
        }
        let _ = child.kill();
        let _ = child.wait();
        if let Some(id) = record_id {
            let _ = unrecord_owned_process_everywhere(state_root, session_lock_path, id);
        }
        let _ = remove_owned_dir_under(state_dir, ad_home);
    };

    // Fail closed on Windows whenever owned Job Object containment or process identity fails.
    if tree_root.is_none() || identity.is_none() {
        abort_suspended(
            &mut child,
            &tree_root,
            &spec.state_root,
            &spec.state_dir,
            &spec.ad_home,
            spec.session_lock_path.as_deref(),
            None,
        );
        return Err(DesktopSpawnError::PreStart {
            code: DesktopErrorCode::Unsupported,
            message: "failed to attach Windows Job Object / process identity tracking for desktop worker".to_owned(),
        });
    }

    let record_id = format!("dw-{}", uuid::Uuid::new_v4().simple());
    let record = OwnedDesktopProcessRecord {
        release_pending: spec.use_release_guard,
        record_id: record_id.clone(),
        pid,
        pgid,
        start_unique: identity.map(|id| id.unique),
        start_version: identity.map(|id| id.version),
        boot_id,
        executable_path: spec.program.clone(),
        resolved_exe_path,
        started_at: tree_root.as_ref().map(|r| r.started.clone()),
        host_id: spec.host_id,
        owner_host: OwnerHostIdentity::current(),
        state_dir: spec.state_dir.clone(),
        ad_home: Some(spec.ad_home.clone()),
        created_at_ms: SystemClock.now_ms(),
    };

    // Persist & fsync manifest BEFORE resuming the suspended Windows process!
    if let Err(err) = record_owned_process_everywhere(&spec.state_root, spec.session_lock_path.as_deref(), &record) {
        abort_suspended(
            &mut child,
            &tree_root,
            &spec.state_root,
            &spec.state_dir,
            &spec.ad_home,
            spec.session_lock_path.as_deref(),
            Some(&record.record_id),
        );
        let code = if err.kind() == std::io::ErrorKind::InvalidData {
            DesktopErrorCode::CleanupPending
        } else {
            DesktopErrorCode::Unsupported
        };
        return Err(DesktopSpawnError::PreStart {
            code,
            message: format!("failed to persist desktop worker ownership record: {err}"),
        });
    }

    // Run pre-release hook OUTSIDE `SpawnGate` mutex (so test hooks can synchronize with Stop).
    if let Err(abort) = before_release(&record) {
        abort_suspended(
            &mut child,
            &tree_root,
            &spec.state_root,
            &spec.state_dir,
            &spec.ad_home,
            spec.session_lock_path.as_deref(),
            Some(&record.record_id),
        );
        let (code, message) = match abort {
            PreReleaseAbort::Cancelled => {
                (DesktopErrorCode::Revoked, "Desktop operation was cancelled before worker execution.".to_owned())
            }
            PreReleaseAbort::TimedOut => {
                (DesktopErrorCode::Timeout, "Desktop operation deadline expired before worker execution.".to_owned())
            }
            PreReleaseAbort::Unauthorized(why) => (DesktopErrorCode::Revoked, why),
        };
        return Err(DesktopSpawnError::PreStart { code, message });
    }

    // ATOMIC GATE COMMIT + RESUME (`[BCU-09]`, Blocker #2/#16): lock `SpawnGate`, verify
    // `!cancelled && now < deadline`, and call `resume_suspended(pid)` STRICTLY WHILE HOLDING
    // THE GATE MUTEX! If Stop won the gate mutex first, `resume_suspended` is NEVER called!
    let resume_res = if let Some((gate, deadline)) = spec.spawn_gate.as_ref() {
        gate.try_commit_spawn(*deadline, || {
            if cf_process::tree::resume_suspended(pid) {
                Ok(())
            } else {
                Err("failed to resume suspended Windows desktop worker")
            }
        })
    } else if cf_process::tree::resume_suspended(pid) {
        Ok(Ok(()))
    } else {
        Ok(Err("failed to resume suspended Windows desktop worker"))
    };

    match resume_res {
        Ok(Ok(())) => {}
        Ok(Err(msg)) => {
            abort_suspended(
                &mut child,
                &tree_root,
                &spec.state_root,
                &spec.state_dir,
                &spec.ad_home,
                spec.session_lock_path.as_deref(),
                Some(&record.record_id),
            );
            return Err(DesktopSpawnError::PreStart { code: DesktopErrorCode::Unsupported, message: msg.to_owned() });
        }
        Err(fence) => {
            abort_suspended(
                &mut child,
                &tree_root,
                &spec.state_root,
                &spec.state_dir,
                &spec.ad_home,
                spec.session_lock_path.as_deref(),
                Some(&record.record_id),
            );
            let (code, message) = match fence {
                PreStartFence::Cancelled => {
                    (DesktopErrorCode::Revoked, "Desktop operation was cancelled before worker execution.".to_owned())
                }
                PreStartFence::TimedOut => (
                    DesktopErrorCode::Timeout,
                    "Desktop operation deadline expired before worker execution.".to_owned(),
                ),
            };
            return Err(DesktopSpawnError::PreStart { code, message });
        }
    }

    let kill = Arc::new(WorkerKillControl {
        pid,
        pgid,
        record_id,
        identity,
        tree_root,
        state_root: spec.state_root,
        state_dir: spec.state_dir,
        ad_home: spec.ad_home,
        session_lock_path: spec.session_lock_path,
        release_guard: Mutex::new(release_guard),
        windows_ending: Mutex::new(None),
        windows_end_confirmed: std::sync::atomic::AtomicBool::new(false),
    });

    Ok(SupervisedWorker { child, kill, record })
}

/// Statically resolves the expected post-`exec` executable image path of `program` BEFORE `execve`
/// (resolving shebang `#!<interpreter>` scripts on Unix to their interpreter binary path so
/// post-crash `executable_matches_live` succeeds without any post-`exec` manifest rewrite).
fn resolve_expected_exe_path(program: &Path) -> Option<PathBuf> {
    #[cfg(unix)]
    {
        if let Ok(mut file) = std::fs::File::open(program) {
            let mut head = [0u8; 256];
            if let Ok(n) = file.read(&mut head) {
                let slice = &head[..n];
                if slice.starts_with(b"#!") {
                    let line_end = slice.iter().position(|&b| b == b'\n' || b == b'\r').unwrap_or(n);
                    if let Ok(line) = std::str::from_utf8(&slice[2..line_end]) {
                        if let Some(interp) = line.split_whitespace().next() {
                            let p = PathBuf::from(interp);
                            return Some(std::fs::canonicalize(&p).unwrap_or(p));
                        }
                    }
                }
            }
        }
    }
    std::fs::canonicalize(program).ok()
}

/// Persists `record` atomically (`0o600` on Unix + `sync_all`) into
/// `<state_root>/desktop-owned-processes.json`. Fails closed (`Err(InvalidData)`) if an existing
/// manifest on disk is corrupt rather than silently overwriting it (`[BCU-09]`, Blocker #9).
pub fn record_owned_process(state_root: &Path, record: &OwnedDesktopProcessRecord) -> std::io::Result<()> {
    let _guard = manifest_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    record_into_manifest_path(&state_root.join(OWNED_DESKTOP_PROCESSES_FILE), record)
}

fn record_owned_process_everywhere(
    state_root: &Path,
    session_lock_path: Option<&Path>,
    record: &OwnedDesktopProcessRecord,
) -> std::io::Result<()> {
    let _guard = manifest_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let local_path = state_root.join(OWNED_DESKTOP_PROCESSES_FILE);
    record_into_manifest_path(&local_path, record)?;
    if let Some(lock_path) = session_lock_path {
        let sess_path = session_manifest_path(lock_path);
        if sess_path != local_path {
            record_into_manifest_path(&sess_path, record)?;
        }
    }
    Ok(())
}

fn record_into_manifest_path(path: &Path, record: &OwnedDesktopProcessRecord) -> std::io::Result<()> {
    let mut manifest = match read_manifest_strict(path) {
        Ok(Some(m)) => m,
        Ok(None) => OwnedDesktopManifest { version: 1, records: Vec::new() },
        Err(why) => return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, why)),
    };
    manifest.version = 1;
    manifest.records.retain(|r| r.record_id != record.record_id);
    manifest.records.push(record.clone());
    write_manifest(path, &manifest)
}

/// Removes `record_id` atomically from `<state_root>/desktop-owned-processes.json`.
pub fn unrecord_owned_process(state_root: &Path, record_id: &str) {
    let _ = unrecord_owned_process_everywhere(state_root, None, record_id);
}

fn unrecord_owned_process_everywhere(
    state_root: &Path,
    session_lock_path: Option<&Path>,
    record_id: &str,
) -> Result<(), String> {
    let _guard = manifest_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let local_path = state_root.join(OWNED_DESKTOP_PROCESSES_FILE);
    let mut errors = Vec::new();
    if let Err(err) = unrecord_from_manifest_path(&local_path, record_id) {
        errors.push(err);
    }
    if let Some(lock_path) = session_lock_path {
        let sess_path = session_manifest_path(lock_path);
        if sess_path != local_path {
            if let Err(err) = unrecord_from_manifest_path(&sess_path, record_id) {
                errors.push(err);
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

fn unrecord_from_manifest_path(path: &Path, record_id: &str) -> Result<(), String> {
    let Some(mut manifest) = read_manifest_strict(path)? else {
        return Ok(());
    };
    let before = manifest.records.len();
    manifest.records.retain(|r| r.record_id != record_id);
    if manifest.records.len() != before {
        write_manifest(path, &manifest)
            .map_err(|err| format!("failed to update desktop recovery manifest after unrecord: {err}"))?;
    }
    Ok(())
}

/// Startup crash reconciliation (`eval-bcu-05` §Host ownership #5, Blockers #8 & #9):
///
/// Coordinates across separate ConsensFlow homes via [`DesktopSessionLock`], inspects BOTH
/// `<state_root>/desktop-owned-processes.json` AND the shared session-lock manifest
/// `<lock_path>.processes.json`, verifies `boot_id`, `(start_unique, start_version)`, AND live
/// executable identity before terminating any stale crash-leftover desktop worker.
///
/// Fails CLOSED (`Err(...)`) on:
/// - Corrupt/malformed/symlinked/unreadable manifest JSON (retaining the corrupt file in place!)
/// - Unknown/missing `boot_id` (refusing to signal!)
/// - Missing/unreadable process identity (refusing to signal!)
/// - Unverified/mismatched live executable path (refusing to signal!)
/// - Confirmed leftover that did not exit or unconfirmed leaderless Linux process group
/// - Unresolved local crash leftovers while another host holds the physical session lock
pub fn reconcile_owned_leftovers(env: &Env, state_root: &Path) -> Result<usize, String> {
    let local_manifest = state_root.join(OWNED_DESKTOP_PROCESSES_FILE);
    let lock = DesktopSessionLock::from_env(env);
    let session_manifest = lock.file_path().map(session_manifest_path).filter(|p| p != &local_manifest);

    let local_exists = std::fs::symlink_metadata(&local_manifest).is_ok();
    let session_exists = session_manifest.as_deref().is_some_and(|p| std::fs::symlink_metadata(p).is_ok());
    let has_stale_dirs = has_sweepable_ad_homes(state_root);

    if !local_exists && !session_exists && !has_stale_dirs {
        return Ok(0);
    }

    let reconcile_meta = SessionLockMetadata {
        host_id: "reconcile".to_owned(),
        boot_id: cf_process::identity::boot().unwrap_or_default(),
        host_label: "Local".to_owned(),
        pid: std::process::id(),
        session_label: None,
        project_slug: "reconcile".to_owned(),
        member: "reconcile".to_owned(),
        acquired_at_ms: SystemClock.now_ms(),
    };

    // Coordinate across CF homes using the shared physical OS session lock BEFORE reconciling or
    // admitting any new owner (`[BCU-09]`, Blocker #8).
    let lock_guard = match lock.try_acquire(&reconcile_meta) {
        Ok(guard) => guard,
        Err(SessionLockAcquireError::ExternalBusy(_)) => {
            // Another live CF home holds the physical desktop right now. If THIS home has no
            // pending or corrupt local crash manifest, treat startup as clean (`ExternalBusy` will
            // be surfaced by `DesktopLeaseManager` without disrupting the active peer home).
            match read_manifest_strict_locked(&local_manifest) {
                Ok(None) => return Ok(0),
                Ok(Some(m)) if m.records.is_empty() => return Ok(0),
                Ok(Some(_)) => {
                    return Err(
                        "cannot reconcile local desktop crash leftovers while another host holds the physical session lock"
                            .to_owned(),
                    );
                }
                Err(why) => return Err(why),
            }
        }
        Err(SessionLockAcquireError::Io(why)) => {
            return Err(format!("cannot acquire physical session lock for desktop crash reconciliation: {why}"));
        }
    };

    let mut total_reaped = 0usize;
    let mut errors = Vec::new();

    match reconcile_manifest_file(
        &local_manifest,
        state_root,
        false,
        cf_process::identity::inspect_linux_recorded_leader,
    ) {
        Ok(n) => total_reaped += n,
        Err(err) => errors.push(err),
    }

    if let Some(sess_path) = session_manifest.as_deref() {
        if std::fs::symlink_metadata(sess_path).is_ok() {
            // Pass THIS host's independently trusted `state_root` (NEVER trusting `rec.state_dir`
            // from the manifest as the deletion boundary — Blocker #9/#11!). Foreign home
            // directories are left untouched for their owning home.
            match reconcile_manifest_file(
                sess_path,
                state_root,
                true,
                cf_process::identity::inspect_linux_recorded_leader,
            ) {
                Ok(n) => total_reaped += n,
                Err(err) => errors.push(err),
            }
        }
    }

    lock_guard.release();

    if errors.is_empty() {
        Ok(total_reaped)
    } else {
        Err(errors.join("; "))
    }
}

/// Reconciles the shared cross-home session manifest (`<lock_path>.processes.json`) while the
/// caller ALREADY holds `DesktopSessionLock` (for example right before admitting a new owner after
/// a peer ConsensFlow home crashed unexpectedly — `[BCU-09]`, Blockers #8, #9, #11).
///
/// Deletion is strictly restricted to paths verified inside THIS host's independently trusted
/// `local_state_root` (foreign homes' directories are never deleted).
pub(crate) fn reconcile_session_manifest_while_locked(
    lock_path: &Path,
    local_state_root: &Path,
) -> Result<usize, String> {
    let session_manifest = session_manifest_path(lock_path);
    if std::fs::symlink_metadata(&session_manifest).is_err() {
        return Ok(0);
    }
    reconcile_manifest_file(
        &session_manifest,
        local_state_root,
        true,
        cf_process::identity::inspect_linux_recorded_leader,
    )
}

#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn reconcile_owned_leftovers_with_linux_inspector<F>(
    state_root: &Path,
    inspect_linux_leader: F,
) -> Result<usize, String>
where
    F: FnMut(u32, u32, u64, u32, bool) -> cf_process::identity::LinuxRecordedLeaderState,
{
    let manifest_path = state_root.join(OWNED_DESKTOP_PROCESSES_FILE);
    reconcile_manifest_file(&manifest_path, state_root, false, inspect_linux_leader)
}

fn read_manifest_strict_locked(path: &Path) -> Result<Option<OwnedDesktopManifest>, String> {
    let _guard = manifest_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    read_manifest_strict(path)
}

fn commit_reconciled_manifest_locked(path: &Path, resolved_ids: &[String]) -> Result<(), String> {
    let _guard = manifest_lock().lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let Some(mut current) = read_manifest_strict(path)? else {
        return Ok(());
    };
    current.records.retain(|r| !resolved_ids.iter().any(|id| id == &r.record_id));
    write_manifest(path, &current).map_err(|err| format!("failed to update desktop recovery manifest: {err}"))
}

fn reconcile_manifest_file<F>(
    manifest_path: &Path,
    local_state_root: &Path,
    is_shared_manifest: bool,
    mut inspect_linux_leader: F,
) -> Result<usize, String>
where
    F: FnMut(u32, u32, u64, u32, bool) -> cf_process::identity::LinuxRecordedLeaderState,
{
    let mut reaped = 0usize;
    let mut remaining = Vec::new();
    let mut resolved_ids = Vec::new();
    let mut errors = Vec::new();

    // Fail CLOSED on corrupt/unreadable/symlinked manifests without overwriting or deleting them!
    // `manifest_lock()` is held strictly as a leaf lock around file read/write (NEVER across
    // subprocess inspection calls like `cf_process::tree::command_of` or `identity::boot`).
    let manifest_opt = read_manifest_strict_locked(manifest_path)?;

    if let Some(manifest) = manifest_opt {
        let current_boot = cf_process::identity::boot().filter(|b| !b.trim().is_empty());
        #[cfg(unix)]
        let me = std::process::id();

        for rec in manifest.records {
            if rec.pid <= 1 {
                errors.push(format!(
                    "invalid recorded desktop worker pid {} (record {}); refusing to signal and failing closed",
                    rec.pid, rec.record_id
                ));
                remaining.push(rec);
                continue;
            }

            // 1. Require confirmed `boot_id` BEFORE signalling OR clearing!
            //    - Confirmed different boot -> never signal; clean ad_home ONLY if strictly under
            //      THIS host's independently trusted `local_state_root` (leaving foreign home
            //      directories untouched!), then clear record.
            //    - Unknown/missing boot_id -> NEVER kill AND NEVER treat as clean (fail closed!).
            let recorded_boot = rec.boot_id.as_deref().map(str::trim).filter(|s| !s.is_empty());
            match (recorded_boot, current_boot.as_deref()) {
                (Some(recorded), Some(now)) if recorded != now => {
                    if let Some(ad_home) = rec.ad_home.as_deref() {
                        if let Err(err) = maybe_remove_reconciled_ad_home(local_state_root, is_shared_manifest, ad_home)
                        {
                            errors.push(err);
                            remaining.push(rec);
                            continue;
                        }
                    }
                    resolved_ids.push(rec.record_id);
                    continue;
                }
                (Some(_), Some(_)) => {
                    // Confirmed same boot: proceed to positive identity + executable verification.
                }
                _ => {
                    errors.push(format!(
                        "cannot verify boot_id for desktop worker pid {} (record {}); refusing to signal and failing closed",
                        rec.pid, rec.record_id
                    ));
                    remaining.push(rec);
                    continue;
                }
            }

            // 2. Require complete recorded `(start_unique, start_version)` identity!
            let (Some(unique), Some(version)) = (rec.start_unique, rec.start_version) else {
                errors.push(format!(
                    "missing process identity (start_unique/start_version) for desktop worker pid {} (record {}); refusing to signal and failing closed",
                    rec.pid, rec.record_id
                ));
                remaining.push(rec);
                continue;
            };

            let mut keep_record = false;
            match inspect_live_recorded_process(rec.pid, unique, version) {
                LiveProcessProbe::SameLive(live) => {
                    // 3. Require positive live executable identity verification BEFORE sending any signal!
                    if !executable_matches_live(rec.pid, &rec.executable_path, rec.resolved_exe_path.as_deref()) {
                        tracing::warn!(
                            pid = rec.pid,
                            record_id = %rec.record_id,
                            "refusing desktop crash-reconciliation kill: live process executable could not be verified; failing closed"
                        );
                        keep_record = true;
                        errors.push(format!(
                            "live process pid {} (record {}) failed executable verification; refusing to signal and failing closed",
                            rec.pid, rec.record_id
                        ));
                    } else {
                        // 4. Positive ownership proof (`boot_id` + `(start_unique, start_version)` +
                        //    live executable match) -> terminate immediately and verify exit!
                        #[cfg(unix)]
                        {
                            if can_signal_recorded_unix_group(rec.pid, rec.pgid, me) {
                                kill_unix_group_now(rec.pgid);
                            }
                            let _ = send_kill_to_same_process(&live);
                        }
                        #[cfg(windows)]
                        let win_root =
                            rec.started_at.as_ref().filter(|s| !s.is_empty()).map(|started| cf_process::tree::Root {
                                pid: rec.pid,
                                started: started.clone(),
                                tty: None,
                                group: rec.pgid,
                                session: 0,
                            });
                        #[cfg(windows)]
                        let (mut win_ending, mut win_end_proof) = match &win_root {
                            Some(root) => {
                                let ending = cf_process::tree::end(root);
                                let _ = cf_process::identity::end_now(&live);
                                (Some(ending), WindowsStartupEndProof::NotStarted)
                            }
                            None => (None, WindowsStartupEndProof::NotStarted),
                        };

                        let verify_deadline = Instant::now() + Duration::from_millis(1_500);
                        let mut exited = false;
                        #[cfg_attr(not(windows), allow(unused_mut))]
                        let mut fail_reason: Option<&'static str> = None;
                        while Instant::now() < verify_deadline {
                            let proc_gone = matches!(
                                inspect_live_recorded_process(rec.pid, unique, version),
                                LiveProcessProbe::Reaped | LiveProcessProbe::Reused
                            );
                            #[cfg(unix)]
                            {
                                let group_gone = !can_signal_recorded_unix_group(rec.pid, rec.pgid, me)
                                    || is_unix_group_empty(rec.pgid);
                                if proc_gone && group_gone {
                                    exited = true;
                                    break;
                                }
                                if can_signal_recorded_unix_group(rec.pid, rec.pgid, me) {
                                    kill_unix_group_now(rec.pgid);
                                }
                                let _ = send_kill_to_same_process(&live);
                            }
                            #[cfg(windows)]
                            {
                                poll_windows_startup_ending(&mut win_ending, &mut win_end_proof);
                                let job_active = win_root.as_ref().and_then(cf_process::tree::active_job_processes);
                                match classify_windows_startup_live_outcome(
                                    win_root.is_some(),
                                    proc_gone,
                                    job_active,
                                    win_end_proof,
                                ) {
                                    WindowsJobVerify::ConfirmedEmpty => {
                                        if let Some(root) = &win_root {
                                            cf_process::tree::forget_terminal(root);
                                        }
                                        exited = true;
                                        break;
                                    }
                                    WindowsJobVerify::FailedClosed(why) => {
                                        fail_reason = Some(why);
                                        break;
                                    }
                                    WindowsJobVerify::StillActive => {
                                        if win_ending.is_none()
                                            && matches!(
                                                win_end_proof,
                                                WindowsStartupEndProof::NotStarted
                                                    | WindowsStartupEndProof::NothingFound
                                            )
                                        {
                                            if let Some(root) = &win_root {
                                                win_ending = Some(cf_process::tree::end(root));
                                            }
                                        }
                                        let _ = cf_process::identity::end_now(&live);
                                    }
                                }
                            }
                            #[cfg(not(any(unix, windows)))]
                            {
                                if proc_gone {
                                    exited = true;
                                    break;
                                }
                            }
                            std::thread::sleep(Duration::from_millis(15));
                        }

                        if exited {
                            reaped += 1;
                        } else {
                            keep_record = true;
                            let detail = fail_reason.unwrap_or("did not confirm exit during startup reconciliation");
                            errors.push(format!("stale desktop worker pid {} {detail}", rec.pid));
                        }
                    }
                }
                LiveProcessProbe::Reused => {
                    // On POSIX/macOS/Linux, the kernel only recycles a PGID leader PID once the
                    // prior process group is empty. On Windows, a PID can be recycled even while
                    // descendants in the old Job Object are still running, so route Windows
                    // `Reused` through the exact same proof as `Reaped` without signalling the
                    // replacement process (`[BCU-09]`, Blocker #9).
                    #[cfg(windows)]
                    if let Err(msg) = verify_windows_exited_record(&rec) {
                        keep_record = true;
                        errors.push(msg);
                    }
                }
                LiveProcessProbe::Reaped => {
                    use cf_process::identity::LinuxRecordedLeaderState;
                    match inspect_linux_leader(rec.pid, rec.pgid, unique, version, true) {
                        LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: true } => {
                            #[cfg(unix)]
                            {
                                if can_signal_recorded_unix_group(rec.pid, rec.pgid, me) {
                                    kill_unix_group_now(rec.pgid);
                                }
                            }
                            let verify_deadline = Instant::now() + Duration::from_millis(1_500);
                            let mut cleared = false;
                            while Instant::now() < verify_deadline {
                                let state = inspect_linux_leader(rec.pid, rec.pgid, unique, version, true);
                                if !matches!(
                                    state,
                                    LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: true }
                                        | LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers
                                ) {
                                    cleared = true;
                                    break;
                                }
                                #[cfg(unix)]
                                if can_signal_recorded_unix_group(rec.pid, rec.pgid, me) {
                                    kill_unix_group_now(rec.pgid);
                                }
                                std::thread::sleep(Duration::from_millis(15));
                            }
                            if cleared {
                                reaped += 1;
                            } else {
                                keep_record = true;
                                errors.push(format!(
                                    "confirmed Linux zombie desktop worker group {} did not clear",
                                    rec.pgid
                                ));
                            }
                        }
                        LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers => {
                            // NEVER signal an unconfirmed leaderless Linux PGID (`eval-bcu-05`).
                            tracing::warn!(
                                pid = rec.pid,
                                pgid = rec.pgid,
                                record_id = %rec.record_id,
                                "skipping desktop crash kill for reaped Linux leader with unconfirmed live process-group members; retaining record"
                            );
                            keep_record = true;
                            errors.push(format!(
                                "unconfirmed leaderless Linux process group {} remains live from prior crash",
                                rec.pgid
                            ));
                        }
                        LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: false } => {}
                        LinuxRecordedLeaderState::GoneOrReused => {
                            // High #9: On ALL Unix platforms (both macOS and Linux!), if the
                            // recorded leader PID is already reaped (`identity::of(pid)` is None)
                            // yet ANY live process remains in `rec.pgid`, NEVER signal the
                            // unconfirmed leaderless PGID — retain the record and fail closed!
                            #[cfg(unix)]
                            if can_signal_recorded_unix_group(rec.pid, rec.pgid, me) && !is_unix_group_empty(rec.pgid) {
                                tracing::warn!(
                                    pid = rec.pid,
                                    pgid = rec.pgid,
                                    record_id = %rec.record_id,
                                    "skipping desktop crash kill for reaped Unix leader with unconfirmed live process-group members; retaining record"
                                );
                                keep_record = true;
                                errors.push(format!(
                                    "unconfirmed leaderless Unix process group {} remains live after leader pid {} exited; refusing to signal and failing closed",
                                    rec.pgid, rec.pid
                                ));
                            }
                            #[cfg(windows)]
                            if let Err(msg) = verify_windows_exited_record(&rec) {
                                keep_record = true;
                                errors.push(msg);
                            }
                        }
                    }
                }
                LiveProcessProbe::Unreadable(why) => {
                    // On Linux, a zombie leader causes `identity::of` to return `None` while
                    // `kill(pid, 0)` succeeds; check `inspect_linux_leader` first before failing closed.
                    use cf_process::identity::LinuxRecordedLeaderState;
                    match inspect_linux_leader(rec.pid, rec.pgid, unique, version, true) {
                        LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: true } => {
                            #[cfg(unix)]
                            {
                                if can_signal_recorded_unix_group(rec.pid, rec.pgid, me) {
                                    kill_unix_group_now(rec.pgid);
                                }
                            }
                            let verify_deadline = Instant::now() + Duration::from_millis(1_500);
                            let mut cleared = false;
                            while Instant::now() < verify_deadline {
                                let state = inspect_linux_leader(rec.pid, rec.pgid, unique, version, true);
                                if !matches!(
                                    state,
                                    LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: true }
                                        | LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers
                                ) {
                                    cleared = true;
                                    break;
                                }
                                #[cfg(unix)]
                                if can_signal_recorded_unix_group(rec.pid, rec.pgid, me) {
                                    kill_unix_group_now(rec.pgid);
                                }
                                std::thread::sleep(Duration::from_millis(15));
                            }
                            if cleared {
                                reaped += 1;
                            } else {
                                keep_record = true;
                                errors.push(format!(
                                    "confirmed Linux zombie desktop worker group {} did not clear",
                                    rec.pgid
                                ));
                            }
                        }
                        LinuxRecordedLeaderState::ZombieMatching { has_live_group_members: false } => {}
                        LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers => {
                            keep_record = true;
                            errors.push(format!(
                                "unconfirmed leaderless Linux process group {} remains live from prior crash",
                                rec.pgid
                            ));
                        }
                        LinuxRecordedLeaderState::GoneOrReused => {
                            // Process exists in OS table (or Windows STILL_ACTIVE) but identity
                            // could not be read -> fail closed!
                            keep_record = true;
                            errors.push(format!(
                                "could not read process identity for live pid {} (record {}): {why}; failing closed",
                                rec.pid, rec.record_id
                            ));
                        }
                    }
                }
            }

            // An empty worker group does not prove all held events were balanced.
            // If the host died before committing the guard receipt, keep both local
            // and cross-home admission fenced until a verified OS restart.
            if rec.release_pending {
                errors.push(
                    "Desktop input release could not be verified. Restart the computer before rearming.".to_owned(),
                );
                keep_record = true;
            }
            if keep_record {
                remaining.push(rec);
            } else {
                let mut removed_ok = true;
                if let Some(ad_home) = rec.ad_home.as_deref() {
                    if let Err(err) = maybe_remove_reconciled_ad_home(local_state_root, is_shared_manifest, ad_home) {
                        errors.push(err);
                        remaining.push(rec.clone());
                        removed_ok = false;
                    }
                }
                if removed_ok {
                    resolved_ids.push(rec.record_id);
                }
            }
        }

        if !resolved_ids.is_empty() {
            if let Err(err) = commit_reconciled_manifest_locked(manifest_path, &resolved_ids) {
                errors.push(err);
            }
        }
    }

    if !is_shared_manifest {
        let protected_dirs: Vec<PathBuf> = remaining
            .iter()
            .filter_map(|r| r.ad_home.clone())
            .chain(remaining.iter().map(|r| r.state_dir.clone()))
            .collect();
        sweep_stale_ad_homes(local_state_root, &protected_dirs);
    }

    if errors.is_empty() {
        Ok(reaped)
    } else {
        Err(errors.join("; "))
    }
}

/// Returns `true` when `target` (or its immediate parent when `target` is a symlink) resides
/// inside `canon_local_root`. Used on shared cross-home manifests so foreign home directories are
/// left completely untouched while tampered symlinks planted inside THIS host's `local_state_root`
/// are still caught and rejected fail-closed (`[BCU-09]`, Blocker #9/#11).
fn is_path_within_trusted_root(local_state_root: &Path, target: &Path) -> bool {
    let Ok(canon_root) = std::fs::canonicalize(local_state_root) else {
        return false;
    };
    if let Ok(canon_target) = std::fs::canonicalize(target) {
        if canon_target != canon_root && canon_target.starts_with(&canon_root) {
            return true;
        }
    }
    if let Some(parent) = target.parent() {
        if let Ok(canon_parent) = std::fs::canonicalize(parent) {
            if canon_parent == canon_root || canon_parent.starts_with(&canon_root) {
                return true;
            }
        }
    }
    false
}

/// Removes a reconciled record's `ad_home` STRICTLY within THIS host's independently trusted
/// `local_state_root` (NEVER trusting `rec.state_dir` from the manifest!).
///
/// On shared cross-home manifests (`is_shared_manifest == true`), entries belonging to a foreign
/// home's state directory outside `local_state_root` are left completely untouched for their
/// owning home. On THIS host's local manifest (`is_shared_manifest == false`), any path outside
/// `local_state_root` or failing strict `lease-*` / `ad-home*` verification fails closed!
fn maybe_remove_reconciled_ad_home(
    local_state_root: &Path,
    is_shared_manifest: bool,
    ad_home: &Path,
) -> Result<(), String> {
    if is_shared_manifest && !is_path_within_trusted_root(local_state_root, ad_home) {
        return Ok(());
    }
    remove_owned_dir_under(local_state_root, ad_home)
}

fn verify_dir_strictly_inside(parent: &Path, child: &Path) -> Result<(), String> {
    if child.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("desktop state path {} must not contain parent traversal", child.display()));
    }
    let meta = std::fs::symlink_metadata(child)
        .map_err(|e| format!("failed to inspect desktop state path {}: {e}", child.display()))?;
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!("desktop state path {} must be a real non-symlink directory", child.display()));
    }
    let canon_parent = std::fs::canonicalize(parent)
        .map_err(|e| format!("failed to resolve desktop state parent {}: {e}", parent.display()))?;
    let canon_child = std::fs::canonicalize(child)
        .map_err(|e| format!("failed to resolve desktop state child {}: {e}", child.display()))?;
    if canon_child == canon_parent || !canon_child.starts_with(&canon_parent) {
        return Err(format!("desktop state path {} escapes expected parent {}", child.display(), parent.display()));
    }
    Ok(())
}

/// Removes an owned ephemeral directory ONLY when verified to live strictly inside
/// `containment_root` as a direct `lease-*` / `ad-home*` child (or `lease-*/ad-home*`), rejecting
/// symlinks, path traversal, and arbitrary non-owned directory names (`[BCU-09]`, Blocker #9/#11).
pub(crate) fn remove_owned_dir_under(containment_root: &Path, target: &Path) -> Result<(), String> {
    if target.components().any(|c| matches!(c, Component::ParentDir)) {
        return Err(format!("refusing to remove desktop state path with parent traversal: {}", target.display()));
    }
    let meta = match std::fs::symlink_metadata(target) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => {
            return Err(format!("failed to inspect desktop state path {}: {err}", target.display()));
        }
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        return Err(format!("refusing to remove symlinked or non-directory desktop state path {}", target.display()));
    }
    let canon_root = std::fs::canonicalize(containment_root)
        .map_err(|e| format!("failed to resolve desktop state root {}: {e}", containment_root.display()))?;
    let canon_target = std::fs::canonicalize(target)
        .map_err(|e| format!("failed to resolve desktop state path {}: {e}", target.display()))?;
    if canon_target == canon_root || !canon_target.starts_with(&canon_root) {
        return Err(format!(
            "refusing to remove desktop state path {} outside state root {}",
            target.display(),
            containment_root.display()
        ));
    }
    let rel = canon_target.strip_prefix(&canon_root).map_err(|_| {
        format!(
            "refusing to remove desktop state path {} outside state root {}",
            target.display(),
            containment_root.display()
        )
    })?;
    let parts: Vec<&str> = rel
        .components()
        .map(|c| match c {
            Component::Normal(os) => os.to_str(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| {
            format!("refusing to remove desktop state path with invalid components: {}", target.display())
        })?;
    let allowed = match parts.as_slice() {
        [single] => single.starts_with("lease-") || single.starts_with("ad-home"),
        [lease_dir, ad_dir] if lease_dir.starts_with("lease-") && ad_dir.starts_with("ad-home") => {
            let mid = canon_root.join(lease_dir);
            let mid_meta = std::fs::symlink_metadata(&mid)
                .map_err(|e| format!("failed to inspect desktop state parent {}: {e}", mid.display()))?;
            !mid_meta.file_type().is_symlink() && mid_meta.is_dir()
        }
        _ => false,
    };
    if !allowed {
        return Err(format!(
            "refusing to remove non-ephemeral desktop state path {} (must be direct lease-* / ad-home* child under {})",
            target.display(),
            containment_root.display()
        ));
    }
    std::fs::remove_dir_all(&canon_target)
        .map_err(|e| format!("failed to remove desktop state directory {}: {e}", target.display()))
}

fn has_sweepable_ad_homes(state_root: &Path) -> bool {
    let Ok(entries) = std::fs::read_dir(state_root) else {
        return false;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with("ad-home") {
            return true;
        }
        if name_str.starts_with("lease-") && entry.path().is_dir() {
            if let Ok(sub) = std::fs::read_dir(entry.path()) {
                for sub_entry in sub.flatten() {
                    if sub_entry.file_name().to_str().is_some_and(|n| n.starts_with("ad-home")) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

fn sweep_stale_ad_homes(state_root: &Path, protected: &[PathBuf]) {
    let Ok(entries) = std::fs::read_dir(state_root) else {
        return;
    };
    let is_protected = |p: &Path| {
        protected.iter().any(|keep| {
            keep == p
                || std::fs::canonicalize(keep).ok().zip(std::fs::canonicalize(p).ok()).is_some_and(|(a, b)| a == b)
        })
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if name_str.starts_with("ad-home") {
            if !is_protected(&path) {
                let _ = remove_owned_dir_under(state_root, &path);
            }
        } else if name_str.starts_with("lease-") && path.is_dir() && !is_protected(&path) {
            if let Ok(sub) = std::fs::read_dir(&path) {
                for sub_entry in sub.flatten() {
                    let sub_path = sub_entry.path();
                    if sub_entry.file_name().to_str().is_some_and(|n| n.starts_with("ad-home"))
                        && !is_protected(&sub_path)
                    {
                        let _ = remove_owned_dir_under(state_root, &sub_path);
                    }
                }
            }
        }
    }
}

/// Atomically writes `bytes` to `path` with `0o600` permissions on Unix via temp file + sync +
/// rename (+ best-effort parent directory sync on Unix).
fn write_private_file_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent)?;
    }
    let file_name = path.file_name().and_then(std::ffi::OsStr::to_str).unwrap_or("desktop-owned-processes.json");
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
    #[cfg(unix)]
    if let Some(parent) = path.parent() {
        if let Ok(dir_file) = std::fs::File::open(parent) {
            let _ = dir_file.sync_all();
        }
    }
    Ok(())
}

/// Strictly reads & validates `desktop-owned-processes.json`.
///
/// - `Ok(None)`: manifest does not exist (`NotFound`).
/// - `Ok(Some(manifest))`: regular non-symlink file parsed cleanly with `version == 1`.
/// - `Err(reason)`: symlink, non-regular file, oversized file, unreadable file, invalid JSON, or
///   unsupported schema version — callers MUST fail closed and keep the file intact (`Blocker #9`).
fn read_manifest_strict(path: &Path) -> Result<Option<OwnedDesktopManifest>, String> {
    let meta = match std::fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(format!("desktop recovery manifest {} could not be inspected: {err}", path.display()));
        }
    };
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(format!(
            "desktop recovery manifest {} is a symlink or non-regular file; failing closed",
            path.display()
        ));
    }
    if meta.len() > MAX_MANIFEST_BYTES {
        return Err(format!("desktop recovery manifest {} exceeds safe size bound; failing closed", path.display()));
    }
    let bytes = std::fs::read(path)
        .map_err(|err| format!("desktop recovery manifest {} could not be read: {err}", path.display()))?;
    let manifest: OwnedDesktopManifest = serde_json::from_slice(&bytes).map_err(|err| {
        format!("desktop recovery manifest {} is corrupt or malformed JSON ({err}); failing closed", path.display())
    })?;
    if manifest.version != 1 {
        return Err(format!(
            "desktop recovery manifest {} has unsupported schema version {}; failing closed",
            path.display(),
            manifest.version
        ));
    }
    Ok(Some(manifest))
}

fn write_manifest(path: &Path, manifest: &OwnedDesktopManifest) -> std::io::Result<()> {
    let encoded = serde_json::to_vec_pretty(manifest)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    write_private_file_atomic(path, &encoded)
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum LiveProcessProbe {
    SameLive(cf_process::identity::Identity),
    Reaped,
    Reused,
    Unreadable(String),
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) const WINDOWS_STILL_ACTIVE: u32 = 259;

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsOpenProbe {
    Opened { exit_code: Option<u32> },
    Failed { last_error: u32 },
}

/// Classifies a Windows fallback `OpenProcess` + `GetExitCodeProcess` check after
/// `cf_process::identity::of(pid)` returned `None` (`[BCU-09]`, High #9).
///
/// NEVER treats a successful `OpenProcess` alone as proof of exit! `STILL_ACTIVE` (259) or a
/// failed `GetExitCodeProcess` fails closed as `Unreadable` so the record is retained and
/// admission stays blocked. Only `ERROR_INVALID_PARAMETER` (87), `ERROR_NOT_FOUND` (1168), or a
/// positively confirmed `exit_code != STILL_ACTIVE` proves the process exited.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn classify_windows_open_probe(probe: WindowsOpenProbe) -> LiveProcessProbe {
    const ERROR_ACCESS_DENIED: u32 = 5;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    const ERROR_NOT_FOUND: u32 = 1168;

    match probe {
        WindowsOpenProbe::Opened { exit_code: Some(code) } if code != WINDOWS_STILL_ACTIVE => LiveProcessProbe::Reaped,
        WindowsOpenProbe::Opened { exit_code: Some(_) } => LiveProcessProbe::Unreadable(
            "OpenProcess succeeded with STILL_ACTIVE (259) after identity::of returned None; process still live"
                .to_owned(),
        ),
        WindowsOpenProbe::Opened { exit_code: None } => LiveProcessProbe::Unreadable(
            "OpenProcess succeeded but GetExitCodeProcess failed; process exit unconfirmed".to_owned(),
        ),
        WindowsOpenProbe::Failed { last_error }
            if last_error == ERROR_INVALID_PARAMETER || last_error == ERROR_NOT_FOUND =>
        {
            LiveProcessProbe::Reaped
        }
        WindowsOpenProbe::Failed { last_error } if last_error == ERROR_ACCESS_DENIED => {
            LiveProcessProbe::Unreadable("OpenProcess returned ERROR_ACCESS_DENIED".to_owned())
        }
        WindowsOpenProbe::Failed { last_error } => {
            LiveProcessProbe::Unreadable(format!("OpenProcess failed with Win32 error {last_error}"))
        }
    }
}

/// Distinguishes a confirmed matching live process, a positively reaped PID, a positively reused
/// PID, and an existing/unconfirmed process whose identity could not be read (fail closed!).
fn inspect_live_recorded_process(pid: u32, expected_unique: u64, expected_version: u32) -> LiveProcessProbe {
    if pid <= 1 || pid == std::process::id() {
        return LiveProcessProbe::Reused;
    }
    if let Some(now) = cf_process::identity::of(pid) {
        return if identity_matches(&now, Some(expected_unique), Some(expected_version)) {
            LiveProcessProbe::SameLive(now)
        } else {
            LiveProcessProbe::Reused
        };
    }

    // `identity::of(pid)` returned `None`. Verify positively whether the PID is reaped vs exists
    // with unreadable identity!
    #[cfg(unix)]
    {
        match i32::try_from(pid).ok().and_then(rustix::process::Pid::from_raw) {
            Some(raw_pid) => match rustix::process::test_kill_process(raw_pid) {
                Err(rustix::io::Errno::SRCH) => LiveProcessProbe::Reaped,
                Ok(()) | Err(rustix::io::Errno::PERM) => LiveProcessProbe::Unreadable(
                    "process exists in kernel table but OS identity query returned None".to_owned(),
                ),
                Err(errno) => LiveProcessProbe::Unreadable(format!("kernel liveness check failed: {errno}")),
            },
            None => LiveProcessProbe::Reaped,
        }
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Threading::{
            GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        // SAFETY: plain read-only process open; closed unconditionally below.
        let handle = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if !handle.is_null() && handle != INVALID_HANDLE_VALUE {
            let mut exit_code: u32 = WINDOWS_STILL_ACTIVE;
            // SAFETY: valid open process handle and writable stack `u32`.
            let ok = unsafe { GetExitCodeProcess(handle, &mut exit_code) };
            // SAFETY: owned handle closed once.
            unsafe { CloseHandle(handle) };
            classify_windows_open_probe(WindowsOpenProbe::Opened { exit_code: (ok != 0).then_some(exit_code) })
        } else {
            // SAFETY: reads thread-local Win32 error from the `OpenProcess` call above.
            let last_error = unsafe { GetLastError() };
            classify_windows_open_probe(WindowsOpenProbe::Failed { last_error })
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        LiveProcessProbe::Unreadable("process identity unavailable on this platform".to_owned())
    }
}

fn identity_matches(
    now: &cf_process::identity::Identity,
    expected_unique: Option<u64>,
    expected_version: Option<u32>,
) -> bool {
    match (expected_unique, expected_version) {
        #[cfg(target_os = "macos")]
        (Some(u), _) => now.unique == u,
        #[cfg(not(target_os = "macos"))]
        (Some(u), Some(v)) => now.unique == u && now.version == v,
        #[cfg(not(target_os = "macos"))]
        (Some(u), None) => now.unique == u,
        (None, _) => false,
    }
}

/// Checks whether `pid` still matches the exact kernel process instance recorded at spawn time
/// (allowing macOS post-`exec` `idversion` increments while preserving boot-unique `uniqueid`).
#[cfg(unix)]
fn live_same_process(
    pid: u32,
    expected_unique: Option<u64>,
    expected_version: Option<u32>,
) -> Option<cf_process::identity::Identity> {
    if pid <= 1 || pid == std::process::id() {
        return None;
    }
    let now = cf_process::identity::of(pid)?;
    identity_matches(&now, expected_unique, expected_version).then_some(now)
}

#[cfg(unix)]
pub(crate) fn is_same_live_process(pid: u32, expected_unique: Option<u64>, expected_version: Option<u32>) -> bool {
    live_same_process(pid, expected_unique, expected_version).is_some()
}

#[cfg(unix)]
fn send_kill_to_same_process(id: &cf_process::identity::Identity) -> cf_process::identity::Sent {
    for _ in 0..2 {
        let Some(live) = live_same_process(id.pid, Some(id.unique), Some(id.version)) else {
            return cf_process::identity::Sent::NotThere;
        };
        let sent = cf_process::identity::end_now(&live);
        if sent != cf_process::identity::Sent::NotThere {
            return sent;
        }
    }
    cf_process::identity::Sent::NotThere
}

#[cfg(unix)]
fn kill_unix_group_now(pgid: u32) {
    if pgid <= 1 || pgid == std::process::id() {
        return;
    }
    if let Some(pid) = i32::try_from(pgid).ok().and_then(rustix::process::Pid::from_raw) {
        let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
    }
}

#[cfg(unix)]
fn is_unix_group_empty(pgid: u32) -> bool {
    let Some(pid) = i32::try_from(pgid).ok().and_then(rustix::process::Pid::from_raw) else {
        return true;
    };
    matches!(rustix::process::test_kill_process_group(pid), Err(rustix::io::Errno::SRCH))
}

#[cfg(unix)]
fn can_signal_recorded_unix_group(pid: u32, pgid: u32, me: u32) -> bool {
    if pgid <= 1 || pgid != pid || pgid == me {
        return false;
    }
    let my_pgid = rustix::process::getpgrp().as_raw_nonzero().get();
    u32::try_from(my_pgid).ok() != Some(pgid)
}

/// Verifies that live process `pid` executes the recorded desktop worker binary (or, on Unix, a
/// shebang script whose interpreter matches `resolved_exe_path` and whose command line names
/// `recorded_exe`). Fails closed (`false`) whenever executable identity cannot be verified.
fn executable_matches_live(pid: u32, recorded_exe: &Path, resolved_exe: Option<&Path>) -> bool {
    let Some(live_exe) = live_executable_path(pid) else {
        return false;
    };
    if paths_equivalent(&live_exe, recorded_exe) {
        return true;
    }
    #[cfg(unix)]
    {
        // On Unix, executing a `#!/bin/sh` mock/wrapper script reports the interpreter in
        // `proc_pidpath` / `/proc/<pid>/exe` (and on macOS, `/bin/sh` re-execs `/bin/bash` or
        // `/bin/dash`). Accept ONLY when BOTH the live interpreter matches the recorded
        // interpreter AND the live command line names the exact recorded script path.
        if let Some(expected_interp) = resolved_exe {
            let interp_matches = paths_equivalent(&live_exe, expected_interp)
                || (paths_equivalent(expected_interp, Path::new("/bin/sh"))
                    && matches!(
                        live_exe.to_str(),
                        Some(
                            "/bin/bash"
                                | "/bin/dash"
                                | "/bin/zsh"
                                | "/usr/bin/bash"
                                | "/usr/bin/dash"
                                | "/private/bin/bash"
                                | "/private/bin/dash"
                        )
                    ));
            if interp_matches {
                let target_str = recorded_exe.to_string_lossy();
                let canon_str = std::fs::canonicalize(recorded_exe).ok().map(|p| p.to_string_lossy().into_owned());
                if let Some(cmdline) = cf_process::tree::command_of(pid) {
                    if cmdline.contains(target_str.as_ref())
                        || canon_str.as_deref().is_some_and(|c| cmdline.contains(c))
                    {
                        return true;
                    }
                }
            }
        }
    }
    #[cfg(not(unix))]
    let _ = resolved_exe;
    false
}

fn paths_equivalent(a: &Path, b: &Path) -> bool {
    let a_cmp = std::fs::canonicalize(a).unwrap_or_else(|_| a.to_path_buf());
    let b_cmp = std::fs::canonicalize(b).unwrap_or_else(|_| b.to_path_buf());
    #[cfg(windows)]
    {
        a_cmp.to_string_lossy().eq_ignore_ascii_case(&b_cmp.to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a_cmp == b_cmp
    }
}

/// Reads the live OS executable image path for `pid`.
pub(crate) fn live_executable_path(pid: u32) -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        const PROC_PIDPATHINFO_MAXSIZE: usize = 4_096;
        extern "C" {
            fn proc_pidpath(pid: std::ffi::c_int, buffer: *mut std::ffi::c_void, buffersize: u32) -> std::ffi::c_int;
        }
        let pid_i32 = std::ffi::c_int::try_from(pid).ok()?;
        let mut buf = vec![0u8; PROC_PIDPATHINFO_MAXSIZE];
        let Ok(buf_len) = u32::try_from(buf.len()) else {
            return None;
        };
        // SAFETY: `buf` is valid writable memory of `buf_len` bytes for the duration of the call.
        let wrote = unsafe { proc_pidpath(pid_i32, buf.as_mut_ptr().cast(), buf_len) };
        let len = usize::try_from(wrote).ok().filter(|&n| n > 0 && n <= buf.len())?;
        let text = std::str::from_utf8(&buf[..len]).ok()?;
        Some(PathBuf::from(text))
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_link(format!("/proc/{pid}/exe")).ok()
    }
    #[cfg(windows)]
    {
        use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::System::Threading::{
            OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
        };

        struct ProcHandle(HANDLE);
        impl Drop for ProcHandle {
            fn drop(&mut self) {
                if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                    // SAFETY: owned process handle closed once.
                    unsafe { CloseHandle(self.0) };
                }
            }
        }

        // SAFETY: plain read-only process open; closed unconditionally by `ProcHandle`.
        let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if raw.is_null() || raw == INVALID_HANDLE_VALUE {
            return None;
        }
        let handle = ProcHandle(raw);
        let mut buf = vec![0u16; 4_096];
        let Ok(mut len) = u32::try_from(buf.len()) else {
            return None;
        };
        // SAFETY: `handle.0` is open and `buf` is writable for `len` UTF-16 code units.
        let ok = unsafe { QueryFullProcessImageNameW(handle.0, 0, buf.as_mut_ptr(), &mut len) };
        if ok == 0 || len == 0 {
            return None;
        }
        Some(PathBuf::from(String::from_utf16_lossy(&buf[..len as usize])))
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = pid;
        None
    }
}

#[cfg(unix)]
mod unix_sys {
    use std::ffi::{c_int, c_void};

    const F_GETFD: c_int = 1;
    const F_SETFD: c_int = 2;
    const FD_CLOEXEC: c_int = 1;

    #[cfg(target_os = "macos")]
    const EINTR: c_int = 4;
    #[cfg(target_os = "macos")]
    const EPIPE: c_int = 32;

    #[cfg(not(target_os = "macos"))]
    const EINTR: c_int = 4;
    #[cfg(not(target_os = "macos"))]
    const EPIPE: c_int = 32;

    extern "C" {
        fn setpgid(pid: c_int, pgid: c_int) -> c_int;
        fn getpid() -> c_int;
        fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
        fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
        fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
        fn close(fd: c_int) -> c_int;
    }

    pub(super) fn ensure_cloexec(fd: c_int) -> std::io::Result<()> {
        // SAFETY: `fcntl` queries and updates flags on a valid open FD.
        unsafe {
            let flags = fcntl(fd, F_GETFD);
            if flags < 0 {
                return Err(std::io::Error::last_os_error());
            }
            if flags & FD_CLOEXEC == 0 && fcntl(fd, F_SETFD, flags | FD_CLOEXEC) != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }

    pub(super) fn enter_private_group() -> std::io::Result<()> {
        // SAFETY: `setpgid(0, 0)` is async-signal-safe and isolates this forked child in its own PGID.
        if unsafe { setpgid(0, 0) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        Ok(())
    }

    /// Async-signal-safe `pre_exec` start-gate (ZERO Rust heap allocations!):
    /// 1. Isolates the child in its own process group (`setpgid(0, 0)`).
    /// 2. Clears `FD_CLOEXEC` solely on `liveness_read_fd`.
    /// 3. Closes all parent-side pipe FDs in this forked child so EOF propagates immediately if
    ///    parent aborts or dies before releasing the gate.
    /// 4. Writes `getpid()` (4 bytes) to `pid_write_fd` and closes it.
    /// 5. Blocks reading 1 byte from `gate_read_fd` BEFORE `execve()` runs; proceeds ONLY if `b'G'`
    ///    is received, otherwise returns `Err(EPIPE)` so `execve()` NEVER runs!
    #[allow(clippy::too_many_arguments)]
    pub(super) fn pre_exec_start_gate(
        liveness_read_fd: c_int,
        liveness_write_fd: c_int,
        pid_read_fd: c_int,
        pid_write_fd: c_int,
        gate_read_fd: c_int,
        gate_write_fd: c_int,
        watchdog_stdin_fd: c_int,
        guard_req_write_fd: c_int,
        guard_ack_read_fd: c_int,
    ) -> std::io::Result<()> {
        enter_private_group()?;
        // SAFETY: `fcntl(fd, F_SETFD, 0)` is async-signal-safe; clears `FD_CLOEXEC` solely on
        // the explicit inherited descriptors (`liveness_read_fd` and optional guard pipes).
        if unsafe { fcntl(liveness_read_fd, F_SETFD, 0 as c_int) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        if guard_req_write_fd >= 0 && unsafe { fcntl(guard_req_write_fd, F_SETFD, 0 as c_int) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        if guard_ack_read_fd >= 0 && unsafe { fcntl(guard_ack_read_fd, F_SETFD, 0 as c_int) } != 0 {
            return Err(std::io::Error::last_os_error());
        }

        // Close parent-held pipe ends inside the forked child before blocking on `gate_read_fd`.
        // SAFETY: `close` is async-signal-safe; closing duplicate child descriptors does not affect parent.
        unsafe {
            let _ = close(liveness_write_fd);
            let _ = close(pid_read_fd);
            let _ = close(gate_write_fd);
            if watchdog_stdin_fd >= 0 {
                let _ = close(watchdog_stdin_fd);
            }
        }

        // Report our PID to the parent while paused BEFORE `execve()`.
        // SAFETY: `getpid` and `write` are async-signal-safe; `pid_bytes` is a 4-byte stack array.
        let pid_i32 = unsafe { getpid() };
        let pid_u32 = u32::try_from(pid_i32).unwrap_or(0);
        let pid_bytes = pid_u32.to_ne_bytes();
        let mut written = 0usize;
        while written < pid_bytes.len() {
            // SAFETY: valid slice of `pid_bytes` on the stack.
            let n = unsafe { write(pid_write_fd, pid_bytes[written..].as_ptr().cast(), pid_bytes.len() - written) };
            if n > 0 {
                written += n.cast_unsigned();
            } else if n < 0 {
                let err = std::io::Error::last_os_error();
                if err.raw_os_error() == Some(EINTR) {
                    continue;
                }
                unsafe {
                    let _ = close(pid_write_fd);
                    let _ = close(gate_read_fd);
                }
                return Err(err);
            } else {
                unsafe {
                    let _ = close(pid_write_fd);
                    let _ = close(gate_read_fd);
                }
                return Err(std::io::Error::from_raw_os_error(EPIPE));
            }
        }
        // SAFETY: `close` is async-signal-safe.
        unsafe {
            let _ = close(pid_write_fd);
        }

        // Wait on the start-gate pipe BEFORE `execve()`.
        let mut token = [0u8; 1];
        loop {
            // SAFETY: `read` is async-signal-safe; `token` is a 1-byte stack array.
            let n = unsafe { read(gate_read_fd, token.as_mut_ptr().cast(), 1) };
            if n == 1 {
                unsafe {
                    let _ = close(gate_read_fd);
                }
                if token[0] == b'G' {
                    return Ok(());
                }
                return Err(std::io::Error::from_raw_os_error(EPIPE));
            }
            if n == 0 {
                unsafe {
                    let _ = close(gate_read_fd);
                }
                return Err(std::io::Error::from_raw_os_error(EPIPE));
            }
            let err = std::io::Error::last_os_error();
            if err.raw_os_error() == Some(EINTR) {
                continue;
            }
            unsafe {
                let _ = close(gate_read_fd);
            }
            return Err(err);
        }
    }

    pub(super) fn pre_exec_release_guard(
        req_read_fd: c_int,
        ack_write_fd: c_int,
        status_write_fd: c_int,
        host_read_fd: c_int,
    ) -> std::io::Result<()> {
        enter_private_group()?;
        for fd in [req_read_fd, ack_write_fd, status_write_fd, host_read_fd] {
            if fd < 0 || unsafe { fcntl(fd, F_SETFD, 0 as c_int) } != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(unix)]
    use crate::desktop::session_lock::DESKTOP_LOCK_PATH_ENV;

    #[cfg(unix)]
    fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt as _;
        let path = dir.join(name);
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[cfg(unix)]
    fn isolated_env(tmp: &Path) -> Env {
        let lock_path = tmp.join("test-session.lock");
        Env::from_pairs([(DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref())])
    }

    #[cfg(unix)]
    #[test]
    fn manifest_is_persisted_before_worker_first_instruction_runs() {
        let tmp = tempfile::tempdir().unwrap();
        let state_root = tmp.path().join("state");
        let state_dir = state_root.join("lease-1");
        let ad_home = state_dir.join("ad-home");
        let manifest_path = state_root.join(OWNED_DESKTOP_PROCESSES_FILE);

        // Line 1 of the worker verifies `desktop-owned-processes.json` ALREADY exists on disk
        // containing this exact worker's PID (`$$`) — zero spawn race!
        let script = write_script(
            tmp.path(),
            "check-manifest-on-line-1.sh",
            &format!(
                r#"#!/bin/sh
if [ ! -f '{manifest}' ]; then
  exit 41
fi
if ! grep -q "\"pid\": $$" '{manifest}'; then
  exit 42
fi
exit 0
"#,
                manifest = manifest_path.display()
            ),
        );

        let mut worker = spawn_desktop_worker(DesktopWorkerSpawn {
            program: script,
            args: Vec::new(),
            env: vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))],
            pipe_stdin: false,
            host_id: "host-a".into(),
            state_root: state_root.clone(),
            state_dir,
            ad_home: ad_home.clone(),
            session_lock_path: None,
            spawn_gate: None,
            use_release_guard: false,
        })
        .unwrap();

        let status = worker.child.wait().unwrap();
        assert!(
            status.success(),
            "manifest MUST already exist containing worker PID before worker's line 1 executes; got {status:?}"
        );
        worker.kill.ensure_no_stray_descendants(Duration::from_millis(500)).unwrap();
        worker.kill.finalize_confirmed_exit(true).unwrap();
        assert!(!ad_home.exists());
    }

    #[cfg(unix)]
    #[test]
    fn pre_gate_abort_prevents_worker_execution_completely_and_cleans_manifest() {
        let tmp = tempfile::tempdir().unwrap();
        let marker = tmp.path().join("worker-ran.marker");
        let script =
            write_script(tmp.path(), "must-never-run.sh", &format!("#!/bin/sh\n: > '{}'\nexit 0\n", marker.display()));
        let state_root = tmp.path().join("state");
        let state_dir = state_root.join("lease-1");
        let ad_home = state_dir.join("ad-home");
        let manifest_path = state_root.join(OWNED_DESKTOP_PROCESSES_FILE);

        let err = spawn_desktop_worker_gated(
            DesktopWorkerSpawn {
                program: script,
                args: Vec::new(),
                env: vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))],
                pipe_stdin: false,
                host_id: "host-a".into(),
                state_root: state_root.clone(),
                state_dir,
                ad_home: ad_home.clone(),
                session_lock_path: None,
                spawn_gate: None,
                use_release_guard: false,
            },
            |record| {
                // At pre-gate time, the manifest is ALREADY persisted on disk!
                let content = std::fs::read_to_string(&manifest_path).unwrap();
                assert!(content.contains(&record.record_id));
                Err(PreReleaseAbort::Cancelled)
            },
        )
        .err()
        .expect("pre-gate cancel must fail spawn");

        assert!(matches!(err, DesktopSpawnError::PreStart { code: DesktopErrorCode::Revoked, .. }));
        assert!(!marker.exists(), "cancelled pre-gate worker MUST NEVER execute a single line!");
        assert!(!ad_home.exists(), "aborted pre-gate spawn must clean up ad_home");
        let remaining = read_manifest_strict(&manifest_path).unwrap().unwrap();
        assert!(remaining.records.is_empty(), "aborted pre-gate record must be cleaned from manifest");
    }

    #[cfg(unix)]
    #[test]
    fn parent_liveness_pipe_delivers_eof_and_write_end_never_leaks_to_child() {
        let tmp = tempfile::tempdir().unwrap();
        let script = write_script(
            tmp.path(),
            "liveness-probe.sh",
            r#"#!/bin/sh
# Block reading from the inherited parent-liveness pipe FD; exit 0 as soon as EOF arrives!
# Use /dev/fd/$FD rather than <&"$FD" because dash (/bin/sh on Linux) only allows FDs 0..=9 in <&N.
if [ -z "$CF4_DESKTOP_PARENT_FD" ]; then
  exit 11
fi
cat "/dev/fd/$CF4_DESKTOP_PARENT_FD" >/dev/null || exit 12
exit 0
"#,
        );
        let state_root = tmp.path().join("state");
        let state_dir = state_root.join("lease-1");
        let ad_home = state_dir.join("ad-home");

        let mut worker = spawn_desktop_worker(DesktopWorkerSpawn {
            program: script,
            args: Vec::new(),
            env: vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))],
            pipe_stdin: false,
            host_id: "host-a".into(),
            state_root: state_root.clone(),
            state_dir,
            ad_home: ad_home.clone(),
            session_lock_path: None,
            spawn_gate: None,
            use_release_guard: false,
        })
        .unwrap();

        // Manifest file created with 0600 permissions before returning.
        {
            use std::os::unix::fs::PermissionsExt as _;
            let manifest_path = state_root.join(OWNED_DESKTOP_PROCESSES_FILE);
            assert_eq!(std::fs::metadata(&manifest_path).unwrap().permissions().mode() & 0o777, 0o600);
        }

        // Child stays alive while parent holds the liveness write end.
        std::thread::sleep(Duration::from_millis(40));
        assert!(matches!(worker.child.try_wait(), Ok(None)));

        // Closing the parent's write end immediately delivers EOF (proving child did NOT inherit write end!).
        worker.kill.close_liveness_pipe();
        let deadline = Instant::now() + Duration::from_secs(2);
        let status = loop {
            if let Some(st) = worker.child.try_wait().unwrap() {
                break st;
            }
            assert!(Instant::now() < deadline, "child did not observe parent-liveness EOF");
            std::thread::sleep(Duration::from_millis(15));
        };
        assert!(status.success(), "expected clean EOF exit 0, got {status:?}");
        worker.kill.ensure_no_stray_descendants(Duration::from_millis(500)).unwrap();
        worker.kill.finalize_confirmed_exit(true).unwrap();
        assert!(!ad_home.exists());
    }

    #[cfg(unix)]
    #[test]
    fn immediate_kill_eliminates_child_and_sigterm_ignoring_grandchild_fast() {
        let tmp = tempfile::tempdir().unwrap();
        let pids_file = tmp.path().join("pids.txt");
        let ready_file = tmp.path().join("ready");
        let script = write_script(
            tmp.path(),
            "hang-with-grandchild.sh",
            &format!(
                r#"#!/bin/sh
trap '' TERM
/bin/sh -c "trap '' TERM; exec /bin/sleep 60" &
GRAND_PID=$!
printf '%s %s\n' "$$" "$GRAND_PID" > '{}'
: > '{}'
/bin/sleep 60
"#,
                pids_file.display(),
                ready_file.display()
            ),
        );

        let state_root = tmp.path().join("state");
        let state_dir = state_root.join("lease-1");
        let ad_home = state_dir.join("ad-home");

        let mut worker = spawn_desktop_worker(DesktopWorkerSpawn {
            program: script,
            args: Vec::new(),
            env: vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))],
            pipe_stdin: false,
            host_id: "host-a".into(),
            state_root,
            state_dir,
            ad_home: ad_home.clone(),
            session_lock_path: None,
            spawn_gate: None,
            use_release_guard: false,
        })
        .unwrap();

        let wait_ready = Instant::now() + Duration::from_secs(3);
        while !ready_file.exists() {
            assert!(Instant::now() < wait_ready, "mock script failed to spawn grandchild");
            std::thread::sleep(Duration::from_millis(10));
        }
        let pids_text = std::fs::read_to_string(&pids_file).unwrap();
        let parts: Vec<u32> = pids_text.split_whitespace().map(|s| s.parse().unwrap()).collect();
        let (child_pid, grand_pid) = (parts[0], parts[1]);
        assert!(cf_process::identity::of(child_pid).is_some());
        assert!(cf_process::identity::of(grand_pid).is_some());

        // Immediate kill must NOT wait 700ms for SIGTERM grace!
        let started = Instant::now();
        worker.kill.kill_now();
        let _ = worker.child.wait();
        worker.kill.verify_tree_empty(Duration::from_millis(800)).unwrap();
        let elapsed = started.elapsed();

        assert!(elapsed < Duration::from_millis(600), "immediate kill took too long: {elapsed:?}");
        assert!(cf_process::identity::of(child_pid).is_none(), "child pid {child_pid} still alive");
        assert!(cf_process::identity::of(grand_pid).is_none(), "grandchild pid {grand_pid} still alive");
        worker.kill.finalize_confirmed_exit(true).unwrap();
        assert!(!ad_home.exists());
    }

    #[cfg(unix)]
    #[test]
    fn reconcile_kills_verified_worker_and_fails_closed_on_mismatched_executable() {
        let tmp = tempfile::tempdir().unwrap();
        let state_root = tmp.path().join("state");
        let env = isolated_env(tmp.path());

        let sleep_bin = if Path::new("/bin/sleep").is_file() {
            PathBuf::from("/bin/sleep")
        } else {
            PathBuf::from("/usr/bin/sleep")
        };

        // 1. Verified stale worker -> killed cleanly when alone!
        let stale_dir = state_root.join("lease-10");
        let stale_ad_home = stale_dir.join("ad-home");
        let mut confirmed_stale = spawn_desktop_worker(DesktopWorkerSpawn {
            program: sleep_bin.clone(),
            args: vec![OsString::from("60")],
            env: vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))],
            pipe_stdin: false,
            host_id: "host-a".into(),
            state_root: state_root.clone(),
            state_dir: stale_dir,
            ad_home: stale_ad_home.clone(),
            session_lock_path: None,
            spawn_gate: None,
            use_release_guard: false,
        })
        .unwrap();
        let confirmed_pid = confirmed_stale.record.pid;

        // Also create an orphaned `ad-home-orphan` dir under state_root.
        let orphan_ad = state_root.join("ad-home-orphan");
        ensure_private_dir(&orphan_ad).unwrap();

        let reaper = std::thread::spawn(move || {
            let _ = confirmed_stale.child.wait();
        });
        let reaped = reconcile_owned_leftovers(&env, &state_root).unwrap();
        reaper.join().unwrap();

        assert_eq!(reaped, 1, "only the verified stale worker should be reaped");
        assert!(cf_process::identity::of(confirmed_pid).is_none(), "verified stale worker must be dead");
        assert!(!stale_ad_home.exists(), "stale worker ad-home must be cleaned");
        assert!(!orphan_ad.exists(), "orphaned ad-home-* must be cleaned");

        // 2. Unrelated live process with mismatched executable_path -> NEVER killed AND fails closed!
        #[allow(clippy::disallowed_methods)]
        let mut unrelated = std::process::Command::new(&sleep_bin).arg("60").spawn().unwrap();
        let unrelated_pid = unrelated.id();
        let unrelated_id = cf_process::identity::of(unrelated_pid).unwrap();
        record_owned_process(
            &state_root,
            &OwnedDesktopProcessRecord {
                release_pending: false,
                record_id: "dw-mismatched".into(),
                pid: unrelated_pid,
                pgid: unrelated_pid,
                start_unique: Some(unrelated_id.unique),
                start_version: Some(unrelated_id.version),
                boot_id: cf_process::identity::boot(),
                executable_path: PathBuf::from("/nonexistent/different-agent-desktop"),
                resolved_exe_path: None,
                started_at: None,
                host_id: "host-a".into(),
                owner_host: None,
                state_dir: state_root.join("lease-99"),
                ad_home: None,
                created_at_ms: 1_000,
            },
        )
        .unwrap();

        let err = reconcile_owned_leftovers(&env, &state_root).unwrap_err();
        assert!(err.contains("failed executable verification"), "expected fail-closed error, got: {err}");
        assert!(
            matches!(unrelated.try_wait(), Ok(None)),
            "reconcile_owned_leftovers must NEVER kill a process whose executable path does not match"
        );
        // Uncertain record MUST remain persisted in the manifest!
        let retained = read_manifest_strict(&state_root.join(OWNED_DESKTOP_PROCESSES_FILE)).unwrap().unwrap();
        assert_eq!(retained.records.len(), 1);
        assert_eq!(retained.records[0].record_id, "dw-mismatched");

        let _ = unrelated.kill();
        let _ = unrelated.wait();
    }

    #[cfg(unix)]
    #[test]
    fn reconcile_fails_closed_on_corrupt_manifest_and_unknown_boot_id_and_missing_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let env = isolated_env(tmp.path());

        // 1. Corrupt manifest JSON: MUST NOT be deleted/overwritten and MUST return Err!
        let corrupt_root = tmp.path().join("corrupt-state");
        ensure_private_dir(&corrupt_root).unwrap();
        let corrupt_manifest = corrupt_root.join(OWNED_DESKTOP_PROCESSES_FILE);
        std::fs::write(&corrupt_manifest, b"{not-valid-json").unwrap();
        let err = reconcile_owned_leftovers(&env, &corrupt_root).unwrap_err();
        assert!(err.contains("corrupt or malformed JSON"), "unexpected error: {err}");
        assert_eq!(
            std::fs::read(&corrupt_manifest).unwrap(),
            b"{not-valid-json",
            "corrupt manifest must remain intact on disk rather than being silently wiped"
        );

        // 2. Unknown/missing `boot_id`: MUST NEVER kill the live process AND MUST return Err!
        let boot_root = tmp.path().join("boot-state");
        ensure_private_dir(&boot_root).unwrap();
        let sleep_bin = if Path::new("/bin/sleep").is_file() { "/bin/sleep" } else { "/usr/bin/sleep" };
        #[allow(clippy::disallowed_methods)]
        let mut live_proc = std::process::Command::new(sleep_bin).arg("60").spawn().unwrap();
        let live_pid = live_proc.id();
        let live_id = cf_process::identity::of(live_pid).unwrap();
        record_owned_process(
            &boot_root,
            &OwnedDesktopProcessRecord {
                release_pending: false,
                record_id: "dw-no-boot".into(),
                pid: live_pid,
                pgid: live_pid,
                start_unique: Some(live_id.unique),
                start_version: Some(live_id.version),
                boot_id: None,
                executable_path: PathBuf::from(sleep_bin),
                resolved_exe_path: None,
                started_at: None,
                host_id: "host-a".into(),
                owner_host: None,
                state_dir: boot_root.join("lease-1"),
                ad_home: None,
                created_at_ms: 1_000,
            },
        )
        .unwrap();

        let boot_err = reconcile_owned_leftovers(&env, &boot_root).unwrap_err();
        assert!(boot_err.contains("boot_id"), "expected boot_id fail-closed error, got: {boot_err}");
        assert!(
            matches!(live_proc.try_wait(), Ok(None)),
            "reconcile_owned_leftovers must NEVER kill a PID when boot_id is missing/unknown!"
        );
        let retained_boot = read_manifest_strict(&boot_root.join(OWNED_DESKTOP_PROCESSES_FILE)).unwrap().unwrap();
        assert_eq!(retained_boot.records.len(), 1);

        // 3. Missing `(start_unique, start_version)` identity: MUST NEVER kill AND MUST return Err!
        let id_root = tmp.path().join("id-state");
        ensure_private_dir(&id_root).unwrap();
        record_owned_process(
            &id_root,
            &OwnedDesktopProcessRecord {
                release_pending: false,
                record_id: "dw-no-identity".into(),
                pid: live_pid,
                pgid: live_pid,
                start_unique: None,
                start_version: None,
                boot_id: cf_process::identity::boot(),
                executable_path: PathBuf::from(sleep_bin),
                resolved_exe_path: None,
                started_at: None,
                host_id: "host-a".into(),
                owner_host: None,
                state_dir: id_root.join("lease-1"),
                ad_home: None,
                created_at_ms: 1_000,
            },
        )
        .unwrap();
        let id_err = reconcile_owned_leftovers(&env, &id_root).unwrap_err();
        assert!(id_err.contains("missing process identity"), "expected missing identity error, got: {id_err}");
        assert!(matches!(live_proc.try_wait(), Ok(None)));

        let _ = live_proc.kill();
        let _ = live_proc.wait();
    }

    #[test]
    fn release_receipt_requires_a_single_strict_object() {
        assert!(valid_guard_receipt(br#"{"cleared":true,"released":16}"#));
        for invalid in [
            "[true,0]",
            r#"{"cleared":false,"released":0,"reason":"foreground_inaccessible"}"#,
            r#"{"cleared":false,"cleared":true,"released":0}"#,
            r#"{"cleared":true,"released":0,"extra":false}"#,
            r#"{"cleared":true,"released":17}"#,
            r#"{"cleared":true,"released":0}{}"#,
        ] {
            assert!(!valid_guard_receipt(invalid.as_bytes()), "{invalid}");
        }
    }

    #[test]
    fn windows_job_verify_classifier_never_treats_query_none_as_empty() {
        assert_eq!(
            classify_windows_job_verify_state(Some(0), WindowsEndStatus::NotStarted),
            WindowsJobVerify::ConfirmedEmpty
        );
        for end in [WindowsEndStatus::NotStarted, WindowsEndStatus::Confirmed(true)] {
            assert_eq!(classify_windows_job_verify_state(Some(2), end), WindowsJobVerify::StillActive);
        }
        assert_eq!(classify_windows_job_verify_state(None, WindowsEndStatus::InFlight), WindowsJobVerify::StillActive);
        assert_eq!(
            classify_windows_job_verify_state(None, WindowsEndStatus::Confirmed(true)),
            WindowsJobVerify::ConfirmedEmpty
        );
        assert!(matches!(
            classify_windows_job_verify_state(None, WindowsEndStatus::NotStarted),
            WindowsJobVerify::FailedClosed(_)
        ));
        assert!(matches!(
            classify_windows_job_verify_state(None, WindowsEndStatus::Confirmed(false)),
            WindowsJobVerify::FailedClosed(_)
        ));
    }

    /// Blocker #9 regression: BOTH Windows startup recovery branches (live and reaped) MUST fail
    /// closed on missing root, `None` job count without independent proof, or failed `tree::end` —
    /// never discarding `tree::end` or treating `None` as empty!
    #[test]
    fn windows_startup_recovery_live_and_reaped_branches_fail_closed_without_positive_proof() {
        // 1. Live branch:
        //    Missing `started_at` root -> ALWAYS FailedClosed, even if proc_gone!
        assert!(matches!(
            classify_windows_startup_live_outcome(false, true, Some(0), WindowsStartupEndProof::TreeEnded(true)),
            WindowsJobVerify::FailedClosed(_)
        ));
        //    Confirmed `Some(0)` job + proc_gone -> ConfirmedEmpty.
        assert_eq!(
            classify_windows_startup_live_outcome(true, true, Some(0), WindowsStartupEndProof::NothingFound),
            WindowsJobVerify::ConfirmedEmpty
        );
        //    `None` job + proc_gone + positive `Ending::Under(true)` -> ConfirmedEmpty.
        assert_eq!(
            classify_windows_startup_live_outcome(true, true, None, WindowsStartupEndProof::TreeEnded(true)),
            WindowsJobVerify::ConfirmedEmpty
        );
        //    `None` job + proc_gone + `Ending::Nothing` / `NotStarted` / `Failed` -> MUST fail closed!
        for unverified in [
            WindowsStartupEndProof::NotStarted,
            WindowsStartupEndProof::NothingFound,
            WindowsStartupEndProof::Failed,
            WindowsStartupEndProof::TreeEnded(false),
        ] {
            assert!(
                matches!(
                    classify_windows_startup_live_outcome(true, true, None, unverified),
                    WindowsJobVerify::FailedClosed(_)
                ),
                "live branch with job=None and proof={unverified:?} MUST fail closed"
            );
        }
        //    `None` job + proc_gone + `InFlight` -> StillActive (keeps polling join).
        assert_eq!(
            classify_windows_startup_live_outcome(true, true, None, WindowsStartupEndProof::InFlight),
            WindowsJobVerify::StillActive
        );
        //    Active job (`Some(1)`) or leader still alive -> StillActive.
        assert_eq!(
            classify_windows_startup_live_outcome(true, true, Some(1), WindowsStartupEndProof::TreeEnded(true)),
            WindowsJobVerify::StillActive
        );
        assert_eq!(
            classify_windows_startup_live_outcome(true, false, Some(0), WindowsStartupEndProof::TreeEnded(true)),
            WindowsJobVerify::StillActive
        );

        // 2. Reaped branch:
        //    Missing `started_at` root -> ALWAYS FailedClosed, even if owner_host_confirmed_dead!
        assert!(matches!(
            classify_windows_startup_reaped_outcome(false, Some(0), true),
            WindowsJobVerify::FailedClosed(_)
        ));
        //    Confirmed `Some(0)` job -> ConfirmedEmpty.
        assert_eq!(classify_windows_startup_reaped_outcome(true, Some(0), false), WindowsJobVerify::ConfirmedEmpty);
        //    Active job (`Some(2)`) -> StillActive (retains record & fails closed).
        assert_eq!(classify_windows_startup_reaped_outcome(true, Some(2), true), WindowsJobVerify::StillActive);
        //    `None` job WITHOUT confirmed dead owner host (same-host query failure or live/unknown
        //    owner host) -> MUST fail closed and retain uncertain record!
        assert!(matches!(
            classify_windows_startup_reaped_outcome(true, None, false),
            WindowsJobVerify::FailedClosed(_)
        ));
        //    `None` job WITH confirmed dead owner host (Windows kernel closed KILL_ON_JOB_CLOSE
        //    handle on host death) -> ConfirmedEmpty.
        assert_eq!(classify_windows_startup_reaped_outcome(true, None, true), WindowsJobVerify::ConfirmedEmpty);

        // 3. Branch-level regression covering BOTH `LiveProcessProbe::Reaped` AND
        //    `LiveProcessProbe::Reused` through the shared `verify_windows_exited_record_with`
        //    helper: a same-boot record with `started_at`, no `owner_host`, and `None` job count
        //    MUST fail closed (and never signal any replacement process!) on BOTH branches!
        let rec_no_owner = OwnedDesktopProcessRecord {
            release_pending: false,
            record_id: "dw-win-exited".into(),
            pid: 4242,
            pgid: 4242,
            start_unique: Some(111),
            start_version: Some(222),
            boot_id: Some("boot-win".into()),
            executable_path: PathBuf::from("/opt/agent-desktop.exe"),
            resolved_exe_path: None,
            started_at: Some("133700000000000000".into()),
            host_id: "host-win".into(),
            owner_host: None,
            state_dir: PathBuf::from("/tmp/state/lease-1"),
            ad_home: None,
            created_at_ms: 1_000,
        };
        let rec_with_owner = OwnedDesktopProcessRecord {
            release_pending: false,
            owner_host: Some(OwnerHostIdentity { pid: 9001, start_unique: 333, start_version: 444 }),
            ..rec_no_owner.clone()
        };

        for probe in [LiveProcessProbe::Reaped, LiveProcessProbe::Reused] {
            let is_exited_branch = matches!(probe, LiveProcessProbe::Reaped | LiveProcessProbe::Reused);
            assert!(is_exited_branch);
            let mut forgot = false;
            // Same-boot record with `started_at`, no `owner_host`, and `None` Job count -> MUST fail closed!
            let err = verify_windows_exited_record_with(
                &rec_no_owner,
                std::process::id(),
                |_| None,
                |_| LiveProcessProbe::Reaped,
                |_| forgot = true,
            )
            .unwrap_err();
            assert!(err.contains("failed closed"), "probe {probe:?} must fail closed: {err}");
            assert!(!forgot);

            // Same host (`current_host_pid == owner.pid`) with `None` Job count -> MUST fail closed!
            let same_host_err = verify_windows_exited_record_with(
                &rec_with_owner,
                9001,
                |_| None,
                |_| LiveProcessProbe::Reaped,
                |_| forgot = true,
            )
            .unwrap_err();
            assert!(same_host_err.contains("failed closed"), "same-host None job must fail closed: {same_host_err}");
            assert!(!forgot);

            // Live owner host (`owner.pid != current`) with `None` Job count -> MUST fail closed!
            let live_owner_err = verify_windows_exited_record_with(
                &rec_with_owner,
                7777,
                |_| None,
                |_| LiveProcessProbe::Unreadable("still live".into()),
                |_| forgot = true,
            )
            .unwrap_err();
            assert!(live_owner_err.contains("failed closed"), "live owner host must fail closed: {live_owner_err}");
            assert!(!forgot);

            // Dead prior owner host (`Reaped` or `Reused`, `pid != current`) -> ConfirmedEmpty!
            for owner_probe in [LiveProcessProbe::Reaped, LiveProcessProbe::Reused] {
                let mut forgot_ok = false;
                verify_windows_exited_record_with(
                    &rec_with_owner,
                    7777,
                    |_| None,
                    |_| owner_probe,
                    |_| forgot_ok = true,
                )
                .expect("dead prior owner host proves kernel closed KILL_ON_JOB_CLOSE handle");
                assert!(forgot_ok);
            }

            // Confirmed `Some(0)` Job count -> ConfirmedEmpty!
            let mut forgot_zero = false;
            verify_windows_exited_record_with(
                &rec_no_owner,
                std::process::id(),
                |_| Some(0),
                |_| LiveProcessProbe::Unreadable("unused".into()),
                |_| forgot_zero = true,
            )
            .expect("Some(0) job count proves empty");
            assert!(forgot_zero);

            // Active `Some(1)` Job count -> fails closed even if owner_host appears dead!
            let active_err = verify_windows_exited_record_with(
                &rec_with_owner,
                7777,
                |_| Some(1),
                |_| LiveProcessProbe::Reaped,
                |_| forgot = true,
            )
            .unwrap_err();
            assert!(active_err.contains("still has active processes"), "Some(1) must fail closed: {active_err}");
        }
    }

    #[test]
    fn reconcile_never_signals_unconfirmed_leaderless_linux_group_and_fails_closed() {
        let tmp = tempfile::tempdir().unwrap();
        let state_root = tmp.path().join("state");
        let ad_home = state_root.join("ad-home-stuck");
        ensure_private_dir(&ad_home).unwrap();

        record_owned_process(
            &state_root,
            &OwnedDesktopProcessRecord {
                release_pending: false,
                record_id: "dw-leaderless".into(),
                pid: 999_999,
                pgid: 999_999,
                start_unique: Some(123_456),
                start_version: Some(789),
                boot_id: cf_process::identity::boot(),
                executable_path: PathBuf::from("/usr/local/bin/agent-desktop"),
                resolved_exe_path: None,
                started_at: None,
                host_id: "host-a".into(),
                owner_host: None,
                state_dir: state_root.join("lease-5"),
                ad_home: Some(ad_home.clone()),
                created_at_ms: 1_000,
            },
        )
        .unwrap();

        let err = reconcile_owned_leftovers_with_linux_inspector(&state_root, |_, _, _, _, _| {
            cf_process::identity::LinuxRecordedLeaderState::ReapedWithUnconfirmedGroupMembers
        })
        .unwrap_err();
        assert!(err.contains("unconfirmed leaderless Linux process group"));
        assert!(ad_home.exists(), "protected ad_home must be retained while unconfirmed");
    }

    /// Critical #9/#11 regression: shared/startup recovery NEVER trusts `stateDir`+`adHome` from
    /// the manifest as the deletion boundary — foreign homes' directories and arbitrary tampered
    /// paths outside THIS host's independently trusted `local_state_root` stay completely untouched,
    /// while local tampered paths fail closed!
    #[cfg(unix)]
    #[test]
    fn reconcile_shared_manifest_leaves_foreign_dir_untouched_and_enforces_trusted_local_root() {
        let tmp = tempfile::tempdir().unwrap();
        let lock_path = tmp.path().join("shared.lock");
        let env = Env::from_pairs([(DESKTOP_LOCK_PATH_ENV, lock_path.to_string_lossy().as_ref())]);

        let local_root = tmp.path().join("home-local").join("desktop-state");
        let foreign_root = tmp.path().join("home-foreign").join("desktop-state");
        let victim_dir = tmp.path().join("victim-data");

        let local_lease = local_root.join("lease-local-1");
        let local_ad_home = local_lease.join("ad-home");
        let foreign_lease = foreign_root.join("lease-foreign-1");
        let foreign_ad_home = foreign_lease.join("ad-home");
        let victim_sub = victim_dir.join("ad-home");

        ensure_private_dir(&local_ad_home).unwrap();
        ensure_private_dir(&foreign_ad_home).unwrap();
        ensure_private_dir(&victim_sub).unwrap();
        std::fs::write(foreign_ad_home.join("keep.txt"), b"foreign-owner-data").unwrap();
        std::fs::write(victim_sub.join("precious.txt"), b"must-not-delete").unwrap();

        let shared_manifest = session_manifest_path(&lock_path);
        let dead_boot = Some("different-boot-id-from-prior-boot".to_owned());

        // Write 3 records into the shared session manifest:
        // 1. Foreign home's `ad_home` (different state_root -> MUST be left untouched!)
        // 2. Tampered arbitrary `stateDir` + `adHome` (`victim_dir` / `victim_dir/ad-home` -> MUST be left untouched!)
        // 3. THIS host's own `local_root/lease-local-1/ad-home` -> MUST be cleaned cleanly!
        for (id, sd, ad) in [
            ("dw-foreign", &foreign_lease, &foreign_ad_home),
            ("dw-victim", &victim_dir, &victim_sub),
            ("dw-local", &local_lease, &local_ad_home),
        ] {
            record_into_manifest_path(
                &shared_manifest,
                &OwnedDesktopProcessRecord {
                    release_pending: false,
                    record_id: id.into(),
                    pid: 999_991,
                    pgid: 999_991,
                    start_unique: Some(1),
                    start_version: Some(1),
                    boot_id: dead_boot.clone(),
                    executable_path: PathBuf::from("/usr/local/bin/agent-desktop"),
                    resolved_exe_path: None,
                    started_at: None,
                    host_id: "host-x".into(),
                    owner_host: None,
                    state_dir: sd.clone(),
                    ad_home: Some(ad.clone()),
                    created_at_ms: 1_000,
                },
            )
            .unwrap();
        }

        // Reconcile from THIS host (`local_root`).
        let reaped = reconcile_owned_leftovers(&env, &local_root).unwrap();
        assert_eq!(reaped, 0);
        assert!(!local_ad_home.exists(), "this host's own resolved ad_home under local_root must be removed");
        assert!(
            foreign_ad_home.join("keep.txt").is_file(),
            "foreign home's directory MUST remain completely untouched!"
        );
        assert!(
            victim_sub.join("precious.txt").is_file(),
            "arbitrary directory outside local_root MUST remain completely untouched!"
        );

        // Local manifest tampering: a non-`lease-*`/`ad-home*` dir inside `local_root` OR a path
        // outside `local_root` MUST fail closed, retain the record, and leave the dir untouched!
        let non_owned_inside = local_root.join("important-config");
        ensure_private_dir(&non_owned_inside).unwrap();
        std::fs::write(non_owned_inside.join("cfg.txt"), b"keep").unwrap();
        record_owned_process(
            &local_root,
            &OwnedDesktopProcessRecord {
                release_pending: false,
                record_id: "dw-bad-local".into(),
                pid: 999_992,
                pgid: 999_992,
                start_unique: Some(2),
                start_version: Some(1),
                boot_id: dead_boot,
                executable_path: PathBuf::from("/usr/local/bin/agent-desktop"),
                resolved_exe_path: None,
                started_at: None,
                host_id: "host-local".into(),
                owner_host: None,
                state_dir: local_root.clone(),
                ad_home: Some(non_owned_inside.clone()),
                created_at_ms: 1_000,
            },
        )
        .unwrap();
        let err = reconcile_owned_leftovers(&env, &local_root).unwrap_err();
        assert!(err.contains("non-ephemeral"), "expected boundary rejection, got: {err}");
        assert!(non_owned_inside.join("cfg.txt").is_file(), "non-owned dir inside local_root must stay untouched");
        let retained = read_manifest_strict(&local_root.join(OWNED_DESKTOP_PROCESSES_FILE)).unwrap().unwrap();
        assert_eq!(retained.records.len(), 1);
    }

    /// Critical #8 defense-in-depth regression: `spawn_desktop_worker` refuses bare relative
    /// filenames so `Command::new` can never fall back to `PATH`.
    #[test]
    fn spawn_desktop_worker_refuses_bare_relative_program() {
        let tmp = tempfile::tempdir().unwrap();
        let state_root = tmp.path().join("state");
        let state_dir = state_root.join("lease-1");
        let ad_home = state_dir.join("ad-home");

        for bad in ["sh", "my-helper", "./my-helper", "../my-helper"] {
            let err = spawn_desktop_worker(DesktopWorkerSpawn {
                program: PathBuf::from(bad),
                args: Vec::new(),
                env: Vec::new(),
                pipe_stdin: false,
                host_id: "host-a".into(),
                state_root: state_root.clone(),
                state_dir: state_dir.clone(),
                ad_home: ad_home.clone(),
                session_lock_path: None,
                spawn_gate: None,
                use_release_guard: false,
            })
            .err()
            .expect("non-absolute program must fail closed");
            assert!(matches!(err, DesktopSpawnError::PreStart { code: DesktopErrorCode::InvalidRequest, .. }));
        }
    }

    /// High #9 live Unix/macOS regression: when a recorded leader PID is already reaped
    /// (`identity::of(leader_pid)` is `None`) while a live descendant remains in `rec.pgid`,
    /// `reconcile_owned_leftovers` MUST NOT signal the unconfirmed leaderless PGID, MUST retain
    /// the record & `ad_home`, and MUST return `Err(...)` (blocking admission until empty)!
    #[cfg(unix)]
    #[test]
    fn reconcile_unix_reaped_leader_with_live_group_member_retains_record_and_fails_closed() {
        use std::os::unix::process::CommandExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let state_root = tmp.path().join("state");
        let lease_dir = state_root.join("lease-leaderless-1");
        let ad_home = lease_dir.join("ad-home");
        ensure_private_dir(&ad_home).unwrap();
        let env = isolated_env(tmp.path());

        let member_pid_file = tmp.path().join("member.pid");
        let leader_script = write_script(
            tmp.path(),
            "leader-exits-leaving-group-member.sh",
            &format!(
                r#"#!/bin/sh
/bin/sleep 60 &
MEMBER_PID=$!
printf '%s\n' "$MEMBER_PID" > '{}'
exit 0
"#,
                member_pid_file.display()
            ),
        );

        #[allow(clippy::disallowed_methods)]
        let mut cmd = std::process::Command::new(&leader_script);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        // SAFETY: `enter_private_group` runs async-signal-safe `setpgid(0, 0)`.
        unsafe {
            cmd.pre_exec(unix_sys::enter_private_group);
        }
        let mut leader = cmd.spawn().unwrap();
        let leader_pid = leader.id();

        // Wait for the leader to exit and REAP it completely while its group member stays alive!
        let status = leader.wait().unwrap();
        assert!(status.success());

        let ready_deadline = Instant::now() + Duration::from_secs(3);
        while !member_pid_file.exists() {
            assert!(Instant::now() < ready_deadline, "group member PID file never appeared");
            std::thread::sleep(Duration::from_millis(10));
        }
        let member_pid: u32 = std::fs::read_to_string(&member_pid_file).unwrap().trim().parse().unwrap();

        // Ensure cleanup even on assertion failure.
        struct KillMemberGuard(u32);
        impl Drop for KillMemberGuard {
            fn drop(&mut self) {
                if let Some(pid) = i32::try_from(self.0).ok().and_then(rustix::process::Pid::from_raw) {
                    let _ = rustix::process::kill_process(pid, rustix::process::Signal::KILL);
                }
            }
        }
        let _member_guard = KillMemberGuard(member_pid);

        assert!(cf_process::identity::of(leader_pid).is_none(), "leader PID must already be reaped");
        assert!(cf_process::identity::of(member_pid).is_some(), "group member must still be alive");
        assert!(!is_unix_group_empty(leader_pid), "process group {leader_pid} must still contain live member");

        record_owned_process(
            &state_root,
            &OwnedDesktopProcessRecord {
                release_pending: false,
                record_id: "dw-macos-leaderless".into(),
                pid: leader_pid,
                pgid: leader_pid,
                start_unique: Some(111_222),
                start_version: Some(1),
                boot_id: cf_process::identity::boot(),
                executable_path: std::fs::canonicalize(&leader_script).unwrap(),
                resolved_exe_path: resolve_expected_exe_path(&leader_script),
                started_at: None,
                host_id: "host-a".into(),
                owner_host: None,
                state_dir: lease_dir,
                ad_home: Some(ad_home.clone()),
                created_at_ms: 1_000,
            },
        )
        .unwrap();

        let err = reconcile_owned_leftovers(&env, &state_root).unwrap_err();
        assert!(
            err.contains("unconfirmed leaderless"),
            "reaped leader with live PGID member MUST fail closed; got: {err}"
        );
        assert!(
            cf_process::identity::of(member_pid).is_some(),
            "reconcile_owned_leftovers MUST NEVER signal an unconfirmed leaderless PGID!"
        );
        let retained = read_manifest_strict(&state_root.join(OWNED_DESKTOP_PROCESSES_FILE)).unwrap().unwrap();
        assert_eq!(retained.records.len(), 1, "unconfirmed leaderless record must stay retained in manifest");
        assert_eq!(retained.records[0].record_id, "dw-macos-leaderless");
        assert!(ad_home.exists(), "ad_home of retained unconfirmed record must stay intact");

        // Once the live group member exits and the PGID becomes empty, reconciliation succeeds cleanly!
        drop(_member_guard);
        let exit_deadline = Instant::now() + Duration::from_secs(3);
        while !is_unix_group_empty(leader_pid) {
            assert!(Instant::now() < exit_deadline, "killed member did not leave process group");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(reconcile_owned_leftovers(&env, &state_root).unwrap(), 0);
        let cleared = read_manifest_strict(&state_root.join(OWNED_DESKTOP_PROCESSES_FILE)).unwrap().unwrap();
        assert!(cleared.records.is_empty());
        assert!(!ad_home.exists());
    }

    /// High #9 Windows exit-check regression: `OpenProcess` succeeding after `identity::of` returns
    /// `None` MUST check `GetExitCodeProcess` explicitly (`STILL_ACTIVE` = 259 -> `Unreadable`,
    /// NEVER treated as exited!).
    #[test]
    fn windows_open_process_exit_probe_never_treats_still_active_as_exited() {
        assert!(matches!(
            classify_windows_open_probe(WindowsOpenProbe::Opened { exit_code: Some(WINDOWS_STILL_ACTIVE) }),
            LiveProcessProbe::Unreadable(_)
        ));
        assert!(matches!(
            classify_windows_open_probe(WindowsOpenProbe::Opened { exit_code: None }),
            LiveProcessProbe::Unreadable(_)
        ));
        assert_eq!(
            classify_windows_open_probe(WindowsOpenProbe::Opened { exit_code: Some(0) }),
            LiveProcessProbe::Reaped
        );
        assert_eq!(
            classify_windows_open_probe(WindowsOpenProbe::Opened { exit_code: Some(1) }),
            LiveProcessProbe::Reaped
        );
        assert_eq!(
            classify_windows_open_probe(WindowsOpenProbe::Failed { last_error: 87 }), // ERROR_INVALID_PARAMETER
            LiveProcessProbe::Reaped
        );
        assert_eq!(
            classify_windows_open_probe(WindowsOpenProbe::Failed { last_error: 1168 }), // ERROR_NOT_FOUND
            LiveProcessProbe::Reaped
        );
        assert!(matches!(
            classify_windows_open_probe(WindowsOpenProbe::Failed { last_error: 5 }), // ERROR_ACCESS_DENIED
            LiveProcessProbe::Unreadable(_)
        ));
        assert!(matches!(
            classify_windows_open_probe(WindowsOpenProbe::Failed { last_error: 1450 }),
            LiveProcessProbe::Unreadable(_)
        ));
    }

    #[cfg(unix)]
    #[test]
    fn independent_release_guard_survives_worker_sigkill_and_fails_closed_when_unconfirmed() {
        use std::os::unix::fs::PermissionsExt as _;

        let tmp = tempfile::tempdir().unwrap();
        let state_root = tmp.path().join("state");
        let state_dir = state_root.join("lease-g");
        let ad_home = state_dir.join("ad-home");
        ensure_private_dir(&ad_home).unwrap();
        let released_log = tmp.path().join("released.log");
        let armed_flag = tmp.path().join("armed.flag");
        let script = tmp.path().join("fake-guarded-helper.sh");

        let body = format!(
            r#"#!/bin/sh
if [ "${{CF4_DESKTOP_RELEASE_GUARD:-0}}" = "1" ]; then
    req_fd="$CF4_DESKTOP_GUARD_REQ_FD"
    ack_fd="$CF4_DESKTOP_GUARD_ACK_FD"
    st_fd="$CF4_DESKTOP_GUARD_STATUS_FD"
    IFS= read -r line < "/dev/fd/$req_fd"
    printf '{{"ok":true}}\n' > "/dev/fd/$ack_fd"
    while IFS= read -r _; do :; done < "/dev/fd/$req_fd"
    printf 'RELEASED:%s\n' "$line" >> "{log}"
    if [ "${{FAIL_CLEAR:-0}}" = "1" ]; then
        printf '{{"cleared":false}}\n' > "/dev/fd/$st_fd"
    else
        printf '{{"cleared":true,"released":1}}\n' > "/dev/fd/$st_fd"
    fi
    exit 0
fi
req_fd="$CF4_DESKTOP_GUARD_REQ_FD"
ack_fd="$CF4_DESKTOP_GUARD_ACK_FD"
printf '{{"cmd":"arm","kind":"mouse_left"}}\n' > "/dev/fd/$req_fd"
IFS= read -r _ack < "/dev/fd/$ack_fd"
touch "{armed}"
sleep 60
"#,
            log = released_log.display(),
            armed = armed_flag.display(),
        );
        std::fs::write(&script, body).unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();

        let mut worker = spawn_desktop_worker(DesktopWorkerSpawn {
            program: script.clone(),
            args: Vec::new(),
            env: vec![(OsString::from("PATH"), OsString::from("/usr/bin:/bin"))],
            pipe_stdin: false,
            host_id: "host-g".into(),
            state_root: state_root.clone(),
            state_dir: state_dir.clone(),
            ad_home: ad_home.clone(),
            session_lock_path: Some(tmp.path().join("test-session.lock")),
            spawn_gate: None,
            use_release_guard: true,
        })
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(3);
        while !armed_flag.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(armed_flag.exists(), "worker must arm guard before kill");

        worker.kill.kill_now();
        let _ = worker.child.wait();
        worker
            .kill
            .verify_tree_empty(Duration::from_secs(2))
            .expect("guard must survive worker SIGKILL and prove cleared");
        worker.kill.finalize_confirmed_exit(true).unwrap();

        let log_text = std::fs::read_to_string(&released_log).unwrap();
        assert!(log_text.contains("RELEASED:"), "guard must execute release after worker SIGKILL: {log_text}");

        let _ = std::fs::remove_file(&armed_flag);
        ensure_private_dir(&ad_home).unwrap();
        let mut worker2 = spawn_desktop_worker(DesktopWorkerSpawn {
            program: script,
            args: Vec::new(),
            env: vec![
                (OsString::from("PATH"), OsString::from("/usr/bin:/bin")),
                (OsString::from("FAIL_CLEAR"), OsString::from("1")),
            ],
            pipe_stdin: false,
            host_id: "host-g".into(),
            state_root: state_root.clone(),
            state_dir,
            ad_home,
            session_lock_path: Some(tmp.path().join("test-session.lock")),
            spawn_gate: None,
            use_release_guard: true,
        })
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while !armed_flag.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        worker2.kill.kill_now();
        let _ = worker2.child.wait();
        assert!(
            worker2.kill.verify_tree_empty(Duration::from_secs(2)).is_err(),
            "unconfirmed release guard must fail closed into CleanupPending"
        );
        let env = isolated_env(tmp.path());
        // The pending receipt fences an unrelated home even after the
        // emitter and guard have exited and the OS lock itself is free.
        let peer = tmp.path().join("peer-state");
        ensure_private_dir(&peer).unwrap();
        for home in [&peer, &state_root, &peer] {
            let err = reconcile_owned_leftovers(&env, home).unwrap_err();
            assert!(err.contains("input release could not be verified"), "{err}");
        }
    }
    // The same test executable plays worker and guard. No real desktop or input is needed.
    #[cfg(windows)]
    #[test]
    #[ignore = "only run by windows_guard_survives_job_termination"]
    #[allow(clippy::disallowed_methods, reason = "child process fixture reads its inherited pipe handles")]
    fn windows_guard_fixture() {
        use std::os::windows::io::FromRawHandle as _;
        let pipe = |name| {
            let raw = std::env::var(name).unwrap().parse::<usize>().unwrap();
            // SAFETY: this test process takes ownership of each inherited pipe exactly once.
            unsafe { std::fs::File::from_raw_handle(raw as _) }
        };
        let mut req = pipe(GUARD_REQ_FD_ENV);
        let mut ack = pipe(GUARD_ACK_FD_ENV);
        if std::env::var_os(RELEASE_GUARD_ENV).is_some() {
            let mut status = pipe(GUARD_STATUS_FD_ENV);
            let mut host = pipe(GUARD_HOST_FD_ENV);
            let mut byte = [0];
            req.read_exact(&mut byte).unwrap();
            assert_eq!(byte, [1]);
            ack.write_all(&[1]).unwrap();
            for pipe in [&mut host, &mut req] {
                match pipe.read(&mut byte) {
                    Ok(0) => {}
                    Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => {}
                    other => panic!("expected closed pipe, got {other:?}"),
                }
            }
            let result = std::env::var("CF4_FAKE_RELEASE_RESULT").unwrap();
            if result == "timeout" {
                std::thread::park_timeout(Duration::from_secs(10));
            } else {
                status.write_all(result.as_bytes()).unwrap();
            }
        } else {
            req.write_all(&[1]).unwrap();
            ack.read_exact(&mut [0]).unwrap();
            std::fs::write(std::env::var_os("CF4_ARMED").unwrap(), b"armed").unwrap();
            std::thread::park_timeout(Duration::from_secs(15));
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_guard_survives_job_termination() {
        const OK: &str = r#"{"cleared":true,"released":1}"#;
        for (result, kill_guard) in [
            (OK, false),
            ("[true,0]", false),
            (r#"{"cleared":false,"released":0,"reason":"foreground_inaccessible"}"#, false),
            (r#"{"cleared":false,"released":1,"reason":"post_state_unproven"}"#, false),
            (r#"{"cleared":false,"released":0}"#, false),
            (r#"{"cleared":true,"released":17}"#, false),
            ("malformed", false),
            ("timeout", false),
            (OK, true),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let armed = tmp.path().join("armed");
            let state_root = tmp.path().join("state");
            let manifest = state_root.join(OWNED_DESKTOP_PROCESSES_FILE);
            let state_dir = state_root.join("lease-g");
            let ad_home = state_dir.join("ad-home");
            ensure_private_dir(&ad_home).unwrap();
            let mut worker = spawn_desktop_worker(DesktopWorkerSpawn {
                program: std::env::current_exe().unwrap(),
                args: ["--exact", "desktop::process::tests::windows_guard_fixture", "--ignored", "--nocapture"]
                    .map(OsString::from)
                    .to_vec(),
                env: vec![
                    ("CF4_FAKE_RELEASE_RESULT".into(), result.into()),
                    ("CF4_ARMED".into(), armed.clone().into_os_string()),
                ],
                pipe_stdin: false,
                host_id: "host-g".into(),
                state_root,
                state_dir,
                ad_home,
                session_lock_path: Some(tmp.path().join("test-session.lock")),
                spawn_gate: None,
                use_release_guard: true,
            })
            .unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !armed.exists() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert!(armed.exists(), "worker must receive guard acknowledgement");
            assert!(read_manifest_strict(&manifest).unwrap().unwrap().records[0].release_pending);
            // `CREATE_NO_WINDOW` on a console binary may attach a hidden `conhost.exe` inside the
            // worker's Job Object alongside the worker itself (`1..=2` active processes).
            let active = cf_process::tree::active_job_processes(worker.kill.tree_root.as_ref().unwrap());
            assert!(matches!(active, Some(1..=2)), "expected worker (+ optional conhost) in job, got {active:?}");
            if kill_guard {
                let mut slot = worker.kill.release_guard.lock().unwrap();
                let child = &mut slot.as_mut().unwrap().child;
                child.kill().unwrap();
                child.wait().unwrap();
            }
            worker.kill.kill_now();
            worker.child.wait().unwrap();
            if result == "timeout" {
                // Positively prove the release guard survived `TerminateJobObject` outside the
                // worker's Job Object before `verify_tree_empty` times out and cleans it up.
                let mut slot = worker.kill.release_guard.lock().unwrap();
                let status = slot.as_mut().unwrap().child.try_wait().unwrap();
                assert!(status.is_none(), "guard must survive worker job termination, exited with {status:?}");
            }
            let cleared = worker.kill.verify_tree_empty(Duration::from_secs(2));
            if result == OK && !kill_guard {
                cleared.unwrap();
                worker.kill.finalize_confirmed_exit(true).unwrap();
                assert!(read_manifest_strict(&manifest).unwrap().is_none_or(|m| m.records.is_empty()));
            } else {
                assert!(cleared.is_err());
                assert!(worker.kill.finalize_confirmed_exit(true).is_err());
                assert!(read_manifest_strict(&manifest).unwrap().unwrap().records[0].release_pending);
            }
        }
    }
}
