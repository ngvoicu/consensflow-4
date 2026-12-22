//! The person's update preferences: which channel the window follows, and what the checker
//! remembers between runs (the feed's ETag, when it last looked, its 429 backoff).
//!
//! They live in `<cf_home>/app/updates.json`. A file that cannot be read as schema 1 is never
//! rewritten or removed behind the person's back: it loads as the defaults with a `problem`,
//! and stays on disk byte for byte until they choose a channel themselves.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use cf_host::desktop_feed::Channel;
use serde::{Deserialize, Serialize};

/// The only schema this build reads and writes.
pub const PREFS_SCHEMA: u32 = 1;
/// The largest preferences file read; anything longer is corrupt, not loaded.
pub const MAX_PREFS_BYTES: u64 = 64 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UpdatePrefs {
    pub schema: u32,
    pub channel: Channel,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub etag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_checked_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub backoff_until_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub consecutive_429s: Option<u32>,
    /// Legacy only. Startup notices consult this until notices.json has its own entry.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local_network_notice_seen_version: Option<String>,
}

impl UpdatePrefs {
    /// Fresh preferences following `channel`, with nothing remembered yet.
    pub fn new(channel: Channel) -> Self {
        Self {
            schema: PREFS_SCHEMA,
            channel,
            etag: None,
            last_checked_ms: None,
            backoff_until_ms: None,
            consecutive_429s: None,
            local_network_notice_seen_version: None,
        }
    }

    /// The preferences of a build that has none saved: its own channel.
    pub fn default_for_version(version: &str) -> Self {
        Self::new(default_channel_for_version(version))
    }
}

/// Preferences as loaded: what to use, and why it is not what the file says, if it is not.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoadedPrefs {
    pub prefs: UpdatePrefs,
    /// Set when the file exists but could not be used; the UI shows it as `preferenceProblem`.
    pub problem: Option<String>,
    pub path: PathBuf,
}

impl LoadedPrefs {
    /// The person chose `channel`: saved over whatever the file held, problem cleared. Moving
    /// to another channel forgets the old feed's ETag and backoff.
    pub fn set_channel(&mut self, channel: Channel) -> Result<(), String> {
        if !is_user_channel(channel) {
            return Err(format!("the {channel} channel cannot be chosen"));
        }
        let mut next = self.prefs.clone();
        if next.channel != channel {
            next.channel = channel;
            next.etag = None;
            next.backoff_until_ms = None;
            next.consecutive_429s = None;
        }
        save_prefs(&self.path, &next)?;
        self.prefs = next;
        self.problem = None;
        Ok(())
    }

    /// The person kept the channel shown (after a problem, the build's own): saved, problem cleared.
    pub fn keep_channel(&mut self) -> Result<(), String> {
        self.set_channel(self.prefs.channel)
    }
}

/// `<cf_home>/app/updates.json`.
pub fn prefs_path(cf_home: &Path) -> PathBuf {
    cf_home.join("app").join("updates.json")
}

/// The channel a build follows until the person picks one: an alpha build follows alpha.
pub fn default_channel_for_version(version: &str) -> Channel {
    if version.contains("-alpha.") {
        Channel::Alpha
    } else {
        Channel::Stable
    }
}

/// The channels a person may choose; canary is CI's staging feed only.
fn is_user_channel(channel: Channel) -> bool {
    matches!(channel, Channel::Alpha | Channel::Stable)
}

/// Loads `<cf_home>/app/updates.json` for a build of `app_version`. Never writes.
pub fn load_prefs(cf_home: &Path, app_version: &str) -> LoadedPrefs {
    load_prefs_at(&prefs_path(cf_home), app_version)
}

