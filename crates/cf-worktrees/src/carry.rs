use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use cf_base::env::Env;
use cf_process::Program;

use crate::git::{self, WorktreeError};

pub const MAX_CARRY_BYTES: u64 = 2 * 1024 * 1024 * 1024;
pub const MAX_CARRY_ENTRIES: usize = 50_000;

const DEFAULT_HARNESS_PATHS: &[&str] = &[
    ".claude/settings.local.json",
    ".mcp.json",
    ".pi",
    ".codex",
    ".agents",
    ".devin",
    ".cognition",
    "CLAUDE.md",
    "AGENTS.md",
];

/// A name from the top of a project, as it is spelled: only a slash at its end is dropped.
/// A file's name may begin or end with a space, and is then that name; a line of
/// `.worktreeinclude` is trimmed where it is read, and nowhere else. (Trimmed here too, a
/// lent file `draft ` that the worker had changed was compared as `draft`, which is not
/// there, and went with the copy: T-68.)
pub fn normalize_rel(raw: &str) -> Result<String, WorktreeError> {
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return Err(WorktreeError::InvalidPath("empty carry path".to_owned()));
    }
    let p = Path::new(trimmed);
    let mut parts = Vec::new();
    for comp in p.components() {
        match comp {
            Component::Normal(seg) => parts.push(seg.to_string_lossy().to_string()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(WorktreeError::InvalidPath(format!(
                    "unsafe relative path: {raw}"
                )));
            }
        }
    }
    if parts.is_empty() {
        return Err(WorktreeError::InvalidPath(format!(
            "empty normalized path: {raw}"
        )));
    }
    Ok(parts.join("/"))
}

/// A path from the top as it is named to the person: with `/` between its folders. Where
/// the system itself writes `\\` between folders it is turned; anywhere else a backslash is
/// a letter of the name, and stays.
fn as_named(rel: &Path) -> String {
    let named = rel.to_string_lossy();
    if cfg!(windows) {
        named.replace('\\', "/")
    } else {
        named.into_owned()
    }
}

