//! OS-released physical desktop session lock (`[BCU-09]`, `eval-bcu-05`, Blocker #3).
//!
//! - **Unix (and explicit `DesktopSessionLock::at(path)` paths):** uses Rust's
//!   `std::fs::File::try_lock()` (`flock` / `LockFileEx`) inside an OS-derived private lock path
//!   independent of `TMPDIR` or `SESSIONNAME`.
//! - **Windows default session lock:** derives the session ID via `ProcessIdToSessionId` (failing
//!   closed on error — NEVER `"session-unknown"` and NEVER reading `LOCALAPPDATA` or `temp_dir`!)
//!   and uses a user-SID-DACL session-scoped kernel named mutex (`Local\ConsensFlow4-DesktopLease-s<sid>`)
//!   paired with a user-SID-DACL pagefile-backed named memory mapping
//!   (`Local\ConsensFlow4-DesktopLeaseMeta-s<sid>`), 100% immune to env vars, symlinks, and stale
//!   disk files, and automatically abandoned/cleaned by the OS if a host dies unexpectedly.

use std::fs::{File, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::Duration;

use cf_base::env::Env;
use serde::{Deserialize, Serialize};

/// Test-only environment override isolating the physical session lock path.
/// Ignored in non-test builds so production hosts always share the OS-derived lock.
pub const DESKTOP_LOCK_PATH_ENV: &str = "CF4_DESKTOP_LOCK_PATH";

/// Maximum owner metadata payload read from a contested lock file or Windows kernel mapping.
const MAX_METADATA_BYTES: u64 = 16 * 1024;

/// Size of the Windows kernel session-scoped metadata memory mapping (`Local\...Meta-s<sid>`).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const WIN_META_SHM_BYTES: usize = 16 * 1024;

/// Header magic framing JSON owner metadata inside the Windows kernel shared memory mapping.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
const WIN_META_SHM_MAGIC: &[u8; 4] = b"CF4M";

/// Maximum allowable clock/filesystem mtime skew when verifying sidecar `.owner` freshness against
/// the primary lock file's last modification time.
const MAX_SIDECAR_STALE_SKEW: Duration = Duration::from_secs(1);

/// Non-secret owner metadata written inside the OS session lock while held (`[BCU-09]`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionLockMetadata {
    pub host_id: String,
    pub boot_id: String,
    pub host_label: String,
    pub pid: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_label: Option<String>,
    pub project_slug: String,
    pub member: String,
    pub acquired_at_ms: u64,
}

/// Non-blocking observation of the physical session lock when this host does not currently hold it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionLockProbe {
    /// No live host holds the physical session lock.
    Free,
    /// Another host holds the physical session lock (`TryLockError::WouldBlock`).
    /// `None` means the lock is held but owner metadata could not be verified.
    ExternalBusy(Option<SessionLockMetadata>),
    /// Lock state could not be determined cleanly (fail closed — never assume `Idle`).
    Unknown(String),
}

/// Failure returned when acquiring the physical session lock fails.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionLockAcquireError {
    /// Another host currently holds the physical session lock.
    ExternalBusy(Option<Box<SessionLockMetadata>>),
    /// Lock file/directory could not be opened or locked cleanly.
    Io(String),
}

/// Active OS-released physical session lock guard.
///
/// Clears/truncates the owner metadata before releasing the underlying OS lock on drop. Callers
/// MUST keep this guard alive for the entire desktop lease and drop it ONLY AFTER active worker
/// cancellation/exit is confirmed.
#[derive(Debug)]
pub struct SessionLockGuard {
    inner: GuardInner,
}

#[derive(Debug)]
enum GuardInner {
    File {
        file: File,
        sidecar_meta: Option<PathBuf>,
    },
    #[cfg(windows)]
    WindowsKernel(win_kernel::WindowsKernelGuard),
}

impl SessionLockGuard {
    /// Overwrites the non-secret owner metadata JSON while holding the lock.
    pub fn update_metadata(&mut self, meta: &SessionLockMetadata) -> io::Result<()> {
        match &mut self.inner {
            GuardInner::File { file, sidecar_meta } => write_metadata_locked(file, sidecar_meta.as_deref(), meta),
            #[cfg(windows)]
            GuardInner::WindowsKernel(guard) => guard.update_metadata(meta),
        }
    }

    /// Explicitly clears metadata and releases the underlying OS lock.
    pub fn release(self) {
        drop(self);
    }
}

impl Drop for SessionLockGuard {
    fn drop(&mut self) {
        match &mut self.inner {
            GuardInner::File { file, sidecar_meta } => {
                let _ = clear_metadata_locked(file, sidecar_meta.as_deref());
                let _ = file.unlock();
            }
            #[cfg(windows)]
            GuardInner::WindowsKernel(guard) => {
                guard.release_in_place();
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum LockBackend {
    File(PathBuf),
    #[cfg(windows)]
    WindowsKernel {
        mutex_name: String,
        mapping_name: String,
        /// Logical kernel object identifier for diagnostics/equality (never opened as a disk path).
        display_path: PathBuf,
    },
    #[cfg(windows)]
    WindowsSessionUnavailable {
        reason: String,
        display_path: PathBuf,
    },
}

/// A manual launch and the owning home's process record share this random
/// identifier. No browser path, URL, arguments or process details are shared.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct ManualLaunch {
    pub(crate) record_id: String,
    pub(crate) os_boot: String,
}

/// Every marker mutation, including owner recovery, requires this session's
/// exclusive interlock. Closing the lock alone never removes the marker.
#[derive(Debug)]
pub(crate) struct SignInInterlock {
    _guard: SessionLockGuard,
    path: PathBuf,
    pending: Option<ManualLaunch>,
}

fn valid_boot_id(boot: &str) -> bool {
    if cfg!(windows) {
        boot.strip_prefix("win-boot-").is_some_and(|id| id.len() == 16 && u64::from_str_radix(id, 16).is_ok())
    } else {
        uuid::Uuid::parse_str(boot).is_ok_and(|id| !id.is_nil() && id.to_string().eq_ignore_ascii_case(boot))
    }
}

impl SignInInterlock {
    pub(crate) fn pending(&self) -> Option<&ManualLaunch> {
        self.pending.as_ref()
    }

    fn read(path: &Path) -> io::Result<Option<ManualLaunch>> {
        match std::fs::symlink_metadata(path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(e),
            Ok(meta) if meta.len() > 512 => return Err(io::Error::other("oversized sign-in marker")),
            Ok(_) => {}
        }
        let file = open_lock_file(path, false)?;
        let marker: ManualLaunch = serde_json::from_reader(file.take(513))?;
        if marker.record_id.strip_prefix("manual-").is_none_or(|id| uuid::Uuid::parse_str(id).is_err())
            || !valid_boot_id(&marker.os_boot)
        {
            return Err(io::Error::other("invalid sign-in marker"));
        }
        Ok(Some(marker))
    }

    fn sync_parent(&self) -> io::Result<()> {
        #[cfg(unix)]
        File::open(self.path.parent().ok_or_else(|| io::Error::other("invalid marker parent"))?)?.sync_all()?;
        Ok(())
    }

    /// Called only after draining any previous launch, before spawning the
    /// next one. An incomplete write is itself a fence. Never overwrite it.
    pub(crate) fn reserve(&mut self) -> io::Result<String> {
        if self.pending.is_some() {
            return Err(io::Error::other("sign-in reservation still active"));
        }
        let marker = ManualLaunch {
            record_id: format!("manual-{}", uuid::Uuid::new_v4().simple()),
            os_boot: cf_process::identity::boot()
                .filter(|id| valid_boot_id(id))
                .ok_or_else(|| io::Error::other("unknown OS boot"))?,
        };
        #[cfg(windows)]
        ensure_private_dir(self.path.parent().ok_or_else(|| io::Error::other("invalid marker parent"))?)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            opts.mode(0o600);
        }
        let mut file = opts.open(&self.path)?;
        file.write_all(&serde_json::to_vec(&marker)?)?;
        file.sync_all()?;
        self.sync_parent()?;
        let id = marker.record_id.clone();
        self.pending = Some(marker);
        Ok(id)
    }

    pub(crate) fn clear_verified(&mut self, expected: &ManualLaunch) -> io::Result<()> {
        if self.pending() != Some(expected) || Self::read(&self.path)?.as_ref() != Some(expected) {
            return Err(io::Error::other("sign-in reservation changed"));
        }
        std::fs::remove_file(&self.path)?;
        self.pending = None;
        self.sync_parent()
    }
}

/// Physical interactive desktop session lock shared across ConsensFlow homes on one machine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopSessionLock {
    backend: LockBackend,
}

impl DesktopSessionLock {
    /// Creates a session lock pinned to an explicit file path (used by tests and overrides).
    pub fn at(path: impl Into<PathBuf>) -> Self {
        Self { backend: LockBackend::File(path.into()) }
    }

