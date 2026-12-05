//! Host-side filesystem browsing & path validation (`RM-07`).
//!
//! Serves `FsRoots`, `FsList`, and `FsCheck` strictly for authenticated human callers so the
//! remote New Project dialog can browse folders on macOS, Linux, and Windows hosts without ever
//! opening the local OS folder picker or leaking file contents.

use std::path::{Path, PathBuf};

use cf_base::env::Env;
use cf_proto::{FsEntry, FsRoot, HostResponse};

const DEFAULT_LIST_LIMIT: usize = 200;
const MAX_LIST_LIMIT: usize = 500;

/// Expands leading `~`, `~/`, or `~\` using the host's own home directory (`env.user_home()`).
pub fn resolve_host_path(env: &Env, raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return env.user_home().unwrap_or_else(|| PathBuf::from(default_root()));
    }
    let home = env.user_home();
    if let Some(expanded) = cf_base::paths::from_home(trimmed, home.as_deref()) {
        return expanded;
    }
    if let Some(rest) = trimmed.strip_prefix("~\\") {
        if let Some(home) = home {
            return home.join(rest);
        }
    }
    PathBuf::from(trimmed)
}

fn default_root() -> &'static str {
    if cfg!(windows) {
        r"C:\"
    } else {
        "/"
    }
}

/// Formats a canonical path cleanly for display and harness launch args, stripping the Windows
/// `\\?\` / `\\?\UNC\` verbatim prefix added by `std::fs::canonicalize`.
fn clean_display_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    strip_windows_verbatim(&raw)
}

fn strip_windows_verbatim(raw: &str) -> String {
    if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(rest) = raw.strip_prefix(r"\\?\") {
        rest.to_owned()
    } else {
        raw.to_owned()
    }
}

/// Lists the host's home directory and top-level filesystem roots (`RM-07`).
pub fn fs_roots(env: &Env) -> HostResponse {
    let path_sep = if cfg!(windows) { "\\" } else { "/" }.to_owned();
    let home = env.user_home().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default();
    let mut roots: Vec<FsRoot> = Vec::new();
    if !home.is_empty() {
        roots.push(FsRoot { label: "Home".to_owned(), path: home.clone() });
    }
    #[cfg(target_os = "macos")]
    {
        roots.push(FsRoot { label: "Macintosh HD".to_owned(), path: "/".to_owned() });
        if Path::new("/Volumes").is_dir() {
            roots.push(FsRoot { label: "Volumes".to_owned(), path: "/Volumes".to_owned() });
        }
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        roots.push(FsRoot { label: "Root (/)".to_owned(), path: "/".to_owned() });
        for (label, path) in [("Mounts (/mnt)", "/mnt"), ("Media (/media)", "/media")] {
            if Path::new(path).is_dir() {
                roots.push(FsRoot { label: label.to_owned(), path: path.to_owned() });
            }
        }
    }
    #[cfg(windows)]
    {
        for letter in b'A'..=b'Z' {
            let drive = format!("{}:\\", char::from(letter));
            if Path::new(&drive).is_dir() {
                roots.push(FsRoot { label: format!("Drive {}:", char::from(letter)), path: drive });
            }
        }
    }
    HostResponse::FsRoots { home, path_sep, roots }
}

/// Lists paginated entries inside a directory on the host (`RM-07`).
pub fn fs_list(env: &Env, raw_path: &str, cursor: Option<u32>, limit: Option<u32>) -> HostResponse {
    let target = resolve_host_path(env, raw_path);
    let canonical = std::fs::canonicalize(&target).unwrap_or_else(|_| target.clone());
    let path_str = clean_display_path(&canonical);
    let parent = canonical.parent().map(clean_display_path).filter(|p| !p.is_empty() && p != &path_str);

    let read = match std::fs::read_dir(&canonical) {
        Ok(rd) => rd,
        Err(err) => {
            return HostResponse::FsList {
                path: path_str,
                parent,
                entries: Vec::new(),
                next_cursor: None,
                error: Some(err.to_string()),
            };
        }
    };

    let mut all: Vec<FsEntry> = Vec::new();
    for entry in read.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.is_empty() || name == "." || name == ".." {
            continue;
        }
        let full = entry.path();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or_else(|_| full.is_dir());
        all.push(FsEntry { name, path: clean_display_path(&full), is_dir });
    }
    // Directories first, then case-insensitive name order.
    all.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_ascii_lowercase().cmp(&b.name.to_ascii_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    });

    let start = cursor.unwrap_or(0) as usize;
    let take = (limit.map(|l| l as usize).unwrap_or(DEFAULT_LIST_LIMIT)).clamp(1, MAX_LIST_LIMIT);
    let total = all.len();
    let page: Vec<FsEntry> = if start < total { all.into_iter().skip(start).take(take).collect() } else { Vec::new() };
    let next = start.saturating_add(page.len());
    let next_cursor = if next < total { u32::try_from(next).ok() } else { None };

    HostResponse::FsList { path: path_str, parent, entries: page, next_cursor, error: None }
}

