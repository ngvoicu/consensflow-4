//! Local files that cross the browser boundary: what an agent uploads, and what a page downloads
//! into this host's managed download folder.

use std::path::{Component, Path, PathBuf};
use std::time::Duration;

use cf_proto::BrowserDownload;

use super::process::ensure_private_dir;
use super::sanitize::verify_path_under_root;

const DOWNLOADS_DIR: &str = "downloads";
/// Where Chrome saves while an agent has its one download folder. What its owner downloads in that
/// moment lands here too. It is theirs: no agent may upload it, and nothing here removes it.
const INCOMING_DIR: &str = "incoming";
/// How long a downloaded file is kept. It outlives its browser session, so a teammate can still
/// read it.
const DOWNLOAD_KEPT_FOR: Duration = Duration::from_secs(24 * 60 * 60);

/// The files at `paths`, each whole and checked to be a readable regular file. The browser's own
/// folder holds saved sign-ins, so only its downloads may be uploaded. Refusals name a path by its
/// position, never by its text.
pub(super) fn readable_upload_paths(paths: &[String], browser_root: &Path) -> Result<Vec<String>, String> {
    cf_proto::capabilities::validate_browser_upload_paths(paths)?;
    let private = folder_id(browser_root).ok();
    let downloads = downloads_dir(browser_root).ok().and_then(|dir| folder_id(&dir).ok());
    paths
        .iter()
        .enumerate()
        .map(|(idx, path)| {
            let whole = Path::new(path).canonicalize().map_err(|_| format!("path[{idx}] does not exist"))?;
            let unreadable = || format!("path[{idx}] is not a regular file this host can read");
            for folder in whole.ancestors().skip(1) {
                let id = Some(folder_id(folder).map_err(|_| unreadable())?);
                if id == downloads {
                    break;
                }
                if id == private {
                    return Err(format!("path[{idx}] is inside the CF4 browser's private folder"));
                }
            }
            // The kind is read before opening, which would wait on a pipe.
            if !whole.is_file() || std::fs::File::open(&whole).is_err() {
                return Err(unreadable());
            }
            whole.into_os_string().into_string().map_err(|_| format!("path[{idx}] is not valid UTF-8"))
        })
        .collect()
}

/// What tells a folder from every other one, however its path is written: macOS has two names for
/// everything in a home folder, and only one of them starts with the other's text.
#[cfg(unix)]
fn folder_id(folder: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::metadata(folder)?;
    Ok((meta.dev(), meta.ino()))
}