    /// Resolves the physical session lock from the OS user & interactive session, completely
    /// independent of `TMPDIR`, `LOCALAPPDATA`, `TEMP`, or `SESSIONNAME`.
    ///
    /// In test builds (`#[cfg(test)]`), `CF4_DESKTOP_LOCK_PATH` may override the path for test
    /// isolation; production builds ignore environment overrides so separate ConsensFlow homes and
    /// channels always contend on the exact same OS physical session lock (`[BCU-09]`, Blocker #3).
    pub fn from_env(env: &Env) -> Self {
        #[cfg(test)]
        if let Some(override_path) = env.text(DESKTOP_LOCK_PATH_ENV).map(str::trim).filter(|s| !s.is_empty()) {
            return Self::at(override_path);
        }
        Self::default_for_env_impl(env)
    }

    /// A separate session-wide interlock covers only active desktop workers
    /// and manual sign-in, so an idle lease never prevents the owner signing in.
    /// No browser or desktop owner details cross this boundary.
    pub(crate) fn try_sign_in_interlock(mut self) -> Option<SignInInterlock> {
        let marker = self.sign_in_marker()?;
        match &mut self.backend {
            LockBackend::File(path) => path.as_mut_os_string().push(".sign-in"),
            #[cfg(windows)]
            LockBackend::WindowsKernel { mutex_name, mapping_name, .. } => {
                mutex_name.push_str("-SignIn");
                mapping_name.push_str("-SignIn");
            }
            #[cfg(windows)]
            LockBackend::WindowsSessionUnavailable { .. } => return None,
        }
        let guard = self.try_acquire(&SessionLockMetadata::default()).ok()?;
        let pending = SignInInterlock::read(&marker).ok()?;
        let mut lock = SignInInterlock { _guard: guard, path: marker, pending };
        if let Some(marker) = lock.pending().cloned() {
            if cf_process::identity::boot()
                .is_some_and(|boot| valid_boot_id(&boot) && !boot.eq_ignore_ascii_case(&marker.os_boot))
            {
                lock.clear_verified(&marker).ok()?;
            }
        }
        Some(lock)
    }

    /// Readiness is advisory. Admission always re-reads under the interlock.
    pub(crate) fn sign_in_clear(&self) -> bool {
        self.sign_in_marker().is_some_and(
            |path| matches!(std::fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound),
        )
    }

    fn sign_in_marker(&self) -> Option<PathBuf> {
        match &self.backend {
            LockBackend::File(path) => {
                let mut marker = path.as_os_str().to_os_string();
                marker.push(".sign-in.pending");
                Some(marker.into())
            }
            #[cfg(windows)]
            LockBackend::WindowsKernel { mutex_name, .. } => {
                // Resolve the current user's local application data via the
                // shell, independent of TEMP, LOCALAPPDATA and the CF4 home.
                use std::os::windows::ffi::OsStringExt as _;
                #[link(name = "shell32")]
                unsafe extern "system" {
                    fn SHGetFolderPathW(hwnd: isize, folder: i32, token: isize, flags: u32, path: *mut u16) -> i32;
                }
                let mut path = [0u16; 260];
                // SAFETY: the OS writes at most MAX_PATH units into this buffer.
                if unsafe { SHGetFolderPathW(0, 0x001c, 0, 0, path.as_mut_ptr()) } != 0 {
                    return None;
                }
                let len = path.iter().position(|c| *c == 0)?;
                let dir = PathBuf::from(std::ffi::OsString::from_wide(&path[..len])).join("ConsensFlow4");
                Some(dir.join(format!("{}.sign-in.pending", mutex_name.strip_prefix("Local\\")?)))
            }
            #[cfg(windows)]
            LockBackend::WindowsSessionUnavailable { .. } => None,
        }
    }

    /// Resolves the production OS-derived default lock directly (ignoring test overrides).
    #[cfg(test)]
    pub(crate) fn default_for_env(env: &Env) -> Self {
        Self::default_for_env_impl(env)
    }

    fn default_for_env_impl(env: &Env) -> Self {
        #[cfg(unix)]
        {
            Self { backend: LockBackend::File(default_unix_lock_path(env)) }
        }
        #[cfg(windows)]
        {
            let _ = env;
            Self { backend: win_kernel::default_windows_lock_backend() }
        }
    }

    /// Returns the lock path (or logical Windows kernel object name for diagnostics/equality).
    pub fn path(&self) -> &Path {
        match &self.backend {
            LockBackend::File(path) => path.as_path(),
            #[cfg(windows)]
            LockBackend::WindowsKernel { display_path, .. }
            | LockBackend::WindowsSessionUnavailable { display_path, .. } => display_path.as_path(),
        }
    }

    /// Returns the filesystem lock path when backed by a disk lock file (`None` for Windows kernel
    /// namespace locks so callers never create sibling files relative to `Local\...`).
    pub(crate) fn file_path(&self) -> Option<&Path> {
        match &self.backend {
            LockBackend::File(path) => Some(path.as_path()),
            #[cfg(windows)]
            LockBackend::WindowsKernel { .. } | LockBackend::WindowsSessionUnavailable { .. } => None,
        }
    }

    /// Attempts to exclusively acquire the OS session lock without blocking.
    ///
    /// On success, writes non-secret owner `meta` JSON while holding the lock and returns the
    /// guard. On contention, reads verifiable owner metadata (if readable) and returns
    /// [`SessionLockAcquireError::ExternalBusy`].
    pub fn try_acquire(&self, meta: &SessionLockMetadata) -> Result<SessionLockGuard, SessionLockAcquireError> {
        match &self.backend {
            LockBackend::File(path) => try_acquire_file(path, meta),
            #[cfg(windows)]
            LockBackend::WindowsKernel { mutex_name, mapping_name, .. } => {
                win_kernel::try_acquire(mutex_name, mapping_name, meta)
                    .map(|g| SessionLockGuard { inner: GuardInner::WindowsKernel(g) })
            }
            #[cfg(windows)]
            LockBackend::WindowsSessionUnavailable { reason, .. } => Err(SessionLockAcquireError::Io(reason.clone())),
        }
    }

    /// Probes whether another host currently holds the OS session lock without creating lock
    /// files or kernel objects when absent. Fails closed (`Unknown`) on unexpected errors.
    pub fn probe(&self) -> SessionLockProbe {
        match &self.backend {
            LockBackend::File(path) => probe_file(path),
            #[cfg(windows)]
            LockBackend::WindowsKernel { mutex_name, mapping_name, .. } => win_kernel::probe(mutex_name, mapping_name),
            #[cfg(windows)]
            LockBackend::WindowsSessionUnavailable { reason, .. } => SessionLockProbe::Unknown(reason.clone()),
        }
    }
}

fn try_acquire_file(path: &Path, meta: &SessionLockMetadata) -> Result<SessionLockGuard, SessionLockAcquireError> {
    if let Some(parent) = path.parent() {
        ensure_private_dir(parent).map_err(|e| SessionLockAcquireError::Io(e.to_string()))?;
    }
    let mut file = open_lock_file(path, true).map_err(|e| SessionLockAcquireError::Io(e.to_string()))?;
    match file.try_lock() {
        Ok(()) => {
            let sidecar = sidecar_meta_path(path);
            if let Err(err) = write_metadata_locked(&mut file, sidecar.as_deref(), meta) {
                let _ = clear_metadata_locked(&mut file, sidecar.as_deref());
                let _ = file.unlock();
                return Err(SessionLockAcquireError::Io(err.to_string()));
            }
            Ok(SessionLockGuard { inner: GuardInner::File { file, sidecar_meta: sidecar } })
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let owner = read_contested_metadata(&mut file, sidecar_meta_path(path).as_deref());
            Err(SessionLockAcquireError::ExternalBusy(owner.map(Box::new)))
        }
        Err(std::fs::TryLockError::Error(err)) => Err(SessionLockAcquireError::Io(err.to_string())),
    }
}

fn probe_file(path: &Path) -> SessionLockProbe {
    let mut file = match open_lock_file(path, false) {
        Ok(file) => file,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return SessionLockProbe::Free,
        Err(err) => return SessionLockProbe::Unknown(err.to_string()),
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            SessionLockProbe::Free
        }
        Err(std::fs::TryLockError::WouldBlock) => {
            let owner = read_contested_metadata(&mut file, sidecar_meta_path(path).as_deref());
            SessionLockProbe::ExternalBusy(owner)
        }
        Err(std::fs::TryLockError::Error(err)) => SessionLockProbe::Unknown(err.to_string()),
    }
}

