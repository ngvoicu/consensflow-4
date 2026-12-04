//! The environment as the process found it. `main` reads it once with [`Env::from_process`]
//! and hands it down; nothing else reads the process environment.

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

/// Names the folder ConsensFlow 4 keeps its things in, when the person moved it.
pub const HOME_VAR: &str = "CONSENSFLOW4_HOME";

/// The folder ConsensFlow 4 keeps its things in, inside the person's home folder:
/// `.consensflow4`, or what `CF4_HOME_FOLDER` named as it was built (the Candidate build's
/// `.consensflow4-candidate`, scripts/package-candidate.sh), so that a build of each keeps a board
/// of its own.
pub const HOME_FOLDER: &str = match option_env!("CF4_HOME_FOLDER") {
    Some(folder) => folder,
    None => ".consensflow4",
};

/// Names the system's folders of programs, in place of the machine's own
/// ([`crate::paths::MACHINE_FOLDERS`]): a test's, as a PATH names its folders.
pub const MACHINE_FOLDERS_VAR: &str = "CF4_MACHINE_FOLDERS";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Env {
    vars: BTreeMap<OsString, OsString>,
    /// The system's folders of programs ([`Env::machine_folders`]).
    machine_folders: Vec<PathBuf>,
}

impl Env {
    /// The one read of the process environment, on this machine: its folders of programs are
    /// the ones `CF4_MACHINE_FOLDERS` names, else the machine's own.
    #[allow(clippy::disallowed_methods, reason = "the single place the process environment is read")]
    pub fn from_process() -> Self {
        let mut env = Self::from_pairs(std::env::vars_os());
        if env.os(MACHINE_FOLDERS_VAR).is_none() {
            env.machine_folders = crate::paths::MACHINE_FOLDERS.iter().map(PathBuf::from).collect();
        }
        env
    }

    /// An environment of the caller's making: a test's, or one put together for a program. Its
    /// folders of programs are the ones `CF4_MACHINE_FOLDERS` names, and none otherwise: a
    /// test finds no program of the person's that it did not name (ConsensFlow 3's rule).
    pub fn from_pairs<K, V>(pairs: impl IntoIterator<Item = (K, V)>) -> Self
    where
        K: Into<OsString>,
        V: Into<OsString>,
    {
        let mut env =
            Self { vars: pairs.into_iter().map(|(k, v)| (k.into(), v.into())).collect(), machine_folders: Vec::new() };
        if let Some(named) = env.os(MACHINE_FOLDERS_VAR) {
            env.machine_folders =
                std::env::split_paths(named).filter(|folder| !folder.as_os_str().is_empty()).collect();
        }
        env
    }

    /// The folders a package manager of the system puts its programs in, which an app the
    /// Finder opened is not given on its PATH: Homebrew's on a Mac, for the process's own
    /// environment.
    pub fn machine_folders(&self) -> &[PathBuf] {
        &self.machine_folders
    }

    /// A variable exactly as it was set, an empty value included. On Windows a variable's name
    /// is the same however its letters are written: `PATH` is the `Path` Windows sets.
    pub fn os(&self, name: &str) -> Option<&OsStr> {
        self.named(name, cfg!(windows))
    }

    fn named(&self, name: &str, any_case: bool) -> Option<&OsStr> {
        if let Some(value) = self.vars.get(OsStr::new(name)) {
            return Some(value.as_os_str());
        }
        if !any_case {
            return None;
        }
        self.vars
            .iter()
            .find(|(key, _)| key.to_str().is_some_and(|key| key.eq_ignore_ascii_case(name)))
            .map(|(_, value)| value.as_os_str())
    }

    /// A variable's value when it is set, not empty and valid Unicode.
    pub fn text(&self, name: &str) -> Option<&str> {
        self.os(name).and_then(OsStr::to_str).filter(|value| !value.is_empty())
    }

    /// A variable's value as a path, when it is set and not empty.
    pub fn path(&self, name: &str) -> Option<PathBuf> {
        self.os(name).filter(|value| !value.is_empty()).map(PathBuf::from)
    }