pub fn is_carried(rel_path: &str, carried_paths: &[String]) -> bool {
    let clean = rel_path.trim_end_matches('/');
    carried_paths.iter().any(|carried| {
        let c = carried.trim_end_matches('/');
        clean == c
            || clean
                .strip_prefix(c)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

/// Whether the way to `rel` under `root` leads through a link: any folder on the way, not
/// `rel` itself. In a copy, what lies beyond a link is somewhere else, and is not the
/// board's to write into, to compare or to take away: a link in the project's commits to a
/// folder of the person's leads to that same folder from every copy. Reading through a link
/// in the project is another matter: what the person reaches there is theirs to lend.
pub fn passes_through_link(root: &Path, rel: &str) -> bool {
    let parts: Vec<&str> = rel.split('/').filter(|part| !part.is_empty()).collect();
    let mut at = root.to_path_buf();
    for part in &parts[..parts.len().saturating_sub(1)] {
        at.push(part);
        if fs::symlink_metadata(&at).is_ok_and(|meta| meta.file_type().is_symlink()) {
            return true;
        }
    }
    false
}

pub fn discover_carry_paths(project_dir: &Path) -> Result<Vec<String>, WorktreeError> {
    let mut candidates: BTreeSet<String> = BTreeSet::new();

    for &rel in DEFAULT_HARNESS_PATHS {
        let full = project_dir.join(rel);
        if full.exists() && !git::is_tracked(project_dir, rel) {
            candidates.insert(rel.to_owned());
        }
    }

    let include_file = project_dir.join(".worktreeinclude");
    if include_file.is_file() {
        let content = fs::read_to_string(&include_file)?;
        for line in content.lines() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let norm = normalize_rel(trimmed)?;
            let full = project_dir.join(&norm);
            if full.exists() && !git::is_tracked(project_dir, &norm) {
                candidates.insert(norm);
            }
        }
    }

    Ok(candidates.into_iter().collect())
}

pub fn copy_carried_paths(
    project_dir: &Path,
    worktree_dir: &Path,
    paths: &[String],
) -> Result<Vec<String>, WorktreeError> {
    let mut total_bytes: u64 = 0;
    let mut total_entries: usize = 0;
    let mut carried = Vec::new();

    for rel in paths {
        // Nothing is written through a link in the copy.
        if passes_through_link(worktree_dir, rel) {
            continue;
        }
        let src = project_dir.join(rel);
        let dst = worktree_dir.join(rel);
        let Ok(lent) = fs::symlink_metadata(&src) else {
            continue;
        };
        match fs::symlink_metadata(&dst) {
            Err(_) => {
                measure_tree(&src, &mut total_bytes, &mut total_entries)?;
                if let Some(parent) = dst.parent() {
                    fs::create_dir_all(parent)?;
                }
                clone_or_copy(&src, &dst)?;
                carried.push(rel.clone());
            }
            // A folder that is there already may be half of what was lent: a copying that
            // failed part of the way. What it lacks is copied; nothing in it is written over.
            Ok(there) if there.is_dir() && lent.is_dir() => {
                if fill_missing(&src, &dst, &mut total_bytes, &mut total_entries)? {
                    carried.push(rel.clone());
                }
            }
            Ok(_) => {}
        }
    }

    Ok(carried)
}

/// Copies into `dst` whatever `src` holds and `dst` does not, however far down. Says whether
/// anything was copied.
fn fill_missing(
    src: &Path,
    dst: &Path,
    total_bytes: &mut u64,
    total_entries: &mut usize,
) -> Result<bool, WorktreeError> {
    let mut copied = false;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let (from, to) = (entry.path(), dst.join(entry.file_name()));
        match fs::symlink_metadata(&to) {
            Err(_) => {
                measure_tree(&from, total_bytes, total_entries)?;
                clone_or_copy(&from, &to)?;
                copied = true;
            }
            Ok(there) if there.is_dir() && fs::symlink_metadata(&from)?.is_dir() => {
                copied |= fill_missing(&from, &to, total_bytes, total_entries)?;
            }
            Ok(_) => {}
        }
    }
    Ok(copied)
}

/// Writes one task copy's ignore file: the person's own global ignore lines, then the carried
/// paths. The file sits beside the copy, outside the project and outside the copy's own files;
/// nothing is written into the project's `.git`. Git reads it only when a program is started
/// with [`pane_git_env`](crate::WorktreeManager::pane_git_env).
pub fn write_copy_excludes(
    excludes_path: &Path,
    global_excludes: Option<&Path>,
    carried_paths: &[String],
) -> Result<(), WorktreeError> {
    let mut text = global_excludes
        .and_then(|own| fs::read_to_string(own).ok())
        .unwrap_or_default();
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    for rel in carried_paths {
        text.push('/');
        text.push_str(rel);
        text.push('\n');
    }
    if let Some(parent) = excludes_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(excludes_path, text)?;
    Ok(())
}

/// Writes one task copy's git config: the person's own global config files, included in the
/// order git reads them, then the copy's ignore file as `core.excludesFile`. A program started
/// in the copy is pointed at this file with the one variable `GIT_CONFIG_GLOBAL`, so git there
/// keeps everything the person set and leaves the carried files alone.
pub fn write_copy_git_config(
    config_path: &Path,
    persons_configs: &[PathBuf],
    excludes_path: &Path,
) -> Result<(), WorktreeError> {
    fn quoted(path: &Path) -> String {
        let text = path.to_string_lossy();
        format!("\"{}\"", text.replace('\\', "\\\\").replace('"', "\\\""))
    }
    let mut text = String::new();
    if !persons_configs.is_empty() {
        text.push_str("[include]\n");
        for own in persons_configs {
            text.push_str(&format!("\tpath = {}\n", quoted(own)));
        }
    }
    text.push_str(&format!("[core]\n\texcludesFile = {}\n", quoted(excludes_path)));
    if let Some(parent) = config_path.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(config_path, text)?;
    Ok(())
}

/// The person's own global git config files, in the order git reads them: the one
/// `GIT_CONFIG_GLOBAL` names when it is set, otherwise `git/config` in the config folder and
/// then `.gitconfig` in the home folder, each only when it is there.
pub fn users_global_git_configs(env: &Env) -> Vec<PathBuf> {
    if let Some(named) = env.path("GIT_CONFIG_GLOBAL") {
        return vec![named];
    }
    let config_folder = match env.path("XDG_CONFIG_HOME") {
        Some(config) => Some(config),
        None => env.user_home().map(|home| home.join(".config")),
    };
    let mut found = Vec::new();
    if let Some(folder) = config_folder {
        found.push(folder.join("git").join("config"));
    }
    if let Some(home) = env.user_home() {
        found.push(home.join(".gitconfig"));
    }
    found.retain(|file| file.is_file());
    found
}

/// The person's own global git ignore file, where git itself looks for it in `project_dir`:
/// `core.excludesFile` when it is set, otherwise git's default place when a file is there.
/// A copy's ignore file replaces this one for git started in the copy, so its lines are
/// repeated there.
pub fn users_global_excludes(env: &Env, project_dir: &Path) -> Option<PathBuf> {
    let mut ask = Program::new("git")
        .args(["config", "--type=path", "--get", "core.excludesFile"])
        .cwd(project_dir)
        .env("GIT_TERMINAL_PROMPT", "0");
    // Git answers for the environment it was handed down, not for one it finds by itself.
    for name in ["HOME", "XDG_CONFIG_HOME", "GIT_CONFIG_GLOBAL", "GIT_CONFIG_NOSYSTEM"] {
        if let Some(value) = env.os(name) {
            ask = ask.env(name, value);
        }
    }
    if let Ok(answer) = ask.output() {
        let named = String::from_utf8_lossy(&answer.stdout).trim().to_owned();
        if answer.success() && !named.is_empty() {
            return Some(PathBuf::from(named));
        }
    }
    let default = match env.path("XDG_CONFIG_HOME") {
        Some(config) => config.join("git").join("ignore"),
        None => env.user_home()?.join(".config").join("git").join("ignore"),
    };
    default.is_file().then_some(default)
}

/// What in the files lent to a copy is new there, or is no longer as the project has it.
/// Those exist nowhere else, and would go with the copy.
///
/// Every lent path is looked at, whether git ignores it or not. Git's ignore rules say what
/// does not belong in a commit; they do not say what may be thrown away.
pub fn changed_since_lent(
    project_dir: &Path,
    worktree_dir: &Path,
    carried_paths: &[String],
) -> Result<Vec<String>, WorktreeError> {
    let mut changed = Vec::new();
    for rel in carried_paths {
        let norm = normalize_rel(rel)?;
        // What lies beyond a link is not in the copy, and does not go with it.
        if passes_through_link(worktree_dir, &norm) {
            continue;
        }
        collect_changed(project_dir, worktree_dir, Path::new(&norm), &mut changed)?;
    }
    changed.sort();
    changed.dedup();
    Ok(changed)
}

fn collect_changed(
    project_dir: &Path,
    worktree_dir: &Path,
    rel: &Path,
    changed: &mut Vec<String>,
) -> Result<(), WorktreeError> {
    let in_copy = worktree_dir.join(rel);
    // The file itself is looked at, never what a link points to.
    let Ok(now) = fs::symlink_metadata(&in_copy) else {
        // Gone from the copy: nothing there to lose.
        return Ok(());
    };
    let lent = project_dir.join(rel);
    if now.is_dir() {
        // A folder is something too: one that stands where the project has a file or a link,
        // or that other people may enter than before, is no longer as it was lent, with
        // nothing in it or not. One the project has nothing for is new, and is whatever it
        // holds: an empty one holds nothing to lose.
        if fs::symlink_metadata(&lent).is_ok_and(|orig| !orig.is_dir() || !same_mode(&orig, &now)) {
            changed.push(as_named(rel));
        }
        for entry in fs::read_dir(&in_copy)? {
            collect_changed(project_dir, worktree_dir, &rel.join(entry?.file_name()), changed)?;
        }
        return Ok(());
    }
    let same = as_the_project_has_it(&lent, &in_copy, &now);
    if !same {
        changed.push(as_named(rel));
    }
    Ok(())
}

/// Whether a file or link of a copy's is as the project has it under that name: the same
/// bytes and the same people allowed, or a link with the same text. `now` is what the
/// copy's is, looked at without following a link.
fn as_the_project_has_it(lent: &Path, in_copy: &Path, now: &fs::Metadata) -> bool {
    fs::symlink_metadata(lent).is_ok_and(|orig| {
        if orig.file_type().is_symlink() || now.file_type().is_symlink() {
            // A link is what it points to by name, not the bytes found there.
            orig.file_type().is_symlink()
                && now.file_type().is_symlink()
                && fs::read_link(lent).ok() == fs::read_link(in_copy).ok()
        } else {
            orig.is_file()
                && now.is_file()
                && orig.len() == now.len()
                && same_mode(&orig, now)
                && fs::read(lent).is_ok_and(|orig| fs::read(in_copy).is_ok_and(|now| now == orig))
        }
    })
}

/// Whether two files may be read, written and run by the same people: making a script
/// runnable is a change like any other. The nine bits are compared, and the one beside them
/// that lending hands over as it is ("only the owner removes"). The other two ("run as its
/// owner", "as its group") the system may drop when a file is copied to where its group
/// cannot be kept: compared, they would make an untouched copy look changed.
#[cfg(unix)]
fn same_mode(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt;
    a.permissions().mode() & 0o1777 == b.permissions().mode() & 0o1777
}

#[cfg(not(unix))]
fn same_mode(a: &fs::Metadata, b: &fs::Metadata) -> bool {
    a.permissions().readonly() == b.permissions().readonly()
}

/// Sets the lent files of a copy aside: each lent name is moved, whole and under its own
/// name, out of the copy and into `aside`, a folder beside the copy on the same disk.
///
/// Moved, not deleted: git would stop at a lent folder that is closed to writing, so they
/// have to be out of the copy before git is asked to remove it; and git may still refuse.
/// A file that was moved is the same file: a save that landed in it before it was moved is
/// in it where it is now, to be compared there, and it goes back as it is with
/// [`bring_back`]. (Deleted first, a save made while the others were being deleted went
/// with it, and a copy that stayed after all was given the project's files, also one its
/// worker had taken out: T-71.)
///
/// Nothing is moved through a link: what lies beyond one is somewhere else. On an error
/// what was moved so far is where it was moved to.
pub fn set_aside(worktree_dir: &Path, aside: &Path, carried_paths: &[String]) -> Result<(), WorktreeError> {
    for rel in carried_paths {
        let norm = normalize_rel(rel)?;
        if passes_through_link(worktree_dir, &norm) {
            continue;
        }
        let from = worktree_dir.join(&norm);
        // The thing itself, never what a link points to: a link that leads nowhere is there.
        if fs::symlink_metadata(&from).is_err() {
            continue;
        }
        let to = aside.join(&norm);
        if fs::symlink_metadata(&to).is_ok() {
            return Err(WorktreeError::InvalidPath(format!(
                "{} is there already: something was set aside under that name before",
                to.display()
            )));
        }
        if let Some(parent) = to.parent() {
            fs::create_dir_all(parent)?;
        }
        moved(&from, &to)?;
    }
    Ok(())
}

/// Puts back into a copy what was set aside from it: each thing under its own name, where
/// the copy has nothing under that name. Where the copy has a folder under a name that a
/// folder was set aside under, what is in the one set aside goes back into it the same
/// way. What the copy has something else under stays in the copy, and the one set aside
/// stays where it is: those names are returned. The folder they were set aside in goes
/// when it is empty. Nothing is written over and nothing is deleted.
pub fn bring_back(worktree_dir: &Path, aside: &Path) -> Result<Vec<String>, WorktreeError> {
    let mut taken = Vec::new();
    if fs::symlink_metadata(aside).is_ok() {
        bring_back_under(worktree_dir, aside, Path::new(""), &mut taken)?;
    }
    taken.sort();
    Ok(taken)
}

fn bring_back_under(worktree_dir: &Path, aside: &Path, rel: &Path, taken: &mut Vec<String>) -> Result<(), WorktreeError> {
    for entry in fs::read_dir(aside.join(rel))? {
        let name = rel.join(entry?.file_name());
        let (from, to) = (aside.join(&name), worktree_dir.join(&name));
        match fs::symlink_metadata(&to) {
            Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => {
                if let Some(parent) = to.parent() {
                    fs::create_dir_all(parent)?;
                }
                moved(&from, &to)?;
            }
            Ok(there) if there.is_dir() && fs::symlink_metadata(&from)?.is_dir() => {
                bring_back_under(worktree_dir, aside, &name, taken)?;
            }
            Ok(_) => taken.push(as_named(&name)),
            Err(why) => return Err(why.into()),
        }
    }
    // Only when it is empty: git's `remove_dir` takes nothing with it.
    let _ = fs::remove_dir(aside.join(rel));
    Ok(())
}

/// What is set aside in `aside`, each thing by the name at its top.
pub fn set_aside_there(aside: &Path) -> Result<Vec<String>, WorktreeError> {
    let mut names = Vec::new();
    match fs::read_dir(aside) {
        Ok(entries) => {
            for entry in entries {
                names.push(entry?.file_name().to_string_lossy().into_owned());
            }
        }
        Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => {}
        Err(why) => return Err(why.into()),
    }
    names.sort();
    Ok(names)
}

/// Removes what was set aside from a copy that is gone, **file by file**: each file and
/// link is compared with the project's and removed at once when it is as the project has
/// it. One that is not stays where it is, and its name is returned. Folders go when they
/// are empty; the one they were set aside in too.
///
/// One at a time, because a program may have a lent file open and write to it at any
/// moment. Compared all together and removed all together afterwards, a save through an
/// open file after its own comparison went with the rest: with many lent files, for as
/// long as the others took (T-74). Here a file is read, looked at once more for a change
/// made during the read, and removed in the same breath.
pub fn drop_what_is_as_the_project_has_it(project_dir: &Path, aside: &Path) -> Result<Vec<String>, WorktreeError> {
    let mut kept = Vec::new();
    if fs::symlink_metadata(aside).is_err() {
        return Ok(kept);
    }
    drop_under(project_dir, aside, Path::new(""), &mut kept)?;
    kept.sort();
    match fs::remove_dir(aside) {
        Ok(()) => {}
        // It holds what was kept. With nothing kept, it should have gone.
        Err(_) if !kept.is_empty() => {}
        Err(why) => return Err(why.into()),
    }
    Ok(kept)
}

fn drop_under(project_dir: &Path, aside: &Path, rel: &Path, kept: &mut Vec<String>) -> Result<(), WorktreeError> {
    let at = aside.join(rel);
    let before = fs::symlink_metadata(&at)?;
    if before.is_dir() {
        // A folder lent as one nobody may write to is set aside as such.
        open_to_its_owner(&at, &before);
        for entry in fs::read_dir(&at)? {
            drop_under(project_dir, aside, &rel.join(entry?.file_name()), kept)?;
        }
        // Only when it is empty: a folder is nothing to lose, and one the board made to
        // set a file aside under is no reason to keep anything. One that stays, for what
        // it still holds, is closed again as it was lent (T-76).
        if !rel.as_os_str().is_empty() && fs::remove_dir(&at).is_err() {
            let _ = fs::set_permissions(&at, before.permissions());
        }
        return Ok(());
    }
    if shown_as_the_project_has_it(&project_dir.join(rel), &at, &before, &|| {}) {
        fs::remove_file(&at)?;
    } else {
        kept.push(as_named(rel));
    }
    Ok(())
}

/// Whether a set-aside file is as the project has it, and neither was written to while
/// the two were read: each is looked at once more after the comparison. A save that
/// replaces the project's file is the person's newer text, and the one set aside is then
/// the last of the older (T-76).
///
/// `meanwhile` is called between the comparison and the second looks: nothing, but in the
/// tests, where it does what another program might at that moment.
fn shown_as_the_project_has_it(the_projects: &Path, at: &Path, before: &fs::Metadata, meanwhile: &dyn Fn()) -> bool {
    let the_projects_before = fs::symlink_metadata(the_projects).ok();
    let as_lent = as_the_project_has_it(the_projects, at, before);
    meanwhile();
    as_lent
        && fs::symlink_metadata(at).is_ok_and(|after| same_file_untouched(before, &after))
        && the_projects_before
            .zip(fs::symlink_metadata(the_projects).ok())
            .is_some_and(|(was, is)| same_file_untouched(&was, &is))
}

/// Whether two looks at a path found one file that nothing wrote to in between: as long,
/// and, where the system tells them, the same file by its number and unchanged by the
/// time the system itself keeps of a change, which a writer cannot set back (the time a
/// file says it was modified at can be: `touch -r`, a tool that keeps times).
#[cfg(unix)]
fn same_file_untouched(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    before.len() == after.len()
        && before.ino() == after.ino()
        && before.mtime() == after.mtime()
        && before.mtime_nsec() == after.mtime_nsec()
        && before.ctime() == after.ctime()
        && before.ctime_nsec() == after.ctime_nsec()
}

#[cfg(not(unix))]
fn same_file_untouched(before: &fs::Metadata, after: &fs::Metadata) -> bool {
    before.len() == after.len() && before.modified().ok() == after.modified().ok()
}

/// Lets a folder be emptied by its owner, the folder alone.
#[cfg(unix)]
fn open_to_its_owner(dir: &Path, meta: &fs::Metadata) {
    use std::os::unix::fs::PermissionsExt;
    let mode = meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(mode | 0o700));
    }
}