/// On Windows, `LockFileEx` locks are mandatory and prevent other handles from reading bytes out
/// of the locked file; mirroring metadata into a sibling `.owner` file lets competing hosts read
/// verifiable owner metadata cleanly while keeping `try_lock()` authoritative.
fn sidecar_meta_path(lock_path: &Path) -> Option<PathBuf> {
    if cfg!(windows) {
        let mut os = lock_path.as_os_str().to_os_string();
        os.push(".owner");
        Some(PathBuf::from(os))
    } else {
        None
    }
}

#[cfg(unix)]
fn default_unix_lock_path(env: &Env) -> PathBuf {
    let euid = rustix::process::geteuid().as_raw();
    let base_dir = if cfg!(target_os = "macos") {
        PathBuf::from(format!("/private/tmp/cf4-desktop-locks-{euid}"))
    } else {
        PathBuf::from(format!("/tmp/cf4-desktop-locks-{euid}"))
    };
    let session_key = unix_session_key(env, euid);
    base_dir.join(format!("{session_key}.lock"))
}

#[cfg(unix)]
fn unix_session_key(env: &Env, euid: u32) -> String {
    if cfg!(target_os = "macos") {
        // On macOS, one user UID maps to one physical Aqua GUI session; never vary by TMPDIR or
        // arbitrary environment variables like CF4_RUN_MODE.
        return format!("macos-aqua-{euid}");
    }
    linux_session_key(env)
}

#[cfg_attr(not(any(all(unix, not(target_os = "macos")), test)), allow(dead_code))]
fn linux_session_key(env: &Env) -> String {
    if let Some(wayland) = env.text("WAYLAND_DISPLAY").map(normalize_wayland_display).filter(|s| !s.is_empty()) {
        return format!("wayland-{wayland}");
    }
    if let Some(display) = env.text("DISPLAY").map(normalize_x11_display).filter(|s| !s.is_empty()) {
        return format!("x11-{display}");
    }
    if let Some(session_id) = env.text("XDG_SESSION_ID").map(sanitize_key).filter(|s| !s.is_empty()) {
        return format!("session-{session_id}");
    }
    "default".to_owned()
}

#[cfg_attr(not(any(all(unix, not(target_os = "macos")), test)), allow(dead_code))]
fn normalize_wayland_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let name = Path::new(trimmed).file_name().and_then(|n| n.to_str()).unwrap_or(trimmed);
    sanitize_key(name)
}

#[cfg_attr(not(any(all(unix, not(target_os = "macos")), test)), allow(dead_code))]
fn normalize_x11_display(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let without_proto = trimmed.strip_prefix("unix:").unwrap_or(trimmed);
    // Normalize `:0.0` -> `:0` so clients with and without default screen suffix share the lock.
    let normalized = match without_proto.rsplit_once(':') {
        Some((host, display_screen)) => {
            let display_only = display_screen.split('.').next().unwrap_or(display_screen);
            format!("{host}:{display_only}")
        }
        None => without_proto.to_owned(),
    };
    sanitize_key(&normalized)
}

/// Builds the Windows session-scoped kernel object names strictly from the OS session ID,
/// failing closed whenever `ProcessIdToSessionId` fails (NEVER falling back to `"session-unknown"`,
/// `LOCALAPPDATA`, or `temp_dir` — `[BCU-09]`, Blocker #3).
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn windows_kernel_object_names(session_id: Result<u32, String>) -> Result<(String, String), String> {
    let sid = session_id?;
    Ok((format!("Local\\ConsensFlow4-DesktopLease-s{sid}"), format!("Local\\ConsensFlow4-DesktopLeaseMeta-s{sid}")))
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowsMutexWait {
    Acquired,
    Contested,
    Failed(u32),
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn classify_windows_mutex_wait(wait_result: u32) -> WindowsMutexWait {
    const WAIT_OBJECT_0: u32 = 0;
    const WAIT_ABANDONED: u32 = 0x0000_0080;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    match wait_result {
        WAIT_OBJECT_0 | WAIT_ABANDONED => WindowsMutexWait::Acquired,
        WAIT_TIMEOUT => WindowsMutexWait::Contested,
        other => WindowsMutexWait::Failed(other),
    }
}

/// Frames `SessionLockMetadata` into a fixed-cap buffer for the Windows kernel shared memory
/// mapping (`Local\ConsensFlow4-DesktopLeaseMeta-s<sid>`): `[b"CF4M", len_le: u32, json_bytes...]`.
#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn encode_shm_metadata(meta: &SessionLockMetadata) -> io::Result<Vec<u8>> {
    let json = serde_json::to_vec(meta)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("encode session lock metadata: {e}")))?;
    let max_payload = WIN_META_SHM_BYTES.saturating_sub(8);
    if json.len() > max_payload {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("session lock metadata ({} bytes) exceeds {max_payload}-byte kernel mapping", json.len()),
        ));
    }
    let Ok(len_u32) = u32::try_from(json.len()) else {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "session lock metadata length overflow"));
    };
    let mut out = Vec::with_capacity(8 + json.len());
    out.extend_from_slice(WIN_META_SHM_MAGIC);
    out.extend_from_slice(&len_u32.to_le_bytes());
    out.extend_from_slice(&json);
    Ok(out)
}

#[cfg_attr(not(any(windows, test)), allow(dead_code))]
pub(crate) fn decode_shm_metadata(buf: &[u8]) -> Option<SessionLockMetadata> {
    if buf.len() < 8 || &buf[..4] != WIN_META_SHM_MAGIC {
        return None;
    }
    let len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]) as usize;
    if len == 0 || 8usize.checked_add(len).is_none_or(|end| end > buf.len()) {
        return None;
    }
    parse_metadata_bytes(&buf[8..8 + len])
}

#[cfg(windows)]
pub(crate) use win_kernel::current_user_sid_string;

#[cfg(windows)]
mod win_kernel {
    use std::ffi::c_void;
    use std::io;
    use std::path::PathBuf;
    use std::ptr;
    use std::sync::mpsc;