/// Loads the preferences file at `path`. A missing file gives the defaults with no problem;
/// any other failure gives the defaults with a problem, and leaves the file as it is.
pub fn load_prefs_at(path: &Path, app_version: &str) -> LoadedPrefs {
    let defaults = || UpdatePrefs::default_for_version(app_version);
    let (prefs, problem) = match read_prefs(path) {
        Ok(None) => (defaults(), None),
        Ok(Some(prefs)) => (prefs, None),
        Err(problem) => (defaults(), Some(problem)),
    };
    LoadedPrefs { prefs, problem, path: path.to_path_buf() }
}

fn read_prefs(path: &Path) -> Result<Option<UpdatePrefs>, String> {
    let shown = path.display();
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("could not open {shown}: {e}")),
    };
    let mut bytes = Vec::new();
    file.take(MAX_PREFS_BYTES + 1).read_to_end(&mut bytes).map_err(|e| format!("could not read {shown}: {e}"))?;
    if bytes.len() as u64 > MAX_PREFS_BYTES {
        return Err(format!("{shown} is larger than {MAX_PREFS_BYTES} bytes"));
    }
    let text = std::str::from_utf8(&bytes).map_err(|_| format!("{shown} is not UTF-8 text"))?;
    let value: serde_json::Value = serde_json::from_str(text).map_err(|e| format!("{shown} is not valid JSON: {e}"))?;
    match value.get("schema").and_then(serde_json::Value::as_u64) {
        Some(schema) if schema == u64::from(PREFS_SCHEMA) => {}
        Some(schema) => return Err(format!("{shown} has schema {schema}; this version reads schema {PREFS_SCHEMA}")),
        None => return Err(format!("{shown} has no schema number")),
    }
    let prefs: UpdatePrefs =
        serde_json::from_value(value).map_err(|e| format!("{shown} is not valid update preferences: {e}"))?;
    if !is_user_channel(prefs.channel) {
        return Err(format!("{shown} names the {} channel, which cannot be chosen", prefs.channel));
    }
    Ok(Some(prefs))
}

/// Saves what the checker remembers (ETag, times, backoff), unless the file on disk has a
/// problem: then nothing is written, so a background check never clobbers a file the person
/// has not yet answered for. `Ok(())` either way.
pub fn save_runtime_metadata_if_clean(loaded: &mut LoadedPrefs) -> Result<(), String> {
    if loaded.problem.is_some() {
        return Ok(());
    }
    save_prefs(&loaded.path, &loaded.prefs)
}

/// Writes `prefs` to `path` atomically: a sibling temporary file, flushed to disk, then moved
/// over `path`. The temporary file never outlives a failure.
pub fn save_prefs(path: &Path, prefs: &UpdatePrefs) -> Result<(), String> {
    if prefs.schema != PREFS_SCHEMA {
        return Err(format!("refusing to save update preferences with schema {}", prefs.schema));
    }
    if !is_user_channel(prefs.channel) {
        return Err(format!("refusing to save the {} channel", prefs.channel));
    }
    let mut body = serde_json::to_vec_pretty(prefs).map_err(|e| format!("could not encode update preferences: {e}"))?;
    body.push(b'\n');
    write_private_atomic(path, &body)
}

/// Writes `body` to `path` atomically and privately: the folder is made `0o700` and the file
/// `0o600` on Unix; a sibling temporary file, flushed to disk, is then moved over `path`
/// (`ReplaceFileW` / `MoveFileExW` on Windows). The temporary file never outlives a failure.
pub(crate) fn write_private_atomic(path: &Path, body: &[u8]) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| format!("{} has no folder", path.display()))?;
    create_private_dir(parent)?;
    let tmp = temp_sibling(path)?;
    let result = write_new_file(&tmp, body).and_then(|()| replace_file(&tmp, path));
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

fn create_private_dir(dir: &Path) -> Result<(), String> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|e| format!("could not create {}: {e}", dir.display()))
}

fn temp_sibling(path: &Path) -> Result<PathBuf, String> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = path.file_name().ok_or_else(|| format!("{} has no file name", path.display()))?;
    let mut tmp_name = name.to_os_string();
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    tmp_name.push(format!(".tmp.{}.{n}", std::process::id()));
    Ok(path.with_file_name(tmp_name))
}

