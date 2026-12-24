//! Content-free structured operational logging for `cf-host` (`ARCH-10`).
//!
//! Writes bounded size-rotating plain-text tracing lines to `<home>/logs/host.log`
//! (5 files × 5 MiB max, `0o700` dir / `0o600` file on Unix). Controlled by `CF4_LOG`
//! (default `info`). Callers MUST NEVER log raw PTY bytes, prompts, transcripts, message
//! bodies, or environment variable values — only IDs, state transitions, durations, and
//! error categories.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::EnvFilter;

/// Maximum size of a single `host.log` file before rotation (5 MiB).
pub const MAX_LOG_BYTES: u64 = 5 * 1024 * 1024;
/// Number of rotated archive files kept (`host.log.1` .. `host.log.5`).
pub const MAX_ROTATED_FILES: usize = 5;

/// Default `tracing` filter directive when `CF4_LOG` is unset or invalid.
const DEFAULT_FILTER: &str = "info,cf_host=info,cf_engine=info,cf_panes=info,cf_ledger=info";

/// Path to the active host log file under `home`.
pub fn host_log_path(home: &Path) -> PathBuf {
    home.join("logs").join("host.log")
}

/// Path to the desktop-captured host stderr log file under `home`.
pub fn host_stderr_path(home: &Path) -> PathBuf {
    home.join("logs").join("host-stderr.log")
}

/// Content-free summary of host log files for `cf4 doctor`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LogStats {
    pub host_log_path: PathBuf,
    pub host_log_bytes: u64,
    pub recent_warn_count: u64,
    pub recent_error_count: u64,
    pub host_stderr_bytes: u64,
}

/// Inspects `<home>/logs/host.log` and `<home>/logs/host-stderr.log` without returning any log text.
pub fn inspect_logs(home: &Path) -> LogStats {
    let host_log = host_log_path(home);
    let host_stderr = host_stderr_path(home);
    let host_log_bytes = std::fs::metadata(&host_log).map(|m| m.len()).unwrap_or(0);
    let host_stderr_bytes = std::fs::metadata(&host_stderr).map(|m| m.len()).unwrap_or(0);
    let (mut recent_warn_count, mut recent_error_count) = (0_u64, 0_u64);
    if let Ok(file) = File::open(&host_log) {
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            if line.contains(" ERROR ") {
                recent_error_count += 1;
            } else if line.contains(" WARN ") {
                recent_warn_count += 1;
            }
        }
    }
    LogStats { host_log_path: host_log, host_log_bytes, recent_warn_count, recent_error_count, host_stderr_bytes }
}

/// Opens a private append-mode log file inside `logs_dir` (`0o700` dir / `0o600` file on Unix).
pub fn open_private_log(path: &Path) -> io::Result<File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
    }
    let mut opts = OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    opts.open(path)
}

struct RotatingInner {
    path: PathBuf,
    max_bytes: u64,
    max_files: usize,
    written: u64,
    file: Option<File>,
}

impl RotatingInner {
    fn open(path: PathBuf, max_bytes: u64, max_files: usize) -> io::Result<Self> {
        let file = open_private_log(&path)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self { path, max_bytes, max_files, written, file: Some(file) })
    }

    fn rotate_if_needed(&mut self, incoming: u64) -> io::Result<()> {
        if self.written.saturating_add(incoming) <= self.max_bytes {
            return Ok(());
        }
        if let Some(mut f) = self.file.take() {
            let _ = f.flush();
        }
        for idx in (1..=self.max_files).rev() {
            let dst = rotated_path(&self.path, idx);
            if idx == self.max_files {
                let _ = std::fs::remove_file(&dst);
            } else {
                let src = rotated_path(&self.path, idx);
                let next = rotated_path(&self.path, idx + 1);
                if src.exists() {
                    let _ = std::fs::rename(&src, &next);
                }
            }
        }
        if self.path.exists() {
            let _ = std::fs::rename(&self.path, rotated_path(&self.path, 1));
        }
        let file = open_private_log(&self.path)?;
        self.written = 0;
        self.file = Some(file);
        Ok(())
    }

    fn write_bytes(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.rotate_if_needed(u64::try_from(buf.len()).unwrap_or(u64::MAX))?;
        let Some(file) = self.file.as_mut() else {
            return Ok(buf.len());
        };
        let n = file.write(buf)?;
        self.written = self.written.saturating_add(u64::try_from(n).unwrap_or(0));
        Ok(n)
    }

    fn flush_file(&mut self) -> io::Result<()> {
        if let Some(file) = self.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
}