    use windows_sys::Win32::Foundation::{
        CloseHandle, GetLastError, LocalFree, ERROR_FILE_NOT_FOUND, HANDLE, INVALID_HANDLE_VALUE,
    };
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
    };
    use windows_sys::Win32::Security::{
        GetTokenInformation, TokenUser, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER,
    };
    use windows_sys::Win32::System::Memory::{
        CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS, FILE_MAP_READ,
        MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
    };
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::{
        CreateMutexW, GetCurrentProcess, GetCurrentProcessId, OpenMutexW, OpenProcessToken, ReleaseMutex,
        WaitForSingleObject, MUTEX_MODIFY_STATE,
    };

    use super::{
        classify_windows_mutex_wait, decode_shm_metadata, encode_shm_metadata, windows_kernel_object_names,
        LockBackend, SessionLockAcquireError, SessionLockMetadata, SessionLockProbe, WindowsMutexWait,
        WIN_META_SHM_BYTES,
    };

    const WIN_SYNCHRONIZE: u32 = 0x0010_0000;

    fn encode_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    struct OwnedHandle(HANDLE);

    impl OwnedHandle {
        fn new(raw: HANDLE) -> Option<Self> {
            if raw.is_null() || raw == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(raw))
            }
        }
    }

    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                // SAFETY: owned kernel handle closed once.
                unsafe { CloseHandle(self.0) };
            }
        }
    }

    struct OwnedSecurityDescriptor {
        sd: PSECURITY_DESCRIPTOR,
    }

    impl Drop for OwnedSecurityDescriptor {
        fn drop(&mut self) {
            if !self.sd.is_null() {
                // SAFETY: `sd` was allocated by `ConvertStringSecurityDescriptorToSecurityDescriptorW`.
                unsafe {
                    let _ = LocalFree(self.sd);
                }
            }
        }
    }

    struct MappedView {
        addr: MEMORY_MAPPED_VIEW_ADDRESS,
    }

    impl MappedView {
        fn map(mapping: HANDLE, access: u32) -> io::Result<Self> {
            // SAFETY: `mapping` is a valid open section handle and size matches creation size.
            let addr = unsafe { MapViewOfFile(mapping, access, 0, 0, WIN_META_SHM_BYTES) };
            if addr.Value.is_null() {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { addr })
        }

        fn as_slice(&self) -> &[u8] {
            // SAFETY: view is mapped read-accessible for `WIN_META_SHM_BYTES`.
            unsafe { std::slice::from_raw_parts(self.addr.Value.cast::<u8>(), WIN_META_SHM_BYTES) }
        }

        fn as_mut_slice(&mut self) -> &mut [u8] {
            // SAFETY: view was mapped with `FILE_MAP_ALL_ACCESS` for `WIN_META_SHM_BYTES`.
            unsafe { std::slice::from_raw_parts_mut(self.addr.Value.cast::<u8>(), WIN_META_SHM_BYTES) }
        }
    }

    impl Drop for MappedView {
        fn drop(&mut self) {
            if !self.addr.Value.is_null() {
                // SAFETY: `self.addr` was returned by `MapViewOfFile` and is unmapped once.
                unsafe {
                    let _ = UnmapViewOfFile(self.addr);
                }
            }
        }
    }

    pub(crate) fn current_user_sid_string() -> io::Result<String> {
        let mut raw_token: HANDLE = ptr::null_mut();
        // SAFETY: queries current process token with `TOKEN_QUERY`; closed via `OwnedHandle`.
        if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_token) } == 0 {
            return Err(io::Error::last_os_error());
        }
        let token =
            OwnedHandle::new(raw_token).ok_or_else(|| io::Error::other("OpenProcessToken returned invalid handle"))?;

        let mut needed: u32 = 0;
        // SAFETY: size query passing null buffer writes required byte length into `needed`.
        unsafe {
            let _ = GetTokenInformation(token.0, TokenUser, ptr::null_mut(), 0, &mut needed);
        }
        if needed == 0 {
            return Err(io::Error::last_os_error());
        }
        // 8-byte aligned buffer so casting to `TOKEN_USER` satisfies alignment on 64-bit Windows.
        let words = (needed as usize).div_ceil(std::mem::size_of::<u64>());
        let mut buf = vec![0u64; words];
        let buf_bytes = u32::try_from(buf.len() * std::mem::size_of::<u64>())
            .map_err(|_| io::Error::other("token user buffer length overflow"))?;
        // SAFETY: `buf` is aligned and writable for `buf_bytes`.
        if unsafe { GetTokenInformation(token.0, TokenUser, buf.as_mut_ptr().cast::<c_void>(), buf_bytes, &mut needed) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `GetTokenInformation(TokenUser)` populated `TOKEN_USER` at start of `buf`.
        let user_sid = unsafe { (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid };
        if user_sid.is_null() {
            return Err(io::Error::other("current process token had null user SID"));
        }

        let mut wide_sid: *mut u16 = ptr::null_mut();
        // SAFETY: converts valid `PSID` into LocalAlloc UTF-16 string freed below via `LocalFree`.
        if unsafe { ConvertSidToStringSidW(user_sid, &mut wide_sid) } == 0 || wide_sid.is_null() {
            return Err(io::Error::last_os_error());
        }
        let sid_str = {
            let mut len = 0usize;
            // SAFETY: `wide_sid` is NUL-terminated UTF-16 allocated by Windows.
            unsafe {
                while *wide_sid.add(len) != 0 {
                    len += 1;
                }
                let slice = std::slice::from_raw_parts(wide_sid, len);
                String::from_utf16_lossy(slice)
            }
        };
        // SAFETY: `wide_sid` was allocated by `ConvertSidToStringSidW`.
        unsafe {
            let _ = LocalFree(wide_sid.cast::<c_void>());
        }
        if sid_str.is_empty() {
            return Err(io::Error::other("empty user SID string"));
        }
        Ok(sid_str)
    }

    fn build_user_sid_security_descriptor() -> io::Result<OwnedSecurityDescriptor> {
        let user_sid = current_user_sid_string()?;
        // Protected DACL: Generic All strictly for current user's explicit SID, SYSTEM, and
        // Built-in Administrators — denies all other local users on shared Windows hosts.
        let sddl = encode_wide_nul(&format!("D:P(A;;GA;;;{user_sid})(A;;GA;;;SY)(A;;GA;;;BA)"));
        let mut sd: PSECURITY_DESCRIPTOR = ptr::null_mut();
        // SAFETY: NUL-terminated SDDL string; returned `sd` is owned by `OwnedSecurityDescriptor`.
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                ptr::null_mut(),
            )
        };
        if ok == 0 || sd.is_null() {
            return Err(io::Error::last_os_error());
        }
        Ok(OwnedSecurityDescriptor { sd })
    }

    pub(super) fn default_windows_lock_backend() -> LockBackend {
        let mut session_id = 0u32;
        // SAFETY: plain Win32 query writing into a stack-allocated u32 for the current process.
        let ok = unsafe { ProcessIdToSessionId(GetCurrentProcessId(), &mut session_id) };
        let res = if ok != 0 {
            Ok(session_id)
        } else {
            Err(format!("ProcessIdToSessionId failed: {}", io::Error::last_os_error()))
        };
        match windows_kernel_object_names(res) {
            Ok((mutex_name, mapping_name)) => {
                LockBackend::WindowsKernel { display_path: PathBuf::from(&mutex_name), mutex_name, mapping_name }
            }
            Err(reason) => LockBackend::WindowsSessionUnavailable { reason, display_path: PathBuf::new() },
        }
    }

    fn write_shm_view(view: &mut MappedView, meta: &SessionLockMetadata) -> io::Result<()> {
        let encoded = encode_shm_metadata(meta)?;
        let dst = view.as_mut_slice();
        dst.fill(0);
        dst[..encoded.len()].copy_from_slice(&encoded);
        Ok(())
    }

    fn clear_shm_view(view: &mut MappedView) {
        view.as_mut_slice().fill(0);
    }

    fn read_contested_shm_metadata(mapping_name: &str) -> Option<SessionLockMetadata> {
        let wide_name = encode_wide_nul(mapping_name);
        // SAFETY: read-only open of session-scoped named file mapping; closed via `OwnedHandle`.
        let raw = unsafe { OpenFileMappingW(FILE_MAP_READ, 0, wide_name.as_ptr()) };
        let mapping = OwnedHandle::new(raw)?;
        let view = MappedView::map(mapping.0, FILE_MAP_READ).ok()?;
        let parsed = decode_shm_metadata(view.as_slice())?;
        // Verify claimed owner PID is alive so a crashed host's stale mapping cannot mislead.
        if parsed.pid == 0 || cf_process::identity::of(parsed.pid).is_none() {
            return None;
        }
        Some(parsed)
    }

    enum WinLockCmd {
        Update(SessionLockMetadata, mpsc::Sender<io::Result<()>>),
        Release,
    }

    /// Dedicated owner-thread guard ensuring Win32 Mutex thread affinity is strictly preserved
    /// across Tokio worker threads (`ReleaseMutex` always runs on the exact thread that waited on
    /// the mutex, and same-process competing `DesktopSessionLock` instances genuinely contend with
    /// `WAIT_TIMEOUT` instead of succeeding recursively).
    #[derive(Debug)]
    pub(super) struct WindowsKernelGuard {
        cmd_tx: Option<mpsc::Sender<WinLockCmd>>,
        owner_thread: Option<std::thread::JoinHandle<()>>,
    }

    impl WindowsKernelGuard {
        pub(super) fn update_metadata(&mut self, meta: &SessionLockMetadata) -> io::Result<()> {
            let Some(tx) = self.cmd_tx.as_ref() else {
                return Err(io::Error::other("Windows desktop session lock already released"));
            };
            let (reply_tx, reply_rx) = mpsc::channel();
            tx.send(WinLockCmd::Update(meta.clone(), reply_tx))
                .map_err(|_| io::Error::other("Windows desktop session lock owner thread exited"))?;
            reply_rx.recv().map_err(|_| io::Error::other("Windows desktop session lock owner thread dropped reply"))?
        }

        pub(super) fn release_in_place(&mut self) {
            if let Some(tx) = self.cmd_tx.take() {
                let _ = tx.send(WinLockCmd::Release);
            }
            if let Some(handle) = self.owner_thread.take() {
                let _ = handle.join();
            }
        }
    }

    pub(super) fn try_acquire(
        mutex_name: &str,
        mapping_name: &str,
        meta: &SessionLockMetadata,
    ) -> Result<WindowsKernelGuard, SessionLockAcquireError> {
        let mutex_name_owned = mutex_name.to_owned();
        let mapping_name_owned = mapping_name.to_owned();
        let initial_meta = meta.clone();

        let (init_tx, init_rx) = mpsc::channel::<Result<(), SessionLockAcquireError>>();
        let (cmd_tx, cmd_rx) = mpsc::channel::<WinLockCmd>();

        let thread = std::thread::Builder::new()
            .name("cf4-win-session-lock".to_owned())
            .spawn(move || {
                let sd = match build_user_sid_security_descriptor() {
                    Ok(sd) => sd,
                    Err(e) => {
                        let _ = init_tx.send(Err(SessionLockAcquireError::Io(format!(
                            "failed to construct user-SID DACL for Windows session lock: {e}"
                        ))));
                        return;
                    }
                };
                let sa = SECURITY_ATTRIBUTES {
                    nLength: u32::try_from(std::mem::size_of::<SECURITY_ATTRIBUTES>()).unwrap_or(0),
                    lpSecurityDescriptor: sd.sd,
                    bInheritHandle: 0,
                };
                let wide_mutex = encode_wide_nul(&mutex_name_owned);
                // SAFETY: `sa` and `sd` remain valid during `CreateMutexW`; `bInitialOwner = 0` so
                // ownership is acquired exclusively via `WaitForSingleObject(0)` below.
                let raw_mutex = unsafe { CreateMutexW(&sa, 0, wide_mutex.as_ptr()) };
                let Some(mutex) = OwnedHandle::new(raw_mutex) else {
                    let _ = init_tx.send(Err(SessionLockAcquireError::Io(format!(
                        "CreateMutexW({mutex_name_owned}) failed: {}",
                        io::Error::last_os_error()
                    ))));
                    return;
                };

                // SAFETY: `mutex.0` is a valid mutex handle; 0 ms non-blocking try-lock.
                let wait = unsafe { WaitForSingleObject(mutex.0, 0) };
                match classify_windows_mutex_wait(wait) {
                    WindowsMutexWait::Acquired => {}
                    WindowsMutexWait::Contested => {
                        drop(mutex);
                        let owner = read_contested_shm_metadata(&mapping_name_owned);
                        let _ = init_tx.send(Err(SessionLockAcquireError::ExternalBusy(owner.map(Box::new))));
                        return;
                    }
                    WindowsMutexWait::Failed(code) => {
                        drop(mutex);
                        let _ = init_tx.send(Err(SessionLockAcquireError::Io(format!(
                            "WaitForSingleObject({mutex_name_owned}) failed with {code}: {}",
                            io::Error::last_os_error()
                        ))));
                        return;
                    }
                }

                // We now exclusively own `mutex` on this thread. Create/open the paired
                // session-scoped pagefile-backed file mapping with the same user-SID DACL!
                let wide_mapping = encode_wide_nul(&mapping_name_owned);
                let shm_size = u32::try_from(WIN_META_SHM_BYTES).unwrap_or(16 * 1024);
                // SAFETY: `INVALID_HANDLE_VALUE` creates a kernel pagefile-backed mapping in `Local\`.
                let raw_mapping = unsafe {
                    CreateFileMappingW(INVALID_HANDLE_VALUE, &sa, PAGE_READWRITE, 0, shm_size, wide_mapping.as_ptr())
                };
                let Some(mapping) = OwnedHandle::new(raw_mapping) else {
                    let err = io::Error::last_os_error();
                    // SAFETY: this thread owns `mutex.0`.
                    unsafe {
                        let _ = ReleaseMutex(mutex.0);
                    }
                    let _ = init_tx.send(Err(SessionLockAcquireError::Io(format!(
                        "CreateFileMappingW({mapping_name_owned}) failed: {err}"
                    ))));
                    return;
                };

                let mut view = match MappedView::map(mapping.0, FILE_MAP_ALL_ACCESS) {
                    Ok(v) => v,
                    Err(err) => {
                        drop(mapping);
                        // SAFETY: this thread owns `mutex.0`.
                        unsafe {
                            let _ = ReleaseMutex(mutex.0);
                        }
                        let _ = init_tx.send(Err(SessionLockAcquireError::Io(format!(
                            "MapViewOfFile({mapping_name_owned}) failed: {err}"
                        ))));
                        return;
                    }
                };

                if let Err(err) = write_shm_view(&mut view, &initial_meta) {
                    clear_shm_view(&mut view);
                    drop(view);
                    drop(mapping);
                    // SAFETY: this thread owns `mutex.0`.
                    unsafe {
                        let _ = ReleaseMutex(mutex.0);
                    }
                    let _ = init_tx.send(Err(SessionLockAcquireError::Io(err.to_string())));
                    return;
                }

                let _ = init_tx.send(Ok(()));

                while let Ok(cmd) = cmd_rx.recv() {
                    match cmd {
                        WinLockCmd::Update(new_meta, reply_tx) => {
                            let res = write_shm_view(&mut view, &new_meta);
                            let _ = reply_tx.send(res);
                        }
                        WinLockCmd::Release => break,
                    }
                }

                // Clear metadata BEFORE releasing the kernel mutex on the exact owning thread.
                clear_shm_view(&mut view);
                drop(view);
                drop(mapping);
                // SAFETY: this exact thread acquired `mutex.0` via `WaitForSingleObject`.
                unsafe {
                    let _ = ReleaseMutex(mutex.0);
                }
                drop(mutex);
            })
            .map_err(|e| SessionLockAcquireError::Io(format!("spawn Windows session lock thread: {e}")))?;

        match init_rx.recv() {
            Ok(Ok(())) => Ok(WindowsKernelGuard { cmd_tx: Some(cmd_tx), owner_thread: Some(thread) }),
            Ok(Err(err)) => {
                let _ = thread.join();
                Err(err)
            }
            Err(_) => {
                let _ = thread.join();
                Err(SessionLockAcquireError::Io("Windows session lock thread exited prematurely".to_owned()))
            }
        }
    }

    pub(super) fn probe(mutex_name: &str, mapping_name: &str) -> SessionLockProbe {
        let wide_mutex = encode_wide_nul(mutex_name);
        // SAFETY: opens existing session-scoped named mutex without creating it when absent.
        let raw_mutex = unsafe { OpenMutexW(WIN_SYNCHRONIZE | MUTEX_MODIFY_STATE, 0, wide_mutex.as_ptr()) };
        let Some(mutex) = OwnedHandle::new(raw_mutex) else {
            // SAFETY: reads thread-local error from `OpenMutexW` immediately above.
            let err = unsafe { GetLastError() };
            if err == ERROR_FILE_NOT_FOUND {
                return SessionLockProbe::Free;
            }
            return SessionLockProbe::Unknown(format!("OpenMutexW({mutex_name}) failed with Win32 error {err}"));
        };

        // SAFETY: non-blocking probe on valid mutex handle owned by a different thread if held.
        let wait = unsafe { WaitForSingleObject(mutex.0, 0) };
        match classify_windows_mutex_wait(wait) {
            WindowsMutexWait::Acquired => {
                // Immediately release so probing never holds the lock.
                // SAFETY: this thread just acquired `mutex.0` above.
                unsafe {
                    let _ = ReleaseMutex(mutex.0);
                }
                SessionLockProbe::Free
            }
            WindowsMutexWait::Contested => {
                drop(mutex);
                let owner = read_contested_shm_metadata(mapping_name);
                SessionLockProbe::ExternalBusy(owner)
            }
            WindowsMutexWait::Failed(code) => SessionLockProbe::Unknown(format!(
                "WaitForSingleObject({mutex_name}) failed with {code}: {}",
                io::Error::last_os_error()
            )),
        }
    }
}