#[cfg(not(unix))]
fn open_to_its_owner(_dir: &Path, _meta: &fs::Metadata) {}

/// Removes everything that was set aside, with the folder it was set aside in: for a copy
/// removed on the person's word, with what it holds.
pub fn drop_all_set_aside(aside: &Path) -> Result<(), WorktreeError> {
    if fs::symlink_metadata(aside).is_err() {
        return Ok(());
    }
    make_removable(aside);
    Ok(fs::remove_dir_all(aside)?)
}

/// Moves one file, link or folder to another folder on the same disk, under its name. A
/// folder closed to writing cannot be given another parent on every system: it is opened
/// to its owner for the move, and closed again as it was, wherever it then is.
fn moved(from: &Path, to: &Path) -> std::io::Result<()> {
    match fs::rename(from, to) {
        #[cfg(unix)]
        Err(denied) if denied.kind() == std::io::ErrorKind::PermissionDenied => {
            use std::os::unix::fs::PermissionsExt;
            let meta = fs::symlink_metadata(from)?;
            if !meta.is_dir() {
                return Err(denied);
            }
            let mode = meta.permissions().mode();
            fs::set_permissions(from, fs::Permissions::from_mode(mode | 0o200))?;
            let done = fs::rename(from, to);
            let _ = fs::set_permissions(if done.is_ok() { to } else { from }, fs::Permissions::from_mode(mode));
            done
        }
        done => done,
    }
}

