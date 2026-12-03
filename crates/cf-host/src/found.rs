//! Where a harness's program is on this machine, as ConsensFlow 3 finds it (its
//! `cf-harness/src/detect.rs`): on the PATH the host was given first; then in the folders under
//! the home its own installer puts it in, which an app the Finder opened is not given (its PATH
//! is `/usr/bin:/bin:/usr/sbin:/sbin`); then the ones any of them may land in; on Windows npm's
//! folder and the one its own installer puts it in; then the system's folders of programs
//! (Homebrew's on a Mac, [`cf_base::paths::MACHINE_FOLDERS`]); last Pi's managed install. One on
//! the PATH comes first, and one the person keeps in the home before an older one of
//! Homebrew's. No login shell is asked: ConsensFlow 3 asked one, and one too slow to answer
//! left a Homebrew `codex` not found (2026-10-15).

use std::path::PathBuf;

use cf_base::env::Env;

/// The absolute path of the program `name` here, or none.
pub fn program(env: &Env, name: &str) -> Option<PathBuf> {
    let machine: Vec<PathBuf> = cf_base::paths::MACHINE_FOLDERS.iter().map(PathBuf::from).collect();
    found(env, name, &machine)
}

/// The PATH a program the host starts is given: the host's own, then each of the system's
/// folders of programs that is there and not on it, so that a harness Homebrew's `node` runs
/// (`#!/usr/bin/env node`), and what an agent runs, are found when the host was started from
/// the Finder.
pub(crate) fn programs_path(env: &Env) -> std::ffi::OsString {
    let machine: Vec<PathBuf> = cf_base::paths::MACHINE_FOLDERS.iter().map(PathBuf::from).collect();
    cf_base::paths::with_after(env.os("PATH"), &machine)
}

fn found(env: &Env, name: &str, machine: &[PathBuf]) -> Option<PathBuf> {
    let extensions = env.os("PATHEXT");
    cf_base::paths::program_on_path(env.os("PATH"), extensions, name).or_else(|| {
        let home = env.user_home();
        let under_home =
            |parts: &[&str]| home.as_ref().map(|home| parts.iter().fold(home.clone(), |at, part| at.join(part)));
        let folders: Vec<PathBuf> = own(name)
            .iter()
            .chain(COMMON.iter())
            .filter_map(|parts| under_home(parts))
            .chain(npm_global(env))
            .chain(windows_programs(env, name))
            .chain(machine.iter().cloned())
            .chain(managed(env, name))
            .collect();
        let search = std::env::join_paths(folders).ok()?;
        cf_base::paths::program_on_path(Some(&search), extensions, name)
    })
}

/// The folders under the home `name`'s own installer puts it in (ConsensFlow 3's).
/// `.claude/local` is Claude Code's old local installer's place: it still updates an install
/// there, though nothing installs there fresh.
fn own(name: &str) -> &'static [&'static [&'static str]] {
    match name {
        "claude" => &[&[".local", "bin"], &[".claude", "local"]],
        "codex" => &[&[".codex", "bin"], &[".local", "bin"]],
        "pi" => &[&[".pi", "bin"], &[".local", "bin"]],
        "muse" | "agy" | "devin" => &[&[".local", "bin"]],
        _ => &[],
    }
}

/// The folders under the home any of them may land in.
const COMMON: [&[&str]; 3] = [&[".bun", "bin"], &[".npm-global", "bin"], &[".volta", "bin"]];

/// npm's global folder on Windows, `%APPDATA%\npm`, where `npm install -g` puts a program's
/// shims, which an app started from the Start menu may not have on its PATH.
fn npm_global(env: &Env) -> Option<PathBuf> {
    cfg!(windows).then(|| env.path("APPDATA").map(|appdata| appdata.join("npm"))).flatten()
}

/// The folder a harness's own installer puts it in on Windows, outside the home: Muse's
/// `%LOCALAPPDATA%\Programs\muse`, agy's `%LOCALAPPDATA%\agy\bin`.
fn windows_programs(env: &Env, name: &str) -> Option<PathBuf> {
    let below: &[&str] = match name {
        "muse" => &["Programs", "muse"],
        "agy" => &["agy", "bin"],
        _ => return None,
    };
    if !cfg!(windows) {
        return None;
    }
    Some(below.iter().fold(env.path("LOCALAPPDATA")?, |at, part| at.join(part)))
}