#[cfg_attr(not(any(all(unix, not(target_os = "macos")), test)), allow(dead_code))]
fn sanitize_key(raw: &str) -> String {
    raw.trim()
        .chars()
        .map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '.' | '_' | '-') { ch } else { '_' })
        .take(64)
        .collect()
}

fn is_symlink_or_reparse(meta: &std::fs::Metadata) -> bool {
    if meta.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
        if (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0 {
            return true;
        }
    }
    false
}

fn ensure_private_dir(dir: &Path) -> io::Result<()> {
    if dir.as_os_str().is_empty() {
        return Ok(());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};
        if std::fs::symlink_metadata(dir).is_err() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
        }
        let meta = std::fs::symlink_metadata(dir)?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("desktop lock directory {} is not a real directory", dir.display()),
            ));
        }
        let my_euid = rustix::process::geteuid().as_raw();
        if meta.uid() != my_euid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("desktop lock directory {} is not owned by euid {my_euid}", dir.display()),
            ));
        }
        if meta.mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
            let after = std::fs::symlink_metadata(dir)?;
            if is_symlink_or_reparse(&after) || !after.is_dir() || after.uid() != my_euid || after.mode() & 0o077 != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("desktop lock directory {} could not be locked down to 0o700", dir.display()),
                ));
            }
        }
        Ok(())
    }
    #[cfg(not(unix))]
    {
        if std::fs::symlink_metadata(dir).is_err() {
            std::fs::create_dir_all(dir)?;
        }
        let meta = std::fs::symlink_metadata(dir)?;
        if is_symlink_or_reparse(&meta) || !meta.is_dir() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("desktop lock directory {} is not a real directory", dir.display()),
            ));
        }
        Ok(())
    }
}

