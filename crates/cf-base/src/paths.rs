//! How a folder a person wrote is read: where `~` is.
//!
//! A word that names a folder reaches ConsensFlow from a command line or a field in the
//! window. Read one way in one place and another way in another, it names two folders, and
//! what is done to "the project there" is done to the wrong one. Where a path leads is the
//! system's to say, of a folder that is there; one that is not is refused, never guessed at.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// A folder written from the person's home: `~`, or `~/` and what follows. `None` for any
/// other word, and when no home is known. However many slashes follow the `~`, what comes
/// after them is under the home: taken as it stands, `~//work` would be `/work`.
pub fn from_home(text: &str, home: Option<&Path>) -> Option<PathBuf> {
    let home = home?;
    if text == "~" {
        return Some(home.to_path_buf());
    }
    let rest = text.strip_prefix("~/")?;
    Some(home.join(rest.trim_start_matches('/')))
}

/// Where a path leads, as the system says, written as people write it. On Windows the system
/// writes a resolved path as `\\?\C:\…`, which some programs started there do not take for
/// a folder; it is written `C:\…`.
pub fn canonical(path: impl AsRef<Path>) -> std::io::Result<PathBuf> {
    let resolved = std::fs::canonicalize(path)?;
    if cfg!(windows) {
        if let Some(plain) = resolved.to_str().and_then(without_verbatim) {
            return Ok(PathBuf::from(plain));
        }
    }
    Ok(resolved)
}