/// Pi's managed install, which its installers put on the PATH of the shell they ran in and not
/// of an app already open: `bin` of Pi's agent folder (`PI_CODING_AGENT_DIR`, from the home
/// when it is written `~/…` or is relative), then of the default `~/.pi/agent` when that is
/// another. Last, so that a place looked in before never changes which Pi is found.
fn managed(env: &Env, name: &str) -> Vec<PathBuf> {
    if name != "pi" {
        return Vec::new();
    }
    let home = env.user_home();
    let named = env.text("PI_CODING_AGENT_DIR").and_then(|named| {
        let from_home = cf_base::paths::from_home(named, home.as_deref());
        let agent = from_home.unwrap_or_else(|| PathBuf::from(named));
        if agent.is_relative() {
            home.as_ref().map(|home| home.join(&agent))
        } else {
            Some(agent)
        }
    });
    let default = home.map(|home| home.join(".pi").join("agent"));
    let mut folders: Vec<PathBuf> = named.into_iter().collect();
    folders.extend(default.filter(|default| !folders.contains(default)));
    folders.into_iter().map(|agent| agent.join("bin")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    /// What the Finder gives an app it opens.
    const FINDERS: &str = "/usr/bin:/bin:/usr/sbin:/sbin";

    fn put(folder: &Path, name: &str) -> PathBuf {
        std::fs::create_dir_all(folder).unwrap();
        let file = folder.join(if cfg!(windows) { format!("{name}.cmd") } else { name.to_owned() });
        std::fs::write(&file, "").unwrap();
        file
    }

    fn finders(home: &Path, more: &[(&str, &Path)]) -> Env {
        let mut pairs = vec![
            ("PATH".to_owned(), std::ffi::OsString::from(FINDERS)),
            ("HOME".to_owned(), home.as_os_str().to_owned()),
            ("USERPROFILE".to_owned(), home.as_os_str().to_owned()),
        ];
        pairs.extend(more.iter().map(|(name, value)| ((*name).to_owned(), value.as_os_str().to_owned())));
        Env::from_pairs(pairs)
    }

    #[test]
    fn with_the_finders_path_each_harness_is_found_where_its_installer_put_it() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let env = finders(home, &[]);
        for (name, folder) in [
            ("claude", home.join(".local").join("bin")),
            ("codex", home.join(".codex").join("bin")),
            ("muse", home.join(".local").join("bin")),
            ("agy", home.join(".local").join("bin")),
            ("devin", home.join(".local").join("bin")),
        ] {
            let file = put(&folder, name);
            assert_eq!(found(&env, name, &[]), Some(file), "{name}");
        }
        // Claude Code's old local install, and the common folders.
        let tmp = tempfile::tempdir().unwrap();
        let env = finders(tmp.path(), &[]);
        let claude = put(&tmp.path().join(".claude").join("local"), "claude");
        let pi = put(&tmp.path().join(".volta").join("bin"), "pi");
        assert_eq!((found(&env, "claude", &[]), found(&env, "pi", &[])), (Some(claude), Some(pi)));
    }

    #[test]
    fn homebrews_folder_is_looked_in_after_the_home_and_pis_managed_install_last() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let brew = tmp.path().join("brew");
        let env = finders(&home, &[]);
        let managed = put(&home.join(".pi").join("agent").join("bin"), "pi");
        assert_eq!(found(&env, "pi", std::slice::from_ref(&brew)), Some(managed));
        let homebrews = put(&brew, "pi");
        put(&brew, "codex");
        assert_eq!(
            found(&env, "pi", std::slice::from_ref(&brew)),
            Some(homebrews.clone()),
            "Homebrew's before the managed one"
        );
        let own = put(&home.join(".pi").join("bin"), "pi");
        assert_eq!(found(&env, "pi", std::slice::from_ref(&brew)), Some(own), "the home's before Homebrew's");
        assert_eq!(
            found(&env, "codex", std::slice::from_ref(&brew)),
            Some(brew.join(if cfg!(windows) { "codex.cmd" } else { "codex" }))
        );
        // Pi's agent folder where the person named another.
        let named = tmp.path().join("pi-agent");
        let env = finders(&tmp.path().join("other-home"), &[("PI_CODING_AGENT_DIR", &named)]);
        let pi = put(&named.join("bin"), "pi");
        assert_eq!(found(&env, "pi", &[]), Some(pi));
    }

    #[test]
    fn one_on_the_path_comes_first() {
        let tmp = tempfile::tempdir().unwrap();
        let on_path = tmp.path().join("on-path");
        let first = put(&on_path, "codex");
        put(&tmp.path().join(".codex").join("bin"), "codex");
        let env = Env::from_pairs([
            ("PATH", on_path.as_os_str().to_owned()),
            ("HOME", tmp.path().as_os_str().to_owned()),
            ("USERPROFILE", tmp.path().as_os_str().to_owned()),
        ]);
        assert_eq!(found(&env, "codex", &[]), Some(first));
        assert_eq!(found(&env, "nothing", &[]), None);
    }

    #[test]
    fn on_windows_npms_folder_and_muses_and_agys_own_are_looked_in() {
        if !cfg!(windows) {
            return;
        }
        let tmp = tempfile::tempdir().unwrap();
        let (appdata, local) = (tmp.path().join("Roaming"), tmp.path().join("Local"));
        let env = finders(&tmp.path().join("home"), &[("APPDATA", &appdata), ("LOCALAPPDATA", &local)]);
        let pi = put(&appdata.join("npm"), "pi");
        let muse = put(&local.join("Programs").join("muse"), "muse");
        let agy = put(&local.join("agy").join("bin"), "agy");
        assert_eq!(
            (found(&env, "pi", &[]), found(&env, "muse", &[]), found(&env, "agy", &[])),
            (Some(pi), Some(muse), Some(agy))
        );
    }
}