fn verify_regular_non_symlink_or_absent(path: &Path, label: &str) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("{label} {} must be a regular non-symlink file", path.display()),
                ));
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn open_lock_file(path: &Path, create: bool) -> io::Result<File> {
    verify_regular_non_symlink_or_absent(path, "desktop lock path")?;
    let mut opts = OpenOptions::new();
    opts.read(true).write(true).create(create).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let file = opts.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("desktop lock path {} is not a regular file", path.display()),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let link_meta = std::fs::symlink_metadata(path)?;
        if is_symlink_or_reparse(&link_meta)
            || !link_meta.is_file()
            || link_meta.dev() != meta.dev()
            || link_meta.ino() != meta.ino()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("desktop lock path {} changed or became a symlink during open", path.display()),
            ));
        }
        let my_euid = rustix::process::geteuid().as_raw();
        if meta.uid() != my_euid {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("desktop lock file {} is not owned by euid {my_euid}", path.display()),
            ));
        }
    }
    #[cfg(windows)]
    {
        let link_meta = std::fs::symlink_metadata(path)?;
        if is_symlink_or_reparse(&link_meta) || !link_meta.is_file() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("desktop lock path {} became a symlink or reparse point during open", path.display()),
            ));
        }
    }
    Ok(file)
}

fn write_metadata_locked(file: &mut File, sidecar: Option<&Path>, meta: &SessionLockMetadata) -> io::Result<()> {
    let encoded = serde_json::to_vec(meta)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("encode session lock metadata: {e}")))?;
    file.seek(SeekFrom::Start(0))?;
    file.set_len(0)?;
    file.write_all(&encoded)?;
    file.flush()?;
    if let Some(sidecar_path) = sidecar {
        write_sidecar_locked(sidecar_path, &encoded)?;
    }
    Ok(())
}

fn write_sidecar_locked(sidecar_path: &Path, encoded: &[u8]) -> io::Result<()> {
    verify_regular_non_symlink_or_absent(sidecar_path, "desktop lock sidecar")?;
    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    let mut sidecar_file = opts.open(sidecar_path)?;
    let opened_meta = sidecar_file.metadata()?;
    let link_meta = std::fs::symlink_metadata(sidecar_path)?;
    if is_symlink_or_reparse(&link_meta) || !opened_meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("desktop lock sidecar {} is not a regular file", sidecar_path.display()),
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let my_euid = rustix::process::geteuid().as_raw();
        if opened_meta.uid() != my_euid || link_meta.dev() != opened_meta.dev() || link_meta.ino() != opened_meta.ino()
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!("desktop lock sidecar {} failed ownership/identity verification", sidecar_path.display()),
            ));
        }
    }
    sidecar_file.write_all(encoded)?;
    sidecar_file.flush()
}

fn clear_metadata_locked(file: &mut File, sidecar: Option<&Path>) -> io::Result<()> {
    if let Some(sidecar_path) = sidecar {
        let _ = clear_sidecar_locked(sidecar_path);
    }
    file.seek(SeekFrom::Start(0))?;
    file.set_len(0)?;
    file.flush()
}

fn clear_sidecar_locked(sidecar_path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(sidecar_path) {
        Ok(meta) => {
            if is_symlink_or_reparse(&meta) || !meta.is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("refusing to remove non-regular or symlink sidecar {}", sidecar_path.display()),
                ));
            }
            std::fs::remove_file(sidecar_path)
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

fn read_contested_metadata(file: &mut File, sidecar: Option<&Path>) -> Option<SessionLockMetadata> {
    if file.seek(SeekFrom::Start(0)).is_ok() {
        let mut buf = Vec::new();
        if file.take(MAX_METADATA_BYTES).read_to_end(&mut buf).is_ok() {
            if let Some(parsed) = parse_metadata_bytes(&buf) {
                return Some(parsed);
            }
        }
    }
    if let Some(sidecar_path) = sidecar {
        return read_sidecar_metadata_checked(file, sidecar_path);
    }
    None
}

fn read_sidecar_metadata_checked(lock_file: &File, sidecar_path: &Path) -> Option<SessionLockMetadata> {
    let link_meta = std::fs::symlink_metadata(sidecar_path).ok()?;
    if is_symlink_or_reparse(&link_meta) || !link_meta.is_file() {
        return None;
    }
    // Verify freshness: a stale sidecar left behind before the primary lock file was last written
    // cannot describe the current holder.
    if let (Ok(lock_mtime), Ok(sidecar_mtime)) = (lock_file.metadata().and_then(|m| m.modified()), link_meta.modified())
    {
        if let Ok(age_behind_lock) = lock_mtime.duration_since(sidecar_mtime) {
            if age_behind_lock > MAX_SIDECAR_STALE_SKEW {
                return None;
            }
        }
    }
    let sidecar_file = File::open(sidecar_path).ok()?;
    let opened_meta = sidecar_file.metadata().ok()?;
    if !opened_meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        let my_euid = rustix::process::geteuid().as_raw();
        if opened_meta.uid() != my_euid || link_meta.dev() != opened_meta.dev() || link_meta.ino() != opened_meta.ino()
        {
            return None;
        }
    }
    let mut buf = Vec::new();
    sidecar_file.take(MAX_METADATA_BYTES).read_to_end(&mut buf).ok()?;
    let parsed = parse_metadata_bytes(&buf)?;
    // Verify the claimed owner process is actually alive on this machine so a crashed host's
    // sidecar cannot mislead a contested probe.
    if parsed.pid == 0 || cf_process::identity::of(parsed.pid).is_none() {
        return None;
    }
    Some(parsed)
}