/// Checks whether a path exists and is a readable/writable directory on the host (`RM-07`).
pub fn fs_check(env: &Env, raw_path: &str) -> HostResponse {
    let target = resolve_host_path(env, raw_path);
    let canonical = std::fs::canonicalize(&target).unwrap_or(target);
    let display_path = clean_display_path(&canonical);
    let p = canonical.as_path();
    let meta = match std::fs::metadata(p) {
        Ok(m) => m,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return HostResponse::FsCheck {
                path: display_path,
                exists: false,
                is_dir: false,
                readable: false,
                writable: false,
                error: Some("folder does not exist on the host".to_owned()),
            };
        }
        Err(err) => {
            return HostResponse::FsCheck {
                path: display_path,
                exists: false,
                is_dir: false,
                readable: false,
                writable: false,
                error: Some(err.to_string()),
            };
        }
    };
    let is_dir = meta.is_dir();
    let readable = if is_dir { std::fs::read_dir(p).is_ok() } else { std::fs::File::open(p).is_ok() };
    let writable = !meta.permissions().readonly();
    HostResponse::FsCheck { path: display_path, exists: true, is_dir, readable, writable, error: None }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fs_roots_list_and_check_expand_tilde_and_paginate() {
        let tmp = tempfile::tempdir().unwrap();
        let home = cf_base::paths::canonical(tmp.path()).unwrap();
        std::fs::create_dir_all(home.join("alpha")).unwrap();
        std::fs::create_dir_all(home.join("beta")).unwrap();
        std::fs::write(home.join("file.txt"), "hi").unwrap();
        let env = Env::from_pairs([("HOME", home.clone().into_os_string())]);

        let HostResponse::FsRoots { home: h, roots, .. } = fs_roots(&env) else {
            panic!("expected FsRoots");
        };
        assert_eq!(PathBuf::from(h), home);
        assert!(roots.iter().any(|r| r.label == "Home"));

        // Paginated list with ~ expansion puts directories before files.
        let HostResponse::FsList { entries, next_cursor, error, .. } = fs_list(&env, "~", Some(0), Some(2)) else {
            panic!("expected FsList");
        };
        assert!(error.is_none());
        assert_eq!(entries.len(), 2);
        assert!(entries[0].is_dir && entries[0].name == "alpha");
        assert!(entries[1].is_dir && entries[1].name == "beta");
        assert_eq!(next_cursor, Some(2));

        let HostResponse::FsList { entries: page2, next_cursor: next2, .. } = fs_list(&env, "~", next_cursor, Some(2))
        else {
            panic!("expected FsList page 2");
        };
        assert_eq!(page2.len(), 1);
        assert!(!page2[0].is_dir && page2[0].name == "file.txt");
        assert_eq!(next2, None);

        let HostResponse::FsCheck { exists, is_dir, readable, .. } = fs_check(&env, "~/alpha") else {
            panic!("expected FsCheck");
        };
        assert!(exists && is_dir && readable);

        let HostResponse::FsCheck { exists: missing, .. } = fs_check(&env, "~/does-not-exist") else {
            panic!("expected FsCheck");
        };
        assert!(!missing);
    }

    #[test]
    fn strip_windows_verbatim_removes_drive_and_unc_prefixes() {
        assert_eq!(strip_windows_verbatim(r"\\?\C:\Users\AGV"), r"C:\Users\AGV");
        assert_eq!(strip_windows_verbatim(r"\\?\UNC\server\share\dir"), r"\\server\share\dir");
        assert_eq!(strip_windows_verbatim("/Users/gab"), "/Users/gab");
    }
}