/// Lets a folder, and every folder in it, be emptied by its owner. A folder lent as one
/// nobody may write to is in the copy as such, and could not be taken away otherwise.
#[cfg(unix)]
fn make_removable(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let Ok(meta) = fs::symlink_metadata(dir) else {
        return;
    };
    if !meta.is_dir() {
        return;
    }
    let mode = meta.permissions().mode();
    if mode & 0o700 != 0o700 {
        let _ = fs::set_permissions(dir, fs::Permissions::from_mode(mode | 0o700));
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            make_removable(&entry.path());
        }
    }
}

#[cfg(not(unix))]
fn make_removable(_dir: &Path) {}

fn measure_tree(
    path: &Path,
    total_bytes: &mut u64,
    total_entries: &mut usize,
) -> Result<(), WorktreeError> {
    let meta = fs::symlink_metadata(path)?;
    *total_entries = total_entries.saturating_add(1);
    if *total_entries > MAX_CARRY_ENTRIES {
        return Err(WorktreeError::CarryLimit(format!(
            "exceeded {MAX_CARRY_ENTRIES} entries while preparing worktree"
        )));
    }
    if meta.is_file() {
        *total_bytes = total_bytes.saturating_add(meta.len());
        if *total_bytes > MAX_CARRY_BYTES {
            return Err(WorktreeError::CarryLimit(format!(
                "exceeded {MAX_CARRY_BYTES} bytes while preparing worktree"
            )));
        }
        return Ok(());
    }
    if meta.is_dir() {
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            measure_tree(&entry.path(), total_bytes, total_entries)?;
        }
    }
    Ok(())
}