    /// The person's home folder: `HOME`, or `USERPROFILE` where there is no `HOME`.
    pub fn user_home(&self) -> Option<PathBuf> {
        self.path("HOME").or_else(|| self.path("USERPROFILE"))
    }

    /// The folder ConsensFlow 4 keeps its things in: `CONSENSFLOW4_HOME` when set, otherwise
    /// `.consensflow4` in the person's home folder. `None` when neither is known; a caller
    /// must not make a folder up.
    pub fn cf_home(&self) -> Option<PathBuf> {
        self.path(HOME_VAR).or_else(|| self.user_home().map(|home| home.join(HOME_FOLDER)))
    }

    /// Updates or inserts one variable in this environment snapshot.
    pub fn set(&mut self, name: impl Into<OsString>, value: impl Into<OsString>) {
        self.vars.insert(name.into(), value.into());
    }

    /// Every variable, in name order.
    pub fn iter(&self) -> impl Iterator<Item = (&OsStr, &OsStr)> {
        self.vars.iter().map(|(k, v)| (k.as_os_str(), v.as_os_str()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The system's folders of programs are the machine's own for the process's environment;
    /// one a test makes has none unless it names them, so that it finds no program of the
    /// person's (ConsensFlow 3's rule).
    #[test]
    fn an_environment_a_test_makes_has_no_folders_of_programs_unless_it_names_them() {
        assert!(Env::from_pairs([("PATH", "/usr/bin")]).machine_folders().is_empty());
        let named = std::env::join_paths(["/brew/bin", "/local/bin"]).unwrap();
        let env = Env::from_pairs([(OsString::from(MACHINE_FOLDERS_VAR), named)]);
        assert_eq!(env.machine_folders(), [PathBuf::from("/brew/bin"), PathBuf::from("/local/bin")]);
        let process: Vec<PathBuf> = crate::paths::MACHINE_FOLDERS.iter().map(PathBuf::from).collect();
        if Env::from_process().os(MACHINE_FOLDERS_VAR).is_none() {
            assert_eq!(Env::from_process().machine_folders(), process);
        }
    }

    #[test]
    fn an_empty_value_is_set_but_reads_as_no_text_and_no_path() {
        let env = Env::from_pairs([("A", "one"), ("EMPTY", "")]);
        assert_eq!(env.text("A"), Some("one"));
        assert_eq!(env.os("EMPTY"), Some(OsStr::new("")));
        assert_eq!(env.text("EMPTY"), None);
        assert_eq!(env.path("EMPTY"), None);
        assert_eq!(env.text("MISSING"), None);
    }

    #[test]
    fn the_consensflow_folder_is_the_named_one_or_sits_in_the_home_folder() {
        let named = Env::from_pairs([("HOME", "/home/u"), (HOME_VAR, "/elsewhere/cf4")]);
        assert_eq!(named.cf_home(), Some(PathBuf::from("/elsewhere/cf4")));

        let default = Env::from_pairs([("HOME", "/home/u")]);
        assert_eq!(default.cf_home(), Some(PathBuf::from("/home/u/.consensflow4")));

        let windows = Env::from_pairs([("USERPROFILE", "C:\\Users\\u")]);
        assert_eq!(windows.cf_home(), Some(PathBuf::from("C:\\Users\\u").join(HOME_FOLDER)));

        // No home known: no folder is made up, and ConsensFlow 3's variable means nothing here.
        let unknown = Env::from_pairs([("CONSENSFLOW_HOME", "/home/u/.consensflow")]);
        assert_eq!(unknown.cf_home(), None);
    }

    #[test]
    fn on_windows_a_name_is_found_however_its_letters_are_written() {
        let env = Env::from_pairs([("Path", r"C:\Windows"), ("PATHEXT", ".EXE")]);
        assert_eq!(env.named("PATH", true), Some(OsStr::new(r"C:\Windows")));
        assert_eq!(env.named("PathExt", true), Some(OsStr::new(".EXE")));
        assert_eq!(env.named("PATH", false), None);
    }

    #[test]
    fn the_process_environment_is_read_whole() {
        let env = Env::from_process();
        assert!(env.iter().count() > 0);
        assert!(env.os("PATH").is_some());
    }
}