fn parse_metadata_bytes(bytes: &[u8]) -> Option<SessionLockMetadata> {
    let trimmed = std::str::from_utf8(bytes).ok()?.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str(trimmed).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_meta(host_id: &str, project_slug: &str, member: &str) -> SessionLockMetadata {
        SessionLockMetadata {
            host_id: host_id.to_owned(),
            boot_id: "boot-1".to_owned(),
            host_label: "Studio".to_owned(),
            pid: std::process::id(),
            session_label: Some("Aqua".to_owned()),
            project_slug: project_slug.to_owned(),
            member: member.to_owned(),
            acquired_at_ms: 1_700_000_000_000,
        }
    }

    #[test]
    fn manual_marker_requires_matching_launch_or_verified_os_boot_change() {
        let tmp = tempfile::tempdir().unwrap();
        let lock = DesktopSessionLock::at(tmp.path().join("session.lock"));
        let path = lock.sign_in_marker().unwrap();
        let mut guard = lock.clone().try_sign_in_interlock().unwrap();
        guard.reserve().unwrap();
        let original = guard.pending().unwrap().clone();
        assert!(!lock.sign_in_clear());
        assert!(guard.reserve().is_err());
        let mut other = original.clone();
        other.record_id = format!("manual-{}", uuid::Uuid::new_v4().simple());
        std::fs::write(&path, serde_json::to_vec(&other).unwrap()).unwrap();
        assert!(guard.clear_verified(&original).is_err());
        drop(guard);
        let mut guard = lock.clone().try_sign_in_interlock().unwrap();
        assert_eq!(guard.pending(), Some(&other));
        assert!(guard.clear_verified(&original).is_err());
        drop(guard);

        // A host instance label or a partial marker can never prove reboot.
        other.os_boot = "boot-test-1".into();
        for bytes in [serde_json::to_vec(&other).unwrap(), b"{".to_vec()] {
            std::fs::write(&path, &bytes).unwrap();
            assert!(lock.clone().try_sign_in_interlock().is_none());
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
            assert!(!lock.sign_in_clear());
        }
        // Model a complete marker left over from an earlier OS boot.
        other.os_boot =
            if cfg!(windows) { "win-boot-0000000000000001".into() } else { uuid::Uuid::new_v4().to_string() };
        std::fs::write(&path, serde_json::to_vec(&other).unwrap()).unwrap();
        assert!(lock.clone().try_sign_in_interlock().unwrap().pending().is_none());
        assert!(lock.sign_in_clear());
    }

    #[test]
    fn env_override_and_default_path_resolution() {
        let tmp = tempfile::tempdir().unwrap();
        let explicit = tmp.path().join("custom.lock");
        let env = Env::from_pairs([(DESKTOP_LOCK_PATH_ENV, explicit.to_string_lossy().as_ref())]);
        let lock = DesktopSessionLock::from_env(&env);
        assert_eq!(lock.path(), explicit.as_path());

        // Separate CF homes sharing the same user session resolve to the exact same default lock.
        let home_a = Env::from_pairs([
            ("CONSENSFLOW4_HOME", "/tmp/cf-home-a"),
            ("TMPDIR", tmp.path().to_string_lossy().as_ref()),
            ("DISPLAY", ":0"),
            ("LOCALAPPDATA", tmp.path().to_string_lossy().as_ref()),
            ("SESSIONNAME", "Console"),
        ]);
        let home_b = Env::from_pairs([
            ("CONSENSFLOW4_HOME", "/tmp/cf-home-b"),
            ("TMPDIR", tmp.path().to_string_lossy().as_ref()),
            ("DISPLAY", ":0"),
            ("LOCALAPPDATA", tmp.path().to_string_lossy().as_ref()),
            ("SESSIONNAME", "Console"),
        ]);
        assert_eq!(DesktopSessionLock::from_env(&home_a).path(), DesktopSessionLock::from_env(&home_b).path());
    }

    #[test]
    fn probe_missing_file_is_free_without_creating_file() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("missing.lock");
        let lock = DesktopSessionLock::at(&path);
        assert_eq!(lock.probe(), SessionLockProbe::Free);
        assert!(!path.exists(), "probing an absent lock must not create the lock file");
    }

    #[test]
    fn exclusive_lock_reports_external_busy_with_owner_metadata_and_clears_on_release() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("desktop.lock");
        let host_a = DesktopSessionLock::at(&path);
        let host_b = DesktopSessionLock::at(&path);

        let meta_a = sample_meta("host-a", "alpha", "w1");
        let guard_a = host_a.try_acquire(&meta_a).unwrap();

        // Competing host sees ExternalBusy with verifiable metadata on both probe and acquire.
        assert_eq!(host_b.probe(), SessionLockProbe::ExternalBusy(Some(meta_a.clone())));
        assert_eq!(
            host_b.try_acquire(&sample_meta("host-b", "beta", "w2")).unwrap_err(),
            SessionLockAcquireError::ExternalBusy(Some(Box::new(meta_a)))
        );

        // Releasing clears/truncates metadata before unlocking, allowing host_b to acquire cleanly.
        guard_a.release();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "");
        assert_eq!(host_b.probe(), SessionLockProbe::Free);

        let meta_b = sample_meta("host-b", "beta", "w2");
        let guard_b = host_b.try_acquire(&meta_b).unwrap();
        assert_eq!(host_a.probe(), SessionLockProbe::ExternalBusy(Some(meta_b)));
        guard_b.release();
        assert_eq!(host_a.probe(), SessionLockProbe::Free);
    }

    #[test]
    fn unreadable_contested_metadata_reports_unknown_owner_never_idle() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("corrupt.lock");
        let mut raw = OpenOptions::new().create(true).read(true).write(true).truncate(false).open(&path).unwrap();
        raw.try_lock().unwrap();
        raw.write_all(b"not-valid-json").unwrap();
        raw.flush().unwrap();

        let lock = DesktopSessionLock::at(&path);
        assert_eq!(lock.probe(), SessionLockProbe::ExternalBusy(None));
        assert_eq!(
            lock.try_acquire(&sample_meta("host-b", "p2", "w2")).unwrap_err(),
            SessionLockAcquireError::ExternalBusy(None)
        );

        // Explicitly unlock before close so a sibling test thread mid-`fork()` before `exec()`
        // does not briefly keep the open file description's `flock` alive past `drop(raw)`.
        raw.unlock().unwrap();
        drop(raw);
        // Once released by the OS/holder, a new host overwrites stale garbage cleanly.
        assert_eq!(lock.probe(), SessionLockProbe::Free);
        let guard = lock.try_acquire(&sample_meta("host-b", "p2", "w2")).unwrap();
        guard.release();
    }

    #[cfg(unix)]
    #[test]
    fn private_permissions_enforced_and_symlinks_refused() {
        use std::os::unix::fs::{symlink, MetadataExt as _};

        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("priv");
        let path = dir.join("desktop.lock");
        let lock = DesktopSessionLock::at(&path);
        let guard = lock.try_acquire(&sample_meta("host-a", "alpha", "w1")).unwrap();
        assert_eq!(std::fs::metadata(&dir).unwrap().mode() & 0o777, 0o700);
        assert_eq!(std::fs::metadata(&path).unwrap().mode() & 0o777, 0o600);
        guard.release();

        // Symlink lock path must be refused (fail closed).
        let target = tmp.path().join("real-file");
        std::fs::write(&target, b"").unwrap();
        let link = tmp.path().join("symlink.lock");
        symlink(&target, &link).unwrap();
        let sym_lock = DesktopSessionLock::at(&link);
        assert!(matches!(sym_lock.probe(), SessionLockProbe::Unknown(_)));
        assert!(matches!(
            sym_lock.try_acquire(&sample_meta("host-a", "alpha", "w1")),
            Err(SessionLockAcquireError::Io(_))
        ));
    }

    /// Blocker #3 regression: two hosts for the same user & GUI session with DIFFERENT `TMPDIR`s,
    /// `CONSENSFLOW4_HOME`s, `SESSIONNAME`s, and `CF4_RUN_MODE`s MUST resolve to the exact same
    /// OS-derived lock path and collide on the same physical OS lock.
    #[test]
    fn different_tmpdir_and_env_vars_collide_on_same_os_lock() {
        let tmp_a = tempfile::tempdir().unwrap();
        let tmp_b = tempfile::tempdir().unwrap();
        let env_a = Env::from_pairs([
            ("CONSENSFLOW4_HOME", "/tmp/cf-home-alpha"),
            ("TMPDIR", tmp_a.path().to_string_lossy().as_ref()),
            ("XDG_RUNTIME_DIR", tmp_a.path().to_string_lossy().as_ref()),
            ("CF4_RUN_MODE", "desktop"),
            ("DISPLAY", ":0"),
            ("SESSIONNAME", "Console"),
        ]);
        let env_b = Env::from_pairs([
            ("CONSENSFLOW4_HOME", "/tmp/cf-home-beta"),
            ("TMPDIR", tmp_b.path().to_string_lossy().as_ref()),
            ("XDG_RUNTIME_DIR", tmp_b.path().to_string_lossy().as_ref()),
            ("CF4_RUN_MODE", "boot"),
            ("DISPLAY", ":0.0"),
            ("SESSIONNAME", "RDP-Tcp#9"),
        ]);

        let lock_a = DesktopSessionLock::default_for_env(&env_a);
        let lock_b = DesktopSessionLock::default_for_env(&env_b);
        assert_eq!(
            lock_a.path(),
            lock_b.path(),
            "hosts in the same user GUI session with different TMPDIR/SESSIONNAME must share one OS lock"
        );
        assert!(!lock_a.path().starts_with(tmp_a.path()), "default lock path must not depend on TMPDIR");
        assert!(!lock_b.path().starts_with(tmp_b.path()), "default lock path must not depend on TMPDIR");

        // Verify Linux display normalization directly across platforms.
        assert_eq!(linux_session_key(&env_a), linux_session_key(&env_b));
        let wl_a = Env::from_pairs([("WAYLAND_DISPLAY", "wayland-0")]);
        let wl_b = Env::from_pairs([("WAYLAND_DISPLAY", "/run/user/1000/wayland-0")]);
        assert_eq!(linux_session_key(&wl_a), linux_session_key(&wl_b));

        // Prove physical OS collision via `from_env` (no CF4_DESKTOP_LOCK_PATH set).
        let live_a = DesktopSessionLock::from_env(&env_a);
        let live_b = DesktopSessionLock::from_env(&env_b);
        assert_eq!(live_a.path(), live_b.path());
        let meta_a = sample_meta("host-tmpdir-a", "proj-a", "w1");
        let guard_a = live_a.try_acquire(&meta_a).unwrap();
        assert_eq!(live_b.probe(), SessionLockProbe::ExternalBusy(Some(meta_a.clone())));
        assert_eq!(
            live_b.try_acquire(&sample_meta("host-tmpdir-b", "proj-b", "w2")).unwrap_err(),
            SessionLockAcquireError::ExternalBusy(Some(Box::new(meta_a)))
        );
        guard_a.release();
        assert_eq!(live_b.probe(), SessionLockProbe::Free);
    }

    /// Blocker #3 regression: sidecar `.owner` operations refuse symlinks and reject stale/dead-PID
    /// metadata so stale or redirected sidecars can never mislead contested probes.
    #[test]
    fn sidecar_refuses_symlinks_and_rejects_dead_pid_metadata() {
        let tmp = tempfile::tempdir().unwrap();
        let lock_path = tmp.path().join("primary.lock");
        let sidecar_path = tmp.path().join("primary.lock.owner");
        let lock_file = open_lock_file(&lock_path, true).unwrap();

        // 1. Fresh valid sidecar with live PID is written and verified cleanly.
        let live_meta = sample_meta("host-live", "proj", "w1");
        let encoded_live = serde_json::to_vec(&live_meta).unwrap();
        write_sidecar_locked(&sidecar_path, &encoded_live).unwrap();
        assert_eq!(read_sidecar_metadata_checked(&lock_file, &sidecar_path), Some(live_meta));
        clear_sidecar_locked(&sidecar_path).unwrap();
        assert!(!sidecar_path.exists());

        // 2. Dead/invalid PID sidecar fails closed (returns None instead of misleading owner).
        let mut dead_meta = sample_meta("host-dead", "proj", "w1");
        dead_meta.pid = 0;
        let encoded_dead = serde_json::to_vec(&dead_meta).unwrap();
        write_sidecar_locked(&sidecar_path, &encoded_dead).unwrap();
        assert_eq!(read_sidecar_metadata_checked(&lock_file, &sidecar_path), None);
        clear_sidecar_locked(&sidecar_path).unwrap();

        // 3. Symlink sidecar is refused on write, read, AND remove without touching target!
        #[cfg(unix)]
        {
            use std::os::unix::fs::symlink;

            let victim = tmp.path().join("victim.txt");
            std::fs::write(&victim, b"untouched").unwrap();
            symlink(&victim, &sidecar_path).unwrap();

            assert!(write_sidecar_locked(&sidecar_path, &encoded_live).is_err());
            assert_eq!(read_sidecar_metadata_checked(&lock_file, &sidecar_path), None);
            assert!(clear_sidecar_locked(&sidecar_path).is_err());
            assert_eq!(std::fs::read_to_string(&victim).unwrap(), "untouched");
        }
    }

    /// Blocker #3 regression: Windows session lock derives kernel object names strictly from OS
    /// session ID (`Local\ConsensFlow4-DesktopLease-s<sid>` + `...Meta-s<sid>`), fails closed when
    /// `ProcessIdToSessionId` fails (NEVER `"session-unknown"`), handles `WAIT_OBJECT_0` /
    /// `WAIT_ABANDONED` / `WAIT_TIMEOUT`, and frames kernel shared-memory owner metadata cleanly.
    #[test]
    fn windows_kernel_session_lock_fails_closed_on_session_id_error_and_roundtrips_shm_metadata() {
        let (mutex_name, mapping_name) = windows_kernel_object_names(Ok(2)).unwrap();
        assert_eq!(mutex_name, "Local\\ConsensFlow4-DesktopLease-s2");
        assert_eq!(mapping_name, "Local\\ConsensFlow4-DesktopLeaseMeta-s2");

        let err = windows_kernel_object_names(Err("ProcessIdToSessionId failed".into())).unwrap_err();
        assert!(!err.contains("session-unknown"), "must fail closed rather than synthesizing session-unknown");

        assert_eq!(classify_windows_mutex_wait(0), WindowsMutexWait::Acquired); // WAIT_OBJECT_0
        assert_eq!(classify_windows_mutex_wait(0x80), WindowsMutexWait::Acquired); // WAIT_ABANDONED
        assert_eq!(classify_windows_mutex_wait(0x102), WindowsMutexWait::Contested); // WAIT_TIMEOUT
        assert_eq!(classify_windows_mutex_wait(0xFFFF_FFFF), WindowsMutexWait::Failed(0xFFFF_FFFF));

        let meta = sample_meta("win-host", "proj-win", "w1");
        let encoded = encode_shm_metadata(&meta).unwrap();
        let mut shm_page = vec![0u8; WIN_META_SHM_BYTES];
        shm_page[..encoded.len()].copy_from_slice(&encoded);
        assert_eq!(decode_shm_metadata(&shm_page), Some(meta));

        // Zeroed / bad magic / corrupt length fail closed to None.
        assert_eq!(decode_shm_metadata(&vec![0u8; WIN_META_SHM_BYTES]), None);
        let mut bad_magic = shm_page.clone();
        bad_magic[0] = b'X';
        assert_eq!(decode_shm_metadata(&bad_magic), None);
        let mut bad_len = vec![0u8; 64];
        bad_len[..4].copy_from_slice(WIN_META_SHM_MAGIC);
        bad_len[4..8].copy_from_slice(&999_999u32.to_le_bytes());
        assert_eq!(decode_shm_metadata(&bad_len), None);
    }
}