fn rotated_path(base: &Path, idx: usize) -> PathBuf {
    let mut name = base.as_os_str().to_os_string();
    name.push(format!(".{idx}"));
    PathBuf::from(name)
}

#[derive(Clone)]
struct RotatingWriter {
    inner: Arc<Mutex<RotatingInner>>,
}

impl RotatingWriter {
    fn open(path: PathBuf, max_bytes: u64, max_files: usize) -> io::Result<Self> {
        Ok(Self { inner: Arc::new(Mutex::new(RotatingInner::open(path, max_bytes, max_files)?)) })
    }
}

struct LockedRotatingWriter {
    inner: Arc<Mutex<RotatingInner>>,
}

impl Write for LockedRotatingWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.write_bytes(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut guard = self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.flush_file()
    }
}

impl<'a> MakeWriter<'a> for RotatingWriter {
    type Writer = LockedRotatingWriter;

    fn make_writer(&'a self) -> Self::Writer {
        LockedRotatingWriter { inner: Arc::clone(&self.inner) }
    }
}

/// Initializes the global `tracing` subscriber writing to `<home>/logs/host.log`.
/// Safe to call once per process; returns `Err` only if the log file cannot be opened.
pub fn init(home: &Path, filter_spec: Option<&str>) -> io::Result<PathBuf> {
    let path = host_log_path(home);
    let writer = RotatingWriter::open(path.clone(), MAX_LOG_BYTES, MAX_ROTATED_FILES)?;
    let filter = filter_spec
        .filter(|s| !s.trim().is_empty())
        .and_then(|spec| EnvFilter::try_new(spec).ok())
        .or_else(|| EnvFilter::try_new(DEFAULT_FILTER).ok())
        .unwrap_or_else(|| EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(true)
        .with_writer(writer)
        .try_init();
    Ok(path)
}

/// What `run` logs on this thread, one line for each event.
#[cfg(test)]
pub(crate) fn logged(run: impl FnOnce()) -> Vec<String> {
    #[derive(Clone, Default)]
    struct Kept(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);
    impl io::Write for Kept {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    let kept = Kept::default();
    let writer = kept.clone();
    let lines =
        tracing::Dispatch::new(tracing_subscriber::fmt().with_ansi(false).with_writer(move || writer.clone()).finish());
    // Beside a single listener, a line first reached by another test's thread is taken for one
    // that nobody listens to, on every thread.
    let _second_listener = tracing::Dispatch::new(tracing_subscriber::registry());
    tracing::dispatcher::with_default(&lines, run);
    let kept = kept.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    String::from_utf8_lossy(&kept).lines().map(str::to_owned).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotating_writer_caps_active_file_and_keeps_at_most_max_archives() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("logs").join("host.log");
        let writer = RotatingWriter::open(path.clone(), 64, 3).unwrap();
        for i in 0..20 {
            let mut handle = writer.make_writer();
            writeln!(handle, "2026-12-04T00:00:00Z INFO cf_host: event={i:02} padding=abcdefghij").unwrap();
        }
        assert!(path.exists());
        assert!(std::fs::metadata(&path).unwrap().len() <= 64);
        assert!(rotated_path(&path, 1).exists());
        assert!(rotated_path(&path, 2).exists());
        assert!(rotated_path(&path, 3).exists());
        assert!(!rotated_path(&path, 4).exists(), "rotation must never exceed MAX_ROTATED_FILES");
    }

    #[test]
    fn inspect_logs_counts_warn_and_error_without_exposing_contents() {
        let dir = tempfile::tempdir().unwrap();
        let log_path = host_log_path(dir.path());
        let mut f = open_private_log(&log_path).unwrap();
        writeln!(f, "2026-12-04T00:00:00Z INFO cf_host: started").unwrap();
        writeln!(f, "2026-12-04T00:00:01Z WARN cf_host: transient accept").unwrap();
        writeln!(f, "2026-12-04T00:00:02Z ERROR cf_host: switch failed").unwrap();
        writeln!(f, "2026-12-04T00:00:03Z WARN cf_host: malformed frame").unwrap();
        drop(f);
        let stats = inspect_logs(dir.path());
        assert_eq!(stats.recent_warn_count, 2);
        assert_eq!(stats.recent_error_count, 1);
        assert!(stats.host_log_bytes > 0);
    }
}