fn clone_or_copy(src: &Path, dst: &Path) -> Result<(), WorktreeError> {
    #[cfg(target_os = "macos")]
    {
        // Prefer instant APFS copy-on-write clone; fall back cleanly if cross-volume or non-APFS.
        // `-p`: as it is, whoever may read, write and run it included. Without it a folder,
        // and a file that could not be cloned, is made as a new one would be, and is then
        // not what was lent.
        let cloned = Program::new("/bin/cp")
            .arg("-cRp")
            .arg(src)
            .arg(dst)
            .output();
        if matches!(cloned, Ok(done) if done.success()) {
            return Ok(());
        }
    }
    copy_recursive(src, dst)
}

/// Copies a file, a folder with everything in it, or a link, as it is: a link stays a link,
/// and a folder may be entered by whoever could before. Anything else (a pipe, a device) is
/// not something a project lends, and is an error, not a silent gap.
fn copy_recursive(src: &Path, dst: &Path) -> Result<(), WorktreeError> {
    let meta = fs::symlink_metadata(src)?;
    if meta.is_file() {
        fs::copy(src, dst)?;
        // With the time it was last written to, where the copying did not keep it: a look
        // takes a lent file of the same length and time as untouched, and reads the rest.
        // Where it cannot be set, the file is only read once more than it had to be.
        if let (Ok(when), Ok(copied)) = (meta.modified(), fs::File::options().write(true).open(dst)) {
            let _ = copied.set_modified(when);
        }
        return Ok(());
    }
    if meta.is_dir() {
        fs::create_dir_all(dst)?;
        for entry in fs::read_dir(src)? {
            let entry = entry?;
            copy_recursive(&entry.path(), &dst.join(entry.file_name()))?;
        }
        // Last, so that a folder nobody may write to can still be filled.
        fs::set_permissions(dst, meta.permissions())?;
        return Ok(());
    }
    if meta.file_type().is_symlink() {
        return copy_link(src, dst);
    }
    Err(WorktreeError::InvalidPath(format!(
        "{} is neither a file, a folder nor a link",
        src.display()
    )))
}