#[cfg(windows)]
fn folder_id(folder: &Path) -> std::io::Result<(u64, u64)> {
    use std::os::windows::fs::OpenOptionsExt as _;
    use std::os::windows::io::AsRawHandle as _;
    use windows_sys::Win32::Storage::FileSystem::{
        GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS,
    };

    // Windows opens a folder only with backup semantics, and asks no rights for reading its number.
    let open = std::fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(folder)?;
    let mut info = BY_HANDLE_FILE_INFORMATION::default();
    // SAFETY: the handle is open for the whole call, and `info` is a valid place for the answer.
    if unsafe { GetFileInformationByHandle(open.as_raw_handle(), &mut info) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    let number = (u64::from(info.nFileIndexHigh) << 32) | u64::from(info.nFileIndexLow);
    Ok((u64::from(info.dwVolumeSerialNumber), number))
}

/// Where downloads are kept.
fn downloads_dir(browser_root: &Path) -> Result<PathBuf, String> {
    folder_in(browser_root, DOWNLOADS_DIR)
}

/// The browser's folder `name`. Refused when it is a link, which would lead outside to files that
/// are not ours to delete.
fn folder_in(browser_root: &Path, name: &str) -> Result<PathBuf, String> {
    let dir = browser_root.join(name);
    verify_path_under_root(browser_root, &dir)?;
    Ok(dir)
}

/// The folders of one download, both new and private, so that no file ever replaces another.
pub(super) struct DownloadDirs {
    /// Where the owner's Chrome saves until the file is proven to be the agent's.
    pub incoming: PathBuf,
    /// Where the agent finds it.
    pub kept: PathBuf,
}

impl DownloadDirs {
    pub(super) fn create(browser_root: &Path) -> Result<Self, String> {
        let create_in = |parent: &str| {
            let dir = folder_in(browser_root, parent)?.join(uuid::Uuid::new_v4().simple().to_string());
            ensure_private_dir(&dir).map_err(|err| format!("failed to create a download folder: {err}"))?;
            Ok::<_, String>(dir)
        };
        Ok(Self { incoming: create_in(INCOMING_DIR)?, kept: create_in(DOWNLOADS_DIR)? })
    }

    /// Removes the folders that stayed empty.
    pub(super) fn remove_empty(&self) {
        for dir in [&self.incoming, &self.kept] {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

/// The file the browser saved as `file_name` in `dir`, or nothing when it is not one this host
/// asked for.
pub(super) fn saved_download(dir: &Path, file_name: &str) -> Option<BrowserDownload> {
    let mut parts = Path::new(file_name).components();
    if !matches!((parts.next(), parts.next()), (Some(Component::Normal(_)), None)) {
        return None;
    }
    let path = dir.join(file_name);
    let saved = std::fs::symlink_metadata(&path).ok().filter(std::fs::Metadata::is_file)?;
    Some(BrowserDownload {
        file_name: file_name.to_owned(),
        path: path.to_string_lossy().into_owned(),
        size_bytes: saved.len(),
    })
}

/// Removes downloads older than [`DOWNLOAD_KEPT_FOR`].
pub(super) fn prune_downloads(browser_root: &Path) {
    let Some(entries) = downloads_dir(browser_root).ok().and_then(|dir| std::fs::read_dir(dir).ok()) else {
        return;
    };
    for entry in entries.flatten() {
        let kept_for = entry.metadata().and_then(|meta| meta.modified()).ok().and_then(|at| at.elapsed().ok());
        if kept_for.is_some_and(|age| age > DOWNLOAD_KEPT_FOR) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Removes every download, for an owner who clears the browser.
pub(super) fn clear_downloads(browser_root: &Path) -> Result<(), String> {
    match std::fs::remove_dir_all(downloads_dir(browser_root)?) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(format!("failed to remove downloads: {err}")),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uploads_must_be_readable_regular_files_outside_the_browsers_private_folder() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("browser");
        std::fs::create_dir_all(root.join("host-profile")).unwrap();
        std::fs::create_dir_all(root.join(DOWNLOADS_DIR)).unwrap();
        let text = |path: PathBuf| path.to_string_lossy().into_owned();
        let write = |path: PathBuf| {
            std::fs::write(&path, b"x").unwrap();
            text(path)
        };
        let report = write(home.path().join("report.csv"));
        let cookies = write(root.join("host-profile").join("Cookies"));
        let downloaded = write(root.join(DOWNLOADS_DIR).join("CANARY.csv"));
        let of_the_owner = write(DownloadDirs::create(&root).unwrap().incoming.join("private.csv"));

        let whole = readable_upload_paths(&[report.clone(), downloaded], &root).unwrap();
        assert_eq!(whole[0], text(Path::new(&report).canonicalize().unwrap()));
        assert_eq!(whole.len(), 2);

        for bad in [text(home.path().join("CANARY-missing")), text(home.path().to_path_buf()), cookies, of_the_owner] {
            let why = readable_upload_paths(&[report.clone(), bad.clone()], &root).unwrap_err();
            assert!(why.starts_with("path[1]") && !why.contains("CANARY") && !why.contains(&bad), "{why}");
        }

        #[cfg(unix)]
        {
            let link = home.path().join("link.csv");
            std::os::unix::fs::symlink(root.join("host-profile").join("Cookies"), &link).unwrap();
            assert!(readable_upload_paths(&[text(link)], &root).unwrap_err().contains("private folder"));
        }
    }

    #[test]
    fn a_download_is_reported_only_when_it_is_the_file_that_was_asked_for() {
        let root = tempfile::tempdir().unwrap();
        let dir = DownloadDirs::create(root.path()).unwrap().kept;
        std::fs::write(dir.join("report.csv"), b"a,b").unwrap();
        let saved = saved_download(&dir, "report.csv").unwrap();
        assert_eq!((saved.file_name.as_str(), saved.size_bytes), ("report.csv", 3));
        assert!(Path::new(&saved.path).starts_with(root.path()));
        for bad in ["missing.csv", "../report.csv", "/etc/hosts", "", ".", ".."] {
            assert_eq!(saved_download(&dir, bad), None, "{bad:?}");
        }
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("/etc/hosts", dir.join("link")).unwrap();
            assert_eq!(saved_download(&dir, "link"), None);
        }
    }

    #[cfg(unix)]
    fn set_dir_modified(dir: &Path, at: std::time::SystemTime) {
        std::fs::File::open(dir).unwrap().set_modified(at).unwrap();
    }

    #[cfg(windows)]
    fn set_dir_modified(dir: &Path, at: std::time::SystemTime) {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES};

        std::fs::OpenOptions::new()
            .access_mode(FILE_WRITE_ATTRIBUTES)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
            .open(dir)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    #[test]
    fn only_old_downloads_of_agents_are_pruned() {
        let root = tempfile::tempdir().unwrap();
        prune_downloads(root.path());
        let [old, recent] = [(); 2].map(|()| DownloadDirs::create(root.path()).unwrap());
        let now = recent.kept.metadata().unwrap().modified().unwrap();
        for dir in [&old.kept, &old.incoming] {
            std::fs::write(dir.join("report.csv"), b"a,b").unwrap();
            set_dir_modified(dir, now - DOWNLOAD_KEPT_FOR - Duration::from_secs(60));
        }
        prune_downloads(root.path());
        assert!(!old.kept.exists() && recent.kept.exists());
        clear_downloads(root.path()).unwrap();
        assert!(!recent.kept.exists());
        assert!(old.incoming.join("report.csv").is_file(), "it is the owner's");
    }

    #[test]
    fn only_empty_folders_of_a_download_are_removed() {
        let root = tempfile::tempdir().unwrap();
        let dirs = DownloadDirs::create(root.path()).unwrap();
        std::fs::write(dirs.incoming.join("private.csv"), b"a,b").unwrap();
        dirs.remove_empty();
        assert!(!dirs.kept.exists() && dirs.incoming.join("private.csv").is_file());
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn the_private_folder_is_known_by_its_other_name_too() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("browser");
        let whole = home.path().canonicalize().unwrap();
        // The same folder, by the name that macOS gives the disk it is on.
        let alias = Path::new("/System/Volumes/Data").join(whole.strip_prefix("/").unwrap());
        if !alias.is_dir() {
            eprintln!("this temporary folder has one name only: test skipped");
            return;
        }
        for (folder, allowed) in [("host-profile", false), (DOWNLOADS_DIR, true)] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
            std::fs::write(root.join(folder).join("file"), b"x").unwrap();
            let by_alias = alias.join("browser").join(folder).join("file").to_string_lossy().into_owned();
            assert_eq!(readable_upload_paths(&[by_alias], &root).is_ok(), allowed, "{folder}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_downloads_folder_is_never_used_or_emptied() {
        let home = tempfile::tempdir().unwrap();
        let root = home.path().join("browser");
        let own = home.path().join("own-files");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(own.join("photos")).unwrap();
        std::fs::File::open(own.join("photos")).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        std::os::unix::fs::symlink(&own, root.join(DOWNLOADS_DIR)).unwrap();

        prune_downloads(&root);
        assert!(clear_downloads(&root).is_err() && DownloadDirs::create(&root).is_err());
        assert_eq!(std::fs::read_dir(&own).unwrap().count(), 1, "nothing is added or removed");
    }
}