/// A Windows path without its `\\?\` prefix, where it names a drive or a share; `None` for
/// any other path.
fn without_verbatim(text: &str) -> Option<String> {
    if let Some(share) = text.strip_prefix(r"\\?\UNC\") {
        return Some(format!(r"\\{share}"));
    }
    let rest = text.strip_prefix(r"\\?\")?;
    let mut letters = rest.chars();
    let drive = letters.next().is_some_and(|c| c.is_ascii_alphabetic()) && letters.next() == Some(':');
    drive.then(|| rest.to_owned())
}

/// The program `name` as it would be started from this environment: a path to it, or the
/// first match in the folders of `search` (`PATH`). On Windows a name with no extension is
/// looked for with each of `extensions` (`PATHEXT`), in order, and not as it stands: a file with
/// no extension (the shell script npm puts beside its `.cmd`) cannot be started there.
pub fn program_on_path(search: Option<&OsStr>, extensions: Option<&OsStr>, name: &str) -> Option<PathBuf> {
    let extensions = cfg!(windows).then(|| extensions.unwrap_or(OsStr::new(".COM;.EXE;.BAT;.CMD")));
    program_found(search, extensions, name)
}

fn program_found(search: Option<&OsStr>, extensions: Option<&OsStr>, name: &str) -> Option<PathBuf> {
    let names: Vec<String> = match extensions {
        Some(extensions) if Path::new(name).extension().is_none() => extensions
            .to_string_lossy()
            .split(';')
            .filter(|ext| !ext.is_empty())
            .map(|ext| format!("{name}{}", ext.to_lowercase()))
            .collect(),
        _ => vec![name.to_owned()],
    };
    // A path, as this system writes one, is more than a name: `C:\x\pi.cmd`, `./pi`, `/bin/sh`.
    if Path::new(name).components().count() > 1 {
        return names.into_iter().map(PathBuf::from).find(|path| path.is_file());
    }
    std::env::split_paths(search?).find_map(|dir| names.iter().map(|name| dir.join(name)).find(|path| path.is_file()))
}

/// `PATH` with `first` before the rest of it, joined as this system joins it.
pub fn with_first(first: &Path, rest: Option<&OsStr>) -> OsString {
    let all = std::iter::once(first.to_path_buf())
        .chain(rest.map(|rest| std::env::split_paths(rest).collect::<Vec<_>>()).unwrap_or_default());
    std::env::join_paths(all).unwrap_or_else(|_| first.as_os_str().to_owned())
}

/// The folders a package manager of the system puts its programs in, which a login shell puts
/// on the PATH and an app the Finder opened is not given (its PATH is
/// `/usr/bin:/bin:/usr/sbin:/sbin`): on a Mac, Homebrew's (`/opt/homebrew`, and `/usr/local`,
/// Intel's, which other installers use too). Elsewhere none: an app started from the Start
/// menu has the PATH of the user and the machine, which installers write to. ConsensFlow 3's
/// (`cf-base/src/env.rs`).
pub const MACHINE_FOLDERS: &[&str] =
    if cfg!(target_os = "macos") { &["/opt/homebrew/bin", "/opt/homebrew/sbin", "/usr/local/bin"] } else { &[] };

/// `PATH` with each of `folders` that is there and not on it after it, joined as this system
/// joins it: what a program the host starts is given, so that it has Homebrew's `node` and
/// `git` when the host was started from the Finder.
pub fn with_after(path: Option<&OsStr>, folders: &[PathBuf]) -> OsString {
    let mut all: Vec<PathBuf> = path.map(|path| std::env::split_paths(path).collect()).unwrap_or_default();
    for folder in folders {
        if folder.is_dir() && !all.contains(folder) {
            all.push(folder.clone());
        }
    }
    std::env::join_paths(&all).unwrap_or_else(|_| path.map(OsStr::to_owned).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_resolved_windows_path_is_written_as_people_write_it() {
        assert_eq!(without_verbatim(r"\\?\C:\Users\Me\demo").as_deref(), Some(r"C:\Users\Me\demo"));
        assert_eq!(without_verbatim(r"\\?\UNC\server\share\x").as_deref(), Some(r"\\server\share\x"));
        assert_eq!(without_verbatim(r"\\?\Volume{1234}\x"), None);
        assert_eq!(without_verbatim(r"C:\plain"), None);
    }

    #[test]
    fn on_windows_a_program_is_found_by_its_extensions_and_never_as_a_bare_script() {
        let tmp = tempfile::tempdir().unwrap();
        let npm = tmp.path().join("npm");
        let other = tmp.path().join("other");
        std::fs::create_dir_all(&npm).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        // What npm puts in its folder: a shell script with no extension, and its `.cmd`.
        std::fs::write(npm.join("pi"), "#!/bin/sh\n").unwrap();
        std::fs::write(npm.join("pi.cmd"), "@echo off\n").unwrap();
        std::fs::write(other.join("codex.exe"), "").unwrap();
        let search = std::env::join_paths([&npm, &other]).unwrap();
        let windows = Some(OsStr::new(".COM;.EXE;.BAT;.CMD"));

        assert_eq!(program_found(Some(&search), windows, "pi"), Some(npm.join("pi.cmd")));
        assert_eq!(program_found(Some(&search), windows, "codex"), Some(other.join("codex.exe")));
        assert_eq!(program_found(Some(&search), windows, "codex.exe"), Some(other.join("codex.exe")));
        assert_eq!(program_found(Some(&search), windows, "nothing"), None);
        // Elsewhere, the name as it stands.
        assert_eq!(program_found(Some(&search), None, "pi"), Some(npm.join("pi")));
        assert_eq!(program_found(Some(&search), None, "codex"), None);
        // A path is taken as it is.
        let path = npm.join("pi.cmd");
        assert_eq!(program_found(None, None, path.to_str().unwrap()), Some(path));
    }

    #[test]
    fn a_folder_that_is_there_and_not_on_the_path_is_put_after_it_once() {
        let tmp = tempfile::tempdir().unwrap();
        let (brew, on, gone) = (tmp.path().join("brew"), tmp.path().join("on"), tmp.path().join("gone"));
        std::fs::create_dir_all(&brew).unwrap();
        std::fs::create_dir_all(&on).unwrap();
        let path = std::env::join_paths([on.clone(), PathBuf::from("/usr/bin")]).unwrap();
        let joined = with_after(Some(&path), &[brew.clone(), on.clone(), gone]);
        let back: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert_eq!(back, vec![on, PathBuf::from("/usr/bin"), brew.clone()]);
        // With no PATH, the folders alone.
        assert_eq!(
            std::env::split_paths(&with_after(None, std::slice::from_ref(&brew))).collect::<Vec<_>>(),
            vec![brew]
        );
    }

    #[test]
    fn a_folder_is_put_first_in_the_path_with_this_systems_separator() {
        let rest = std::env::join_paths(["/usr/bin", "/bin"]).unwrap();
        let joined = with_first(Path::new("/opt/cf4"), Some(&rest));
        let back: Vec<PathBuf> = std::env::split_paths(&joined).collect();
        assert_eq!(back, vec![PathBuf::from("/opt/cf4"), PathBuf::from("/usr/bin"), PathBuf::from("/bin")]);
        assert_eq!(with_first(Path::new("/opt/cf4"), None), OsString::from("/opt/cf4"));
    }

    #[test]
    fn a_folder_from_home_is_under_the_home_however_many_slashes_follow() {
        let home = Path::new("/Users/me");
        assert_eq!(from_home("~", Some(home)), Some(PathBuf::from("/Users/me")));
        assert_eq!(from_home("~/work/x", Some(home)), Some(PathBuf::from("/Users/me/work/x")));
        assert_eq!(from_home("~//work", Some(home)), Some(PathBuf::from("/Users/me/work")));
        assert_eq!(from_home("~///", Some(home)), Some(PathBuf::from("/Users/me")));
        assert_eq!(from_home("~/Team Docs", Some(home)), Some(PathBuf::from("/Users/me/Team Docs")));
        // Not from home: another person's, a word with `~` inside it, a plain path.
        for other in ["~someone/x", "a~/b", "/work/x", "work", ""] {
            assert_eq!(from_home(other, Some(home)), None, "{other:?}");
        }
        assert_eq!(from_home("~/x", None), None);
    }
}