#[cfg(unix)]
fn copy_link(src: &Path, dst: &Path) -> Result<(), WorktreeError> {
    std::os::unix::fs::symlink(fs::read_link(src)?, dst)?;
    Ok(())
}

#[cfg(not(unix))]
fn copy_link(src: &Path, _dst: &Path) -> Result<(), WorktreeError> {
    Err(WorktreeError::InvalidPath(format!(
        "{} is a link, which cannot be lent here",
        src.display()
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_set_aside_file_goes_only_when_neither_it_nor_the_projects_was_written_to_meanwhile() {
        let tmp = tempfile::tempdir().unwrap();
        let (the_projects, aside) = (tmp.path().join("project-note"), tmp.path().join("aside-note"));
        let both = || {
            fs::write(&the_projects, "lent\n").unwrap();
            fs::write(&aside, "lent\n").unwrap();
            fs::symlink_metadata(&aside).unwrap()
        };
        // As the project has it, and nothing written meanwhile.
        let before = both();
        assert!(shown_as_the_project_has_it(&the_projects, &aside, &before, &|| {}));
        // The person saves the project's file meanwhile, as an editor does: a new file
        // under the old name. The one set aside is the last of the older text (T-76).
        let before = both();
        assert!(!shown_as_the_project_has_it(&the_projects, &aside, &before, &|| {
            let new = tmp.path().join("project-note.new");
            fs::write(&new, "newer\n").unwrap();
            fs::rename(&new, &the_projects).unwrap();
        }));
        // The same length written into the one set aside meanwhile.
        let before = both();
        assert!(!shown_as_the_project_has_it(&the_projects, &aside, &before, &|| fs::write(&aside, "LENT\n").unwrap()));
        // Not as the project has it.
        let before = both();
        fs::write(&the_projects, "other\n").unwrap();
        assert!(!shown_as_the_project_has_it(&the_projects, &aside, &before, &|| {}));
    }

    #[test]
    fn the_persons_global_ignore_file_is_found_where_git_itself_looks() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project");
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&project).unwrap();
        git::run_git(&project, &["init", "-q", "-b", "main"]).unwrap();

        // A global git config of the test's own, so the machine's is never asked.
        let global_config = tmp.path().join("global.gitconfig");
        fs::write(&global_config, "").unwrap();
        let env = Env::from_pairs([
            ("HOME", home.clone().into_os_string()),
            ("GIT_CONFIG_GLOBAL", global_config.clone().into_os_string()),
            ("GIT_CONFIG_NOSYSTEM", "1".into()),
        ]);

        // Nothing named and no file in git's default place: there is none.
        assert_eq!(users_global_excludes(&env, &project), None);

        // A file in git's default place is the one.
        let default = home.join(".config").join("git").join("ignore");
        fs::create_dir_all(default.parent().unwrap()).unwrap();
        fs::write(&default, ".DS_Store\n").unwrap();
        assert_eq!(users_global_excludes(&env, &project), Some(default));

        // A file the person's config names wins, with `~` read as their home folder.
        fs::write(&global_config, "[core]\n\texcludesFile = ~/my.ignore\n").unwrap();
        assert_eq!(
            users_global_excludes(&env, &project),
            Some(home.join("my.ignore"))
        );
    }

    #[test]
    fn the_persons_global_git_configs_are_found_in_the_order_git_reads_them() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        fs::create_dir_all(home.join(".config").join("git")).unwrap();
        let env = Env::from_pairs([("HOME", home.clone().into_os_string())]);

        // Neither file is there: nothing to include.
        assert!(users_global_git_configs(&env).is_empty());

        // Both are there: the config folder's first, the home folder's second.
        let in_config = home.join(".config").join("git").join("config");
        let in_home = home.join(".gitconfig");
        fs::write(&in_config, "").unwrap();
        fs::write(&in_home, "").unwrap();
        assert_eq!(
            users_global_git_configs(&env),
            vec![in_config.clone(), in_home.clone()]
        );

        // A file the person named for git stands in for both.
        let named = tmp.path().join("named.gitconfig");
        let env = Env::from_pairs([
            ("HOME", home.into_os_string()),
            ("GIT_CONFIG_GLOBAL", named.clone().into_os_string()),
        ]);
        assert_eq!(users_global_git_configs(&env), vec![named]);
    }

    #[test]
    fn a_copys_git_config_includes_the_persons_own_and_names_its_ignore_file() {
        let tmp = tempfile::tempdir().unwrap();
        let written = tmp.path().join("copies").join("demo").join("T-1.gitconfig");
        let own = tmp.path().join("own \"quoted\".gitconfig");
        write_copy_git_config(
            &written,
            std::slice::from_ref(&own),
            &tmp.path().join("T-1.excludes"),
        )
        .unwrap();
        let text = fs::read_to_string(&written).unwrap();
        assert!(text.starts_with("[include]\n\tpath = \""), "{text}");
        assert!(text.contains("own \\\"quoted\\\".gitconfig"), "{text}");
        assert!(text.contains("[core]\n\texcludesFile = \""), "{text}");

        // Git itself reads it: the ignore file is the one it names.
        let asked = Program::new("git")
            .args(["config", "--file"])
            .arg(&written)
            .args(["--get", "core.excludesFile"])
            .output()
            .unwrap();
        assert!(asked.success());
        assert!(String::from_utf8_lossy(&asked.stdout).trim().ends_with("T-1.excludes"));
    }

    #[test]
    fn a_copys_ignore_file_repeats_the_persons_lines_then_names_the_carried_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let own = tmp.path().join("own.ignore");
        fs::write(&own, ".DS_Store").unwrap();
        let written = tmp.path().join("copies").join("demo").join("T-1.excludes");

        write_copy_excludes(&written, Some(&own), &[".env.local".into(), ".pi".into()]).unwrap();
        assert_eq!(
            fs::read_to_string(&written).unwrap(),
            ".DS_Store\n/.env.local\n/.pi\n"
        );

        // A global file that is named but not there adds nothing and is no error.
        write_copy_excludes(&written, Some(&tmp.path().join("gone")), &["CLAUDE.md".into()])
            .unwrap();
        assert_eq!(fs::read_to_string(&written).unwrap(), "/CLAUDE.md\n");
    }

    #[cfg(unix)]
    #[test]
    fn the_plain_copy_hands_over_links_as_links_and_folders_as_they_are() {
        // The way of copying that is used where the system's own cannot be: a link stays a
        // link, named as it was, and a folder may be entered by whoever could before.
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        fs::create_dir_all(src.join("shared")).unwrap();
        fs::write(src.join("shared/list"), "x\n").unwrap();
        fs::set_permissions(src.join("shared/list"), fs::Permissions::from_mode(0o666)).unwrap();
        fs::set_permissions(src.join("shared"), fs::Permissions::from_mode(0o777)).unwrap();
        symlink("shared/list", src.join("latest")).unwrap();
        symlink("nowhere", src.join("dangling")).unwrap();

        let dst = tmp.path().join("dst");
        copy_recursive(&src, &dst).unwrap();
        let mode = |at: &Path| fs::symlink_metadata(at).unwrap().permissions().mode() & 0o777;
        assert_eq!(fs::read_link(dst.join("latest")).unwrap(), Path::new("shared/list"));
        assert_eq!(fs::read_link(dst.join("dangling")).unwrap(), Path::new("nowhere"));
        assert_eq!(mode(&dst.join("shared")), 0o777);
        assert_eq!(mode(&dst.join("shared/list")), 0o666);
        assert_eq!(fs::read_to_string(dst.join("shared/list")).unwrap(), "x\n");
    }
}