fn write_new_file(tmp: &Path, body: &[u8]) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let shown = tmp.display();
    let mut file = options.open(tmp).map_err(|e| format!("could not create {shown}: {e}"))?;
    file.write_all(body).map_err(|e| format!("could not write {shown}: {e}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
            .map_err(|e| format!("could not set permissions on {shown}: {e}"))?;
    }
    file.sync_all().map_err(|e| format!("could not flush {shown}: {e}"))
}

#[cfg(not(windows))]
fn replace_file(tmp: &Path, path: &Path) -> Result<(), String> {
    std::fs::rename(tmp, path).map_err(|e| format!("could not replace {}: {e}", path.display()))?;
    // The rename itself reaches the disk with the folder; a failure here loses nothing written.
    if let Some(parent) = path.parent() {
        if let Ok(dir) = File::open(parent) {
            let _ = dir.sync_all();
        }
    }
    Ok(())
}

#[cfg(windows)]
fn replace_file(tmp: &Path, path: &Path) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{GetLastError, ERROR_FILE_NOT_FOUND};
    use windows_sys::Win32::Storage::FileSystem::{
        MoveFileExW, ReplaceFileW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, REPLACEFILE_IGNORE_MERGE_ERRORS,
    };

    let wide = |p: &Path| p.as_os_str().encode_wide().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (tmp_w, path_w) = (wide(tmp), wide(path));

    if path.exists() {
        // SAFETY: both names are NUL-terminated UTF-16 that outlive the call; no backup file,
        // and the two reserved pointers are null as documented.
        let ok = unsafe {
            ReplaceFileW(
                path_w.as_ptr(),
                tmp_w.as_ptr(),
                std::ptr::null(),
                REPLACEFILE_IGNORE_MERGE_ERRORS,
                std::ptr::null(),
                std::ptr::null(),
            )
        };
        if ok != 0 {
            return Ok(());
        }
        // SAFETY: reads this thread's last error, set by the failed call just above.
        let error = unsafe { GetLastError() };
        if error != ERROR_FILE_NOT_FOUND {
            return Err(format!("could not replace {} (Windows error {error})", path.display()));
        }
    }
    // SAFETY: both names are NUL-terminated UTF-16 that outlive the call.
    let ok =
        unsafe { MoveFileExW(tmp_w.as_ptr(), path_w.as_ptr(), MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH) };
    if ok != 0 {
        Ok(())
    } else {
        // SAFETY: reads this thread's last error, set by the failed call just above.
        let error = unsafe { GetLastError() };
        Err(format!("could not move into {} (Windows error {error})", path.display()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ALPHA_BUILD: &str = "4.0.0-alpha.6";

    /// A fresh `<cf_home>` of the test's own, emptied before use.
    fn scratch_home(test: &str) -> PathBuf {
        let home = std::env::temp_dir().join(format!("cf4-update-prefs-{}-{test}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(&home).unwrap();
        home
    }

    fn write_raw(home: &Path, bytes: &[u8]) -> PathBuf {
        let path = prefs_path(home);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    fn leftover_temps(home: &Path) -> Vec<String> {
        std::fs::read_dir(home.join("app"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.contains(".tmp."))
            .collect()
    }

    #[test]
    fn the_build_version_picks_the_default_channel() {
        assert_eq!(default_channel_for_version("4.0.0-alpha.6"), Channel::Alpha);
        assert_eq!(default_channel_for_version("4.0.0"), Channel::Stable);
        assert_eq!(default_channel_for_version("4.1.0-beta.1"), Channel::Stable);
        assert_eq!(UpdatePrefs::default_for_version(ALPHA_BUILD), UpdatePrefs::new(Channel::Alpha));
    }

    #[test]
    fn a_missing_file_loads_the_defaults_and_creates_nothing() {
        let home = scratch_home("missing");
        let loaded = load_prefs(&home, ALPHA_BUILD);
        assert_eq!(loaded.prefs, UpdatePrefs::new(Channel::Alpha));
        assert_eq!(loaded.problem, None);
        assert_eq!(loaded.path, home.join("app").join("updates.json"));
        assert!(!home.join("app").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn saved_preferences_load_back_the_same() {
        let home = scratch_home("roundtrip");
        let prefs = UpdatePrefs {
            etag: Some("\"abc\"".into()),
            last_checked_ms: Some(1_765_000_000_000),
            backoff_until_ms: Some(1_765_000_360_000),
            consecutive_429s: Some(2),
            local_network_notice_seen_version: Some("4.0.0".into()),
            ..UpdatePrefs::new(Channel::Stable)
        };
        let path = prefs_path(&home);
        save_prefs(&path, &prefs).unwrap();
        let loaded = load_prefs(&home, ALPHA_BUILD);
        assert_eq!(loaded.prefs, prefs);
        assert_eq!(loaded.problem, None);
        assert!(leftover_temps(&home).is_empty());

        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"lastCheckedMs\""), "{text}");
        assert!(text.contains("\"channel\": \"stable\""), "{text}");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(std::fs::metadata(home.join("app")).unwrap().permissions().mode() & 0o777, 0o700);
        }
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn empty_options_are_left_out_of_the_file() {
        let home = scratch_home("sparse");
        let path = prefs_path(&home);
        save_prefs(&path, &UpdatePrefs::new(Channel::Alpha)).unwrap();
        let value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(value, serde_json::json!({"schema": 1, "channel": "alpha"}));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_bad_file_loads_the_defaults_with_a_problem_and_stays_untouched() {
        let mut oversized = b"{\"schema\":1,\"channel\":\"stable\",\"etag\":\"".to_vec();
        oversized.resize(MAX_PREFS_BYTES as usize + 10, b'a');
        oversized.extend_from_slice(b"\"}");
        let cases: Vec<(&str, Vec<u8>)> = vec![
            ("corrupt", b"not json at all".to_vec()),
            ("truncated", b"{\"schema\":1,\"channel\":\"sta".to_vec()),
            ("empty", Vec::new()),
            ("not-utf8", vec![b'{', 0xff, 0xfe, b'}']),
            ("schema99", br#"{"schema":99,"channel":"stable"}"#.to_vec()),
            ("no-schema", br#"{"channel":"stable"}"#.to_vec()),
            ("canary", br#"{"schema":1,"channel":"canary"}"#.to_vec()),
            ("unknown-channel", br#"{"schema":1,"channel":"nightly"}"#.to_vec()),
            ("wrong-type", br#"{"schema":1,"channel":"stable","lastCheckedMs":"soon"}"#.to_vec()),
            ("array", b"[1,2,3]".to_vec()),
            ("oversized", oversized),
        ];
        for (name, bytes) in cases {
            let home = scratch_home(&format!("bad-{name}"));
            let path = write_raw(&home, &bytes);
            let mut loaded = load_prefs(&home, ALPHA_BUILD);
            assert!(loaded.problem.is_some(), "{name}: no problem reported");
            assert_eq!(loaded.prefs, UpdatePrefs::new(Channel::Alpha), "{name}");

            // A background check remembering an ETag does not write over it.
            loaded.prefs.etag = Some("\"new\"".into());
            loaded.prefs.last_checked_ms = Some(1);
            save_runtime_metadata_if_clean(&mut loaded).unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "{name}: file changed");
            assert!(leftover_temps(&home).is_empty(), "{name}");
            let _ = std::fs::remove_dir_all(&home);
        }
    }

    #[test]
    fn the_runtime_metadata_of_a_clean_file_is_saved() {
        let home = scratch_home("metadata");
        save_prefs(&prefs_path(&home), &UpdatePrefs::new(Channel::Stable)).unwrap();
        let mut loaded = load_prefs(&home, ALPHA_BUILD);
        loaded.prefs.etag = Some("\"e1\"".into());
        loaded.prefs.last_checked_ms = Some(42);
        save_runtime_metadata_if_clean(&mut loaded).unwrap();
        let again = load_prefs(&home, ALPHA_BUILD);
        assert_eq!(again.prefs.etag.as_deref(), Some("\"e1\""));
        assert_eq!(again.prefs.last_checked_ms, Some(42));
        assert_eq!(again.prefs.channel, Channel::Stable);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn choosing_a_channel_replaces_a_bad_file_cleanly() {
        let home = scratch_home("choose");
        let path = write_raw(&home, br#"{"schema":1,"channel":"canary"}"#);
        let mut loaded = load_prefs(&home, ALPHA_BUILD);
        assert!(loaded.problem.is_some());
        loaded.set_channel(Channel::Stable).unwrap();
        assert_eq!(loaded.problem, None);
        let again = load_prefs(&home, ALPHA_BUILD);
        assert_eq!(again.problem, None);
        assert_eq!(again.prefs, UpdatePrefs::new(Channel::Stable));
        assert_eq!(again.path, path);
        assert!(leftover_temps(&home).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn keeping_the_channel_saves_the_builds_own() {
        let home = scratch_home("keep");
        write_raw(&home, b"garbage");
        let mut loaded = load_prefs(&home, ALPHA_BUILD);
        loaded.keep_channel().unwrap();
        let again = load_prefs(&home, ALPHA_BUILD);
        assert_eq!(again.problem, None);
        assert_eq!(again.prefs.channel, Channel::Alpha);
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn switching_channels_forgets_the_old_feeds_etag_and_backoff() {
        let home = scratch_home("switch");
        let prefs = UpdatePrefs {
            etag: Some("\"alpha-feed\"".into()),
            backoff_until_ms: Some(9),
            consecutive_429s: Some(3),
            last_checked_ms: Some(5),
            ..UpdatePrefs::new(Channel::Alpha)
        };
        save_prefs(&prefs_path(&home), &prefs).unwrap();
        let mut loaded = load_prefs(&home, ALPHA_BUILD);
        loaded.set_channel(Channel::Stable).unwrap();
        let again = load_prefs(&home, ALPHA_BUILD).prefs;
        assert_eq!((again.etag, again.backoff_until_ms, again.consecutive_429s), (None, None, None));
        assert_eq!(again.last_checked_ms, Some(5));
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn canary_and_wrong_schemas_are_never_saved() {
        let home = scratch_home("refuse");
        let path = prefs_path(&home);
        assert!(save_prefs(&path, &UpdatePrefs::new(Channel::Canary)).is_err());
        assert!(save_prefs(&path, &UpdatePrefs { schema: 2, ..UpdatePrefs::new(Channel::Stable) }).is_err());
        let mut loaded = load_prefs(&home, ALPHA_BUILD);
        assert!(loaded.set_channel(Channel::Canary).is_err());
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn repeated_saves_overwrite_and_leave_no_temporary_files() {
        let home = scratch_home("repeat");
        let path = prefs_path(&home);
        for n in 0..5u64 {
            let prefs = UpdatePrefs { last_checked_ms: Some(n), ..UpdatePrefs::new(Channel::Alpha) };
            save_prefs(&path, &prefs).unwrap();
        }
        assert_eq!(load_prefs(&home, ALPHA_BUILD).prefs.last_checked_ms, Some(4));
        assert!(leftover_temps(&home).is_empty());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn a_failed_save_leaves_no_temporary_file() {
        let home = scratch_home("fail");
        // A folder where the file should be: the rename fails after the temporary file exists.
        let path = prefs_path(&home);
        std::fs::create_dir_all(path.join("inside")).unwrap();
        assert!(save_prefs(&path, &UpdatePrefs::new(Channel::Alpha)).is_err());
        assert!(leftover_temps(&home).is_empty());
        assert!(path.join("inside").is_dir());
        let _ = std::fs::remove_dir_all(&home);
    }
}
