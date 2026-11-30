use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use cf_proto::{AcceptOutcome, FileChange, FileChangeKind, RemoveOutcome, WorktreeDiff, WorktreeRecord};

use crate::carry;
use crate::git::{self, MergeDryRun, WorktreeError};

/// What an accept is about to put into the project, once every check has passed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merging {
    /// The copy's commit that goes in.
    pub commit: String,
    /// The project's branch it goes into: the one checked out.
    pub branch: String,
}

/// A task's work as one look found it, and what an accept would make of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Look {
    /// The tree a commit of the copy would hold now.
    pub tree: String,
    /// The copy's last commit: the history the work comes with.
    pub copy_head: String,
    /// The commit the project has checked out: what the work would be merged into.
    pub ours: String,
    /// The tree the merge would make; `None` when the two conflict.
    pub merged: Option<String>,
    /// Where they conflict.
    pub conflicts: Vec<String>,
    /// The name of the look: of that merge, on the project's commit, for the task and the
    /// branch it would go into. Given with an accept, it is what is merged.
    pub name: String,
    /// What the work holds under names that are only lent: no merge was run for such
    /// work, and none of it is drawn.
    pub held: Vec<String>,
    /// A hint, and no more: changed files of the work that have, in the copy's folder, the
    /// very bytes of a lent file, each as it is said (where, and which lent file's). They
    /// are shown with the rest, and nothing is refused for them.
    pub same_bytes: Vec<String>,
    /// Lent files that are not as the project has them now: left out of the work, as
    /// every lent file is, and said so.
    pub lent_changed: Vec<String>,
    /// How many lent files, written to since they were lent and of the same length still,
    /// were not read at this look to see whether what they hold changed.
    pub lent_not_read_for_changes: usize,
    /// Names lent to the copy under which the project now tracks a file of its own that
    /// the copy has not taken: the copy's lent file of that name stays out of the work,
    /// and what a merge puts under that name is the project's own file.
    pub lent_names_the_project_tracks: Vec<String>,
    /// Lent files and folders that could not be looked at.
    pub lent_not_looked_at: Vec<String>,
    /// Why the copy is not accepted as it stands, when it has the project's own branch
    /// checked out: see [`WorktreeManager::on_the_projects_branch`].
    pub on_the_projects_branch: Option<String>,
}

/// What is lent in a copy, now: the one answer that staging, the look, the accept and the
/// cleanup go by.
///
/// The names that were lent are written down when the copy is made, and that list goes
/// stale both ways: a lent file is moved, or the project comes to track the name. So the
/// list is not gone by directly anywhere.
///
/// - **A path under a lent name is a loan** unless a commit the copy and the project both
///   have tracks it. Then the project published it and the copy took it: it is the
///   project's file, its changes are the work's, and no cleanup takes it away.
/// - **Only the name decides.** The board does not stage a path under a lent name, and an
///   accept refuses work that holds one, saying the name.
/// - **The same bytes somewhere else are a hint.** A changed file of the work that has, in
///   the copy's folder, the very bytes of a lent file is said at the look, and shown: the
///   board cannot tell a copy of a lent file from a file made apart, and after six looks
///   that each found another way past a refusal, it no longer refuses on a guess.
struct Lent {
    names: Vec<String>,
    /// The files under those names that a commit both have tracks.
    given: HashSet<String>,
    /// The files under those names that the project's commit tracks and the copy has not
    /// taken: files of the project's own, under a name that is still lent in the copy.
    the_projects_own: HashSet<String>,
}

/// One lent thing as it is on disk now, in the copy or in the project's folder: a file or
/// a link, by its own path from the top.
struct LentFile {
    name: String,
    at: PathBuf,
    /// How long it is: a file's bytes, or the bytes of the name a link holds.
    len: u64,
    link: bool,
    /// Who may read, write and run it: the bits that lending hands over as they are.
    mode: u32,
    /// When it was last written to, as the system tells it: lending hands that over too.
    modified: Option<std::time::SystemTime>,
    /// In the copy's folder; else in the project's.
    in_copy: bool,
    /// What it holds, in short: read once, the first time it is compared with something
    /// as long. `None` inside when it could not be read.
    print: std::cell::OnceCell<Option<u64>>,
}

fn in_short(bytes: &[u8]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// The bytes of the name a link holds, as they are: a name need not be text.
fn link_bytes(at: &Path) -> Option<Vec<u8>> {
    let to = fs::read_link(at).ok()?;
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        Some(to.as_os_str().as_bytes().to_vec())
    }
    #[cfg(not(unix))]
    {
        Some(to.to_string_lossy().into_owned().into_bytes())
    }
}

impl LentFile {
    /// What it holds: a file's bytes, or the bytes of the name a link holds.
    fn bytes(&self) -> Option<Vec<u8>> {
        if self.link {
            link_bytes(&self.at)
        } else {
            fs::read(&self.at).ok()
        }
    }

    fn print(&self) -> Option<u64> {
        *self.print.get_or_init(|| self.bytes().map(|bytes| in_short(&bytes)))
    }
}

/// How much of the lent files is read, at one look, to say which of them are not as the
/// project has them: a look is taken often, and what is lent may be large.
///
/// A lent file that is, in the copy and in the project, of one length and mode and **was
/// last written to at the same moment** is taken as untouched and not read, as git takes a
/// file in a checkout by its times: lending hands a file over with its times. Of those
/// written to since, no more than this much is read at a look; **how many were not read is
/// said**. The cleanup of a copy reads every one before anything is removed.
const LENT_COMPARED_AT_A_LOOK: u64 = 8 * 1024 * 1024;
/// And of no more than this many files: opening a file costs more than its bytes.
const LENT_FILES_COMPARED_AT_A_LOOK: usize = 256;
/// How many changed lent files a look's note names; of the rest it says how many they are.
/// (A harness may write a great many files into a folder that is lent.)
const LENT_NAMED_IN_A_NOTE: usize = 20;

/// The lent files that are not, in the copy, as the project has them now: one that is in
/// only one of the two, one of another kind, length or mode, a link that says something
/// else, and a file written to since whose bytes differ. And how many of those written to
/// since were not read: no more than `bytes` of them are read, and no more than `files`.
///
/// Third, those that could not be read to be compared: said as that, and not as changed.
///
/// `not_looked_at` are the lent files and folders that could not be looked at: a file
/// under one of them is not said to be missing from the side where it could not be seen.
fn lent_not_as_the_project_has_them(
    lent: &[LentFile],
    not_looked_at: &[String],
    bytes: u64,
    files: usize,
) -> (Vec<String>, usize, Vec<String>) {
    let (mut left, mut files_left) = (bytes, files);
    let (mut not_as, mut not_read): (Vec<String>, usize) = (Vec::new(), 0);
    let mut could_not_compare: Vec<String> = Vec::new();
    let side = |in_copy: bool| -> HashMap<&str, &LentFile> {
        lent.iter()
            .filter(|file| file.in_copy == in_copy)
            .map(|file| (file.name.as_str(), file))
            .collect()
    };
    let (in_copy, in_project) = (side(true), side(false));
    // `None`: one of the two could not be read. Whether they differ is not known.
    let differ = |one: &LentFile, other: &LentFile| match (one.bytes(), other.bytes()) {
        (Some(one), Some(other)) => Some(one != other),
        _ => None,
    };
    let mut names: Vec<&str> = in_copy.keys().chain(in_project.keys()).copied().collect();
    names.sort_unstable();
    names.dedup();
    for name in names {
        let differs = match (in_copy.get(name).copied(), in_project.get(name).copied()) {
            // Under something that could not be looked at: not known, and said already.
            (None, _) | (_, None) if not_looked_at.iter().any(|at| name == at || name.starts_with(&format!("{at}/"))) => {
                Some(false)
            }
            // Taken away in the copy (or made a folder there), or new in one of the two.
            (None, _) | (_, None) => Some(true),
            (Some(mine), Some(lent)) if lent.link != mine.link || lent.len != mine.len || lent.mode != mine.mode => Some(true),
            // A link is what it says, and that is short: always read.
            (Some(mine), Some(lent)) if mine.link => differ(lent, mine),
            (Some(mine), Some(lent)) if lent.modified.is_some() && lent.modified == mine.modified => Some(false),
            (Some(mine), Some(lent)) if mine.len <= left && files_left > 0 => {
                left -= mine.len;
                files_left -= 1;
                differ(lent, mine)
            }
            (Some(_), Some(_)) => {
                not_read += 1;
                Some(false)
            }
        };
        match differs {
            Some(true) => not_as.push(name.to_owned()),
            Some(false) => {}
            None => could_not_compare.push(name.to_owned()),
        }
    }
    (not_as, not_read, could_not_compare)
}

impl Lent {
    /// Read from the copy and the project as they stand. Whatever cannot be read leaves a
    /// name lent: the careful side.
    fn read(project_dir: &Path, copy_path: &Path, record: &WorktreeRecord) -> Self {
        let (mut given, mut the_projects_own) = (HashSet::new(), HashSet::new());
        if !record.carried_paths.is_empty() {
            if let Ok(ours) = git::rev_parse_head(project_dir) {
                let common = git::run_git_text(copy_path, &["merge-base", "--all", &ours, "HEAD"]);
                for commit in common.unwrap_or_default().lines().map(str::trim).filter(|line| !line.is_empty()) {
                    given.extend(git::files_in(copy_path, commit, &record.carried_paths).unwrap_or_default());
                }
                the_projects_own = git::files_in(copy_path, &ours, &record.carried_paths)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|path| !given.contains(path))
                    .collect();
            }
        }
        Self {
            names: record.carried_paths.clone(),
            given,
            the_projects_own,
        }
    }

    /// Whether this path is a loan in the copy now.
    fn is(&self, path: &str) -> bool {
        carry::is_carried(path, &self.names) && !self.given.contains(path.trim_end_matches('/'))
    }

    /// The lent files and links there are now, under the lent names, in the copy and in
    /// the project's folder; and what could not be looked at. A link is never followed,
    /// and each is listed once, however the lent names lie inside one another. A file the
    /// project gave the copy through git is not among them, and neither, on the project's
    /// side, is a file of the project's own that it now tracks under a lent name.
    fn files(&self, project_dir: &Path, copy_path: &Path) -> (Vec<LentFile>, Vec<String>) {
        let (mut files, mut not_looked_at) = (Vec::new(), Vec::new());
        for root in [copy_path, project_dir] {
            let in_copy = root == copy_path;
            let mut looked: HashSet<String> = HashSet::new();
            // Folder by folder, with no end to how far down.
            let mut to_look: Vec<String> = self.names.iter().map(|name| name.trim_end_matches('/').to_owned()).collect();
            while let Some(name) = to_look.pop() {
                if !looked.insert(name.clone()) {
                    continue;
                }
                let at = root.join(&name);
                let found = match fs::symlink_metadata(&at) {
                    Ok(found) => found,
                    Err(gone) if gone.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(_) => {
                        not_looked_at.push(name);
                        continue;
                    }
                };
                if found.is_dir() {
                    match fs::read_dir(&at) {
                        Ok(inside) => to_look.extend(
                            inside
                                .flatten()
                                .map(|entry| format!("{name}/{}", entry.file_name().to_string_lossy())),
                        ),
                        Err(_) => not_looked_at.push(name),
                    }
                } else if self.is(&name)
                    && (found.is_file() || found.file_type().is_symlink())
                    && (in_copy || !self.the_projects_own.contains(&name))
                {
                    // (A file or a link: nothing else that a folder may hold is read.)
                    let link = found.file_type().is_symlink();
                    let len = if link {
                        link_bytes(&at).map_or(0, |to| to.len() as u64)
                    } else {
                        found.len()
                    };
                    files.push(LentFile {
                        name,
                        at,
                        len,
                        link,
                        mode: mode_of(&found),
                        modified: found.modified().ok(),
                        in_copy,
                        print: std::cell::OnceCell::new(),
                    });
                }
            }
        }
        not_looked_at.sort();
        not_looked_at.dedup();
        (files, not_looked_at)
    }

    /// What is lent still, each by a name the lending and the cleanup take: a lent name
    /// whole, when nothing under it was given to the copy by the project; else each file
    /// and link under it that is lent still, by itself.
    fn names_now(&self, project_dir: &Path, copy_path: &Path) -> Vec<String> {
        let mut now = Vec::new();
        let mut files: Option<Vec<LentFile>> = None;
        for name in &self.names {
            let whole = std::slice::from_ref(name);
            if !self.given.iter().any(|given| carry::is_carried(given, whole)) {
                now.push(name.clone());
                continue;
            }
            let files = files.get_or_insert_with(|| self.files(project_dir, copy_path).0);
            now.extend(
                files
                    .iter()
                    .filter(|file| carry::is_carried(&file.name, whole))
                    .map(|file| file.name.clone()),
            );
        }
        now.sort();
        now.dedup();
        now
    }
}

/// The bits of a file's mode that say who may read, write and run it, with the one beside
/// them that lending hands over as it is.
#[cfg(unix)]
fn mode_of(found: &fs::Metadata) -> u32 {
    use std::os::unix::fs::PermissionsExt;
    found.permissions().mode() & 0o1777
}

#[cfg(not(unix))]
fn mode_of(found: &fs::Metadata) -> u32 {
    u32::from(found.permissions().readonly())
}

/// The lent file whose very bytes these are, if they are one's: of the same length, and
/// the same byte for byte, whatever kind of thing holds them (a file's bytes may be the
/// name a lent link holds). Nothing is the same as an empty file.
///
/// `len` is how long the bytes are, and `bytes` reads them: only when a lent file is as
/// long. Each lent file is read once at most for all that it is compared with (what it
/// holds, in short), and once more only to say that the bytes are indeed the same.
fn the_lent_file_with(
    files: &[LentFile],
    len: u64,
    bytes: &mut dyn FnMut() -> Option<Vec<u8>>,
) -> Option<String> {
    if len == 0 || !files.iter().any(|file| file.len == len) {
        return None;
    }
    let these = bytes()?;
    let these_in_short = in_short(&these);
    files
        .iter()
        .filter(|file| file.len == len)
        .find(|file| file.print() == Some(these_in_short) && file.bytes().is_some_and(|lent| lent == these))
        .map(|file| file.name.clone())
}

/// What a copy's work holds **under a lent name**: what an accept refuses for, and a look
/// names and does not draw. Decided before any merge is run. Of the work's tree alone: an
/// accepted task lands as one commit, so what a commit of the copy's own held on the way,
/// and holds no more, does not reach the project.
#[derive(Default)]
struct Held {
    /// Under a lent name, in the copy's last commit.
    committed: Vec<String>,
    /// Under a lent name, staged.
    staged: Vec<String>,
}

impl Held {
    fn is_empty(&self) -> bool {
        self.committed.is_empty() && self.staged.is_empty()
    }

    /// The paths under lent names.
    fn under_lent_names(&self) -> Vec<String> {
        let mut paths: Vec<String> = self.committed.iter().chain(&self.staged).cloned().collect();
        paths.sort();
        paths.dedup();
        paths
    }
}

pub struct WorktreeManager {
    copies_root: PathBuf,
    global_excludes: Option<PathBuf>,
    global_git_configs: Vec<PathBuf>,
}

/// Where a copy's git config sits: beside the copy, like its ignore file.
fn git_config_path(copy_path: &str) -> PathBuf {
    PathBuf::from(format!("{copy_path}.gitconfig"))
}

/// The work of a copy as an accept made a commit of it, beside the copy: no branch is at
/// that commit until the work has landed.
struct Work {
    commit: String,
    /// What it holds: the tree the copy's changes made when it was looked at.
    tree: String,
    /// The commit the copy had checked out then, which it stands on.
    stands_on: String,
    message: String,
}

/// Where the files lent to a copy are set aside while git is asked to remove it: beside the
/// copy, on the same disk, outside the project and outside the copy's own files.
fn aside_path(copy_path: &str) -> PathBuf {
    PathBuf::from(format!("{copy_path}.lent"))
}

// A point in an accept or a removal at which a test does something, as another program
// might at that moment. Nothing outside the tests.
#[cfg(test)]
type DoneAt = Box<dyn Fn(&str)>;

#[cfg(test)]
thread_local! {
    static DONE_AT_A_POINT: std::cell::RefCell<Option<DoneAt>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
fn at_this_point(at: &str) {
    DONE_AT_A_POINT.with(|then| {
        if let Some(then) = then.borrow().as_ref() {
            then(at);
        }
    });
}

#[cfg(not(test))]
fn at_this_point(_at: &str) {}

/// Where a copy's ignore file sits: beside the copy, outside the project and outside the
/// copy's own files.
fn excludes_path(copy_path: &str) -> PathBuf {
    PathBuf::from(format!("{copy_path}.excludes"))
}

impl WorktreeManager {
    pub fn new(copies_root: impl Into<PathBuf>) -> Self {
        Self {
            copies_root: copies_root.into(),
            global_excludes: None,
            global_git_configs: Vec::new(),
        }
    }

    /// Names the person's own global git config files (see
    /// [`users_global_git_configs`](crate::carry::users_global_git_configs)), which every
    /// copy's git config includes.
    pub fn with_global_git_configs(mut self, global_git_configs: Vec<PathBuf>) -> Self {
        self.global_git_configs = global_git_configs;
        self
    }

    /// Writes the two files that sit beside a copy: its ignore file and its git config.
    fn write_git_files(&self, copy_path: &str, carried: &[String]) -> Result<(), WorktreeError> {
        let excludes = excludes_path(copy_path);
        carry::write_copy_excludes(&excludes, self.global_excludes.as_deref(), carried)?;
        carry::write_copy_git_config(
            &git_config_path(copy_path),
            &self.global_git_configs,
            &excludes,
        )
    }

    /// Names the person's own global git ignore file (see
    /// [`users_global_excludes`](crate::carry::users_global_excludes)), whose lines every
    /// copy's ignore file repeats.
    pub fn with_global_excludes(mut self, global_excludes: Option<PathBuf>) -> Self {
        self.global_excludes = global_excludes;
        self
    }

    /// What a program started in this copy is handed so that git there leaves the carried
    /// files alone: one variable naming the copy's git config. Nothing is written into the
    /// project for it, so git started without it still sees the carried files as untracked.
    /// How the variable reaches the agent's own commands is the harness adapter's to say: a
    /// pane's environment is enough for most, and Codex needs its `shell_environment_policy`.
    pub fn pane_git_env(&self, record: &WorktreeRecord) -> Vec<(String, String)> {
        if record.carried_paths.is_empty() {
            return Vec::new();
        }
        vec![(
            "GIT_CONFIG_GLOBAL".to_owned(),
            git_config_path(&record.path).to_string_lossy().into_owned(),
        )]
    }

    pub fn copies_root(&self) -> &Path {
        &self.copies_root
    }

    pub fn create_copy(
        &self,
        project_dir: &Path,
        project_slug: &str,
        task_id: &str,
        base_ref: Option<&str>,
    ) -> Result<WorktreeRecord, WorktreeError> {
        Self::at_the_top(project_dir)?;
        let slug = sanitize_segment(project_slug)?;
        let tid = sanitize_segment(task_id)?;
        let branch = format!("cf4/{tid}");
        let copy_path = self.copies_root.join(&slug).join(&tid);
        let copy_str = copy_path.to_string_lossy().to_string();
        // A branch or a folder of this name that is there already was not made here, and is
        // not the board's to use or to take away.
        if git::branch_exists(project_dir, &branch) {
            return Err(WorktreeError::InvalidPath(format!(
                "the project already has a branch named {branch}; rename or delete it first"
            )));
        }
        if fs::symlink_metadata(&copy_path).is_ok() {
            return Err(WorktreeError::InvalidPath(format!(
                "{copy_str} is there already; move or delete it first"
            )));
        }
        if git::worktree_registered(project_dir, &copy_path) {
            return Err(WorktreeError::InvalidPath(format!(
                "git has a checkout registered at {copy_str} whose folder is gone; it may \
                 have been moved by hand. See `git worktree list`, then `git worktree repair` \
                 or `git worktree prune`"
            )));
        }
        if let Some(parent) = copy_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let base_commit = match base_ref {
            Some(r) => git::rev_parse_ref(project_dir, r)?,
            None => git::rev_parse_head(project_dir)?,
        };

        let carry_candidates = carry::discover_carry_paths(project_dir)?;
        let uncopied_main_changes = git::status_porcelain_z(project_dir, false)?
            .into_iter()
            .filter(|e| !carry::is_carried(&e.path, &carry_candidates))
            .map(|e| e.path)
            .collect();

        let record = |carried_paths| WorktreeRecord {
            task_id: tid.clone(),
            path: copy_str.clone(),
            branch: branch.clone(),
            base_commit: base_commit.clone(),
            carried_paths,
            uncopied_main_changes: Vec::new(),
            git_name: None,
        };
        // A copy that cannot be finished is taken away again, so that it does not stand in
        // the way of the next try: git may make the folder and the branch and still end
        // badly, since a hook of the project's own runs after the checkout. What is taken
        // away is the checkout git has then and did not have before, at the copy's folder
        // and on its branch: all three, since each alone has been somebody else's. Git takes
        // two spellings of a name for one folder; a branch with no commit yet is "not there"
        // while somebody's checkout stands on it; and a checkout that is new since may be
        // one a hook, or the person, made meanwhile.
        let before = git::worktrees_registered(project_dir)?;
        let made = git::run_git(
            project_dir,
            &["worktree", "add", "-b", &branch, &copy_str, &base_commit],
        )
        .and_then(|_| {
            let lent = self.to_lend(project_dir, &record(Vec::new()))?;
            let record = record(lent);
            self.lend(project_dir, &record)?;
            Ok(record)
        });
        match made {
            Ok(record) => Ok(WorktreeRecord {
                uncopied_main_changes,
                // Git's own name for the checkout, by which the copy is known from then on.
                git_name: git::worktree_name(Path::new(&copy_str)),
                ..record
            }),
            Err(why) => {
                self.discard_made_since(project_dir, &before, &record(Vec::new()));
                Err(why)
            }
        }
    }

    /// Makes a copy's folder again, from its branch, when the folder is gone.
    pub fn remake_folder(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<(), WorktreeError> {
        let copy_path = Path::new(&record.path);
        if copy_path.exists() {
            return Ok(());
        }
        if let Some(parent) = copy_path.parent() {
            fs::create_dir_all(parent)?;
        }
        git::run_git(
            project_dir,
            &["worktree", "add", &record.path, &record.branch],
        )?;
        Ok(())
    }

    /// What the project lends now that is not written down for this copy, that the copy
    /// does not hold, and that the work in the copy has never touched. A file the copy holds
    /// already at such a place is the worker's own, or part of the work, and is never taken
    /// for a lent one; and a name the work's own commits used, for a file since moved or
    /// removed, is the work's name: lending a private file under it would make those commits
    /// look as if they held it.
    ///
    /// Whoever lends writes these down first and copies afterwards ([`lend`](Self::lend)):
    /// a file is then never in a copy, lent, without the board knowing it was.
    pub fn to_lend(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<Vec<String>, WorktreeError> {
        let copy_path = Path::new(&record.path);
        let new: Vec<String> = carry::discover_carry_paths(project_dir)?
            .into_iter()
            .filter(|rel| {
                !record.carried_paths.contains(rel)
                    // What lies beyond a link in the copy is not in the copy.
                    && !carry::passes_through_link(copy_path, rel)
                    && fs::symlink_metadata(copy_path.join(rel)).is_err()
            })
            .collect();
        if new.is_empty() {
            return Ok(new);
        }
        // The work's own commits: what the copy has checked out now, what its task's branch
        // holds, and whatever the copy has had checked out before. A copy that stands at
        // the commit it began from while its terminal is started has its work elsewhere.
        let mut tips = vec![git::rev_parse_head(copy_path)?];
        let branch = format!("refs/heads/{}", record.branch);
        tips.extend(git::rev_parse_ref(copy_path, &branch).ok());
        tips.extend(git::checked_out_before(copy_path));
        let works_own = git::paths_in_commits_of(copy_path, &record.base_commit, &tips)?;
        Ok(new
            .into_iter()
            .filter(|rel| {
                let lent = std::slice::from_ref(rel);
                !works_own.iter().any(|path| {
                    carry::is_carried(path, lent)
                        || carry::is_carried(rel, std::slice::from_ref(path))
                })
            })
            .collect())
    }

    /// Copies into the copy whatever is written down as lent to it, is not there, and the
    /// project lends still; and brings the copy's own git ignore file up to date. A folder
    /// that was lent half way gets what it lacks.
    pub fn lend(&self, project_dir: &Path, record: &WorktreeRecord) -> Result<(), WorktreeError> {
        if record.carried_paths.is_empty() {
            return Ok(());
        }
        self.write_git_files(&record.path, &record.carried_paths)?;
        let lends_now = carry::discover_carry_paths(project_dir)?;
        // Not a name the project has given the copy through git since: that file is git's.
        let still_lent: Vec<String> = Lent::read(project_dir, Path::new(&record.path), record)
            .names_now(project_dir, Path::new(&record.path))
            .into_iter()
            .filter(|rel| lends_now.contains(rel))
            .collect();
        carry::copy_carried_paths(project_dir, Path::new(&record.path), &still_lent)?;
        Ok(())
    }

    /// A look at a task's work: what an accept would do to the project now, and its name.
    ///
    /// The work is the tree a commit of the copy would hold now: what is staged, what is
    /// not, new files, files taken away, renames, without what is lent. It is merged, as
    /// an accept would merge it, into the commit the project has checked out: with the
    /// copy's own history, in objects that nothing points at, with nothing in the project
    /// or the copy changed. What is shown is the difference between the project as it is
    /// and that merge: what the accept would change there, and nothing else. (Compared with
    /// a commit the two have in common, the picture was not that: a file the project had
    /// renamed since was shown under its old name, and with histories that cross a deletion
    /// was missing.) The look's name is the id of one commit object: the merged tree, on the
    /// project's commit, with the task and the branch it would go into. Given with an
    /// accept, that is what is merged.
    pub fn look_name(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<Look, WorktreeError> {
        Self::at_the_top(project_dir)?;
        let copy_path = Path::new(&record.path);
        let lent = Lent::read(project_dir, copy_path, record);
        let (lent_files, mut lent_not_looked_at) = lent.files(project_dir, copy_path);
        let copy_head = git::rev_parse_head(copy_path)?;
        // Whether the copy's index has an entry under a lent name is asked first, of the
        // index as it is: for a copy that has one, no merge is run and none of the work
        // is drawn. (Asked after the work's tree was made, an entry git cannot write a
        // tree of gave git's error in place of the refusal.)
        let held = Self::under_lent_names(copy_path, &lent, &copy_head)?;
        // The same paths accept stages, named and staged the same way.
        let (to_add, gone) = Self::to_stage(git::status_for_a_look(copy_path)?, &lent);
        let on_the_projects_branch = Self::on_the_projects_branch(project_dir, copy_path)?;
        let tree = match git::tree_with(copy_path, &to_add, &gone) {
            Ok(tree) => tree,
            // Nothing of it is drawn: the last commit's tree stands for it in the name.
            Err(_) if !held.is_empty() => git::tree_of(copy_path, &copy_head)?,
            Err(why) => return Err(why),
        };
        let ours = git::rev_parse_head(project_dir)?;
        // With no branch checked out an accept is refused; a look still has a name.
        let branch = git::current_branch(project_dir).unwrap_or_else(|_| "no branch".to_owned());
        let (lent_changed, lent_not_read_for_changes, could_not_compare) = lent_not_as_the_project_has_them(
            &lent_files,
            &lent_not_looked_at,
            LENT_COMPARED_AT_A_LOOK,
            LENT_FILES_COMPARED_AT_A_LOOK,
        );
        lent_not_looked_at.extend(could_not_compare);
        lent_not_looked_at.sort();
        lent_not_looked_at.dedup();
        // A name under which the project now tracks a file of its own is said as that, and
        // not as a lent file that changed: the copy's lent file is not compared with it.
        let mut lent_names_the_project_tracks: Vec<String> = lent.the_projects_own.iter().cloned().collect();
        lent_names_the_project_tracks.sort();
        let lent_changed: Vec<String> = lent_changed
            .into_iter()
            .filter(|name| !lent.the_projects_own.contains(name))
            .collect();
        if !held.is_empty() {
            let name = git::snapshot(
                copy_path,
                &tree,
                &ours,
                &record.task_id,
                &format!("{branch}, into which it may not go: it holds what is only lent"),
            )?;
            return Ok(Look {
                tree,
                copy_head,
                ours,
                merged: None,
                conflicts: Vec::new(),
                name,
                held: held.under_lent_names(),
                same_bytes: Vec::new(),
                lent_changed,
                lent_not_read_for_changes,
                lent_names_the_project_tracks,
                lent_not_looked_at,
                on_the_projects_branch,
            });
        }
        let work = git::work_commit(copy_path, &tree, &copy_head)?;
        let (merged, conflicts) = match git::merge_tree_dry_run(project_dir, &ours, &work)? {
            MergeDryRun::Clean { tree_oid } => (Some(tree_oid), Vec::new()),
            MergeDryRun::Conflict { paths, .. } => (None, paths),
        };
        // The hint is of the files the picture shows as changed, and of no others: what an
        // accept would change in the project; or, for work that conflicts, what the work
        // itself changed since the two last had a commit in common.
        let same_bytes = match &merged {
            Some(merged) => Self::same_bytes_hint(copy_path, &lent, &lent_files, &ours, merged)?,
            None => {
                let common = git::merge_base(project_dir, &ours, &copy_head)?;
                Self::same_bytes_hint(copy_path, &lent, &lent_files, &common, &tree)?
            }
        };
        let name = match &merged {
            Some(merged) => git::snapshot(copy_path, merged, &ours, &record.task_id, &branch)?,
            // What cannot be merged is named by the work itself: an accept refuses it.
            None => git::snapshot(
                copy_path,
                &tree,
                &ours,
                &record.task_id,
                &format!("{branch}, with which it conflicts"),
            )?,
        };
        Ok(Look {
            tree,
            copy_head,
            ours,
            merged,
            conflicts,
            name,
            held: Vec::new(),
            same_bytes,
            lent_changed,
            lent_not_read_for_changes,
            lent_names_the_project_tracks,
            lent_not_looked_at,
            on_the_projects_branch,
        })
    }

    /// Why a copy is not accepted as it stands: it and the project's folder have **one
    /// branch** checked out ([`git::one_branch_checked_out`]: git's own word of where it
    /// keeps each, and the file system's of whether that is one file).
    ///
    /// A commit in such a copy is a commit on the project's branch: the project's folder
    /// is then behind its own branch, and shows the work as taken away. Whichever of the
    /// two was switched, whatever the two names are, and whether the copy has something
    /// to commit (the board would make that commit) or its worker has committed already
    /// (an accept would find nothing to land and say so).
    ///
    /// What is so is said, and no command: every one that was tried did harm in some
    /// state it was printed in ("commit there" moved the project's branch, T-70; `git
    /// switch` to the task's branch wrote over a file git ignores, T-71).
    ///
    /// This replaces three rules that compared names (the task's own branch byte for
    /// byte, or none; a name not the task's own with something to commit; a name not the
    /// task's own at the project's own commit), each of which another spelling or the
    /// other direction got past.
    fn on_the_projects_branch(project_dir: &Path, copy_path: &Path) -> Result<Option<String>, WorktreeError> {
        Ok(git::one_branch_checked_out(copy_path, project_dir)?.map(|(its, the_projects)| {
            // Each name is the branch as git resolves what the folder has checked out:
            // for a name that is a symbolic ref to another (`alias` for `main`), the
            // other, which is not what `git status` there calls it.
            if its == the_projects {
                format!("its copy and the project's folder both have the branch {its} checked out, as git resolves what each has")
            } else {
                format!(
                    "its copy has the branch {its} checked out and the project's folder has the branch {the_projects}, as git resolves what each has, and git keeps the two in one file here: they are one branch"
                )
            }
        }))
    }

    /// A project is the top folder of its git repository: a copy is all of the repository,
    /// and what is lent, shown and merged is named from its top. A folder inside one is
    /// refused, with where the top is.
    fn at_the_top(project_dir: &Path) -> Result<(), WorktreeError> {
        match git::below_the_top(project_dir)? {
            Some(top) => Err(WorktreeError::NotTheTop(top)),
            None => Ok(()),
        }
    }

    /// The files under names that are only lent to the copy which the copy itself holds: in
    /// its last commit (`committed`), or only in its index (`staged`). A lent name is kept
    /// for the lent file, whatever file is under it. **One rule for all who ask:** what an
    /// accept refuses for is what a look leaves out and names, and what keeps a copy.
    ///
    /// Asked of **the copy's own index**, and of nothing that was made from it: the tree a
    /// look or an accept makes of the work has already dropped a file that was staged under
    /// a folder the worker has since made a file, and an accept that asked that tree staged
    /// over the only place a worker's draft was, and then refused (T-66).
    fn under_lent_names(copy_path: &Path, lent: &Lent, copy_head: &str) -> Result<Held, WorktreeError> {
        if lent.names.is_empty() {
            return Ok(Held::default());
        }
        // What the index holds: one that the last commit has and the index no longer has
        // (`git rm --cached`) is on its way out with the next commit, which is the remedy.
        let in_last_commit = git::files_in(copy_path, copy_head, &lent.names)?;
        let (committed, staged) = git::index_files_under(copy_path, &lent.names)?
            .into_iter()
            .filter(|path| lent.is(path))
            .partition(|path| in_last_commit.contains(path));
        Ok(Held { committed, staged })
    }

    /// A hint for whoever looks, and no more: the files the look's picture shows as changed
    /// (`from` to `to`), at paths that are not lent, whose file **in the copy's folder** has
    /// the very bytes of a lent file as it is now (in the copy or in the project's
    /// folder). Each as it is said: where, and which lent file's.
    ///
    /// Nothing is refused or left out for it. It does not find a file with one byte
    /// changed, one that git stores otherwise than the folder has it, or one that is not
    /// in the folder; and it says the same of a file made apart that happens to hold the
    /// same bytes, and of bytes the project has published elsewhere.
    fn same_bytes_hint(
        copy_path: &Path,
        lent: &Lent,
        lent_files: &[LentFile],
        from: &str,
        to: &str,
    ) -> Result<Vec<String>, WorktreeError> {
        let mut same = Vec::new();
        if lent_files.is_empty() {
            return Ok(same);
        }
        let changed = git::changes_between(copy_path, from, to)?
            .into_iter()
            .filter(|change| change.status != 'D' && change.new_mode != "160000")
            .map(|change| change.path)
            .filter(|path| !lent.is(path));
        for path in changed {
            let at = copy_path.join(&path);
            let Ok(found) = fs::symlink_metadata(&at) else {
                continue;
            };
            let link = found.file_type().is_symlink();
            if !link && !found.is_file() {
                continue;
            }
            let read = &mut || if link { link_bytes(&at) } else { fs::read(&at).ok() };
            let len = if link { link_bytes(&at).map_or(0, |to| to.len() as u64) } else { found.len() };
            if let Some(name) = the_lent_file_with(lent_files, len, read) {
                same.push(format!("{path} (the same bytes as the lent {name})"));
            }
        }
        Ok(same)
    }

    /// The refusal for work that holds a file under a lent name, when it does. It says the
    /// name, and what takes the file out of the work; not whose file it is, which the
    /// board does not know.
    fn refused_for(held: &Held) -> Option<AcceptOutcome> {
        let nothing_was = "Nothing was committed";
        // One that is in the copy's last commit: taking it out of what is staged does not
        // take it out of that, and saying "unstage it" sent the worker round the same
        // refusal.
        if !held.committed.is_empty() {
            return Some(AcceptOutcome::CarriedPathsCommitted {
                message: format!(
                    "the copy's last commit has files under names that are only lent to the copy: {}. {nothing_was}. A lent name is kept for the lent file, whatever is under it: each is taken out of the copy's commit, and left as it is in the folder, with: git --literal-pathspecs rm --cached -- <file>, and a commit",
                    held.committed.join(", ")
                ),
                paths: held.committed.clone(),
            });
        }
        if !held.staged.is_empty() {
            return Some(AcceptOutcome::CarriedPathsCommitted {
                message: format!(
                    "the copy's index has entries under names that are only lent to the copy: {}. {nothing_was}. A lent name is kept for the lent file, whatever is under it: an accept is refused while the index has them. What an entry holds is shown by: git show :0:<file>",
                    held.staged.join(", ")
                ),
                paths: held.staged.clone(),
            });
        }
        None
    }

    /// The paths of a copy that are to be staged for its work: every one the folder has
    /// otherwise than what is staged (changed, taken away, new), and none that is lent. A
    /// path that is staged already and as the folder has it needs nothing: a file taken
    /// away with `git rm` is in neither, and git refuses to be told of it again.
    ///
    /// Two lists: what the folder has, to be added; and what it no longer has, to be taken
    /// out of what is staged **by its name**. A name that was a file and is a folder now
    /// is one of the second: told to `git add`, it would take everything under the folder
    /// with it, a lent file too (T-64).
    fn to_stage(status: Vec<git::StatusEntry>, lent: &Lent) -> (Vec<String>, Vec<String>) {
        let (gone, to_add): (Vec<git::StatusEntry>, Vec<git::StatusEntry>) = status
            .into_iter()
            .filter(|entry| entry.y != ' ')
            .filter(|entry| !lent.is(&entry.path))
            .partition(|entry| entry.y == 'D');
        let paths = |entries: Vec<git::StatusEntry>| entries.into_iter().map(|entry| entry.path).collect();
        (paths(to_add), paths(gone))
    }

    /// Git repositories of their own that a change brings and `tree` does not declare as
    /// submodules: git records a link to such a one, and none of its files.
    fn embedded(dir: &Path, tree: &str, changes: &[git::TreeChange]) -> Vec<String> {
        let links: Vec<&git::TreeChange> = changes
            .iter()
            .filter(|change| change.new_mode == "160000" && change.status != 'D')
            .collect();
        if links.is_empty() {
            return Vec::new();
        }
        let declared = git::declared_submodules(dir, tree);
        links
            .into_iter()
            .filter(|change| !declared.contains(&change.path))
            .map(|change| change.path.clone())
            .collect()
    }

    /// The submodules a change moves to another commit, or brings: declared ones (one that
    /// is not declared is an embedded repository, said as that).
    fn submodules_moved(dir: &Path, tree: &str, changes: &[git::TreeChange]) -> Vec<String> {
        let links: Vec<&git::TreeChange> = changes
            .iter()
            .filter(|change| change.new_mode == "160000" && change.status != 'D')
            .collect();
        if links.is_empty() {
            return Vec::new();
        }
        let declared = git::declared_submodules(dir, tree);
        links
            .into_iter()
            .filter(|change| declared.contains(&change.path))
            .map(|change| change.path.clone())
            .collect()
    }

    /// A look with its picture: the files that differ and the patch, both read from the
    /// look's own objects and never from the folder, so that what is shown is what is
    /// named, whatever is written in the copy meanwhile.
    pub fn look(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<(Look, WorktreeDiff), WorktreeError> {
        let look = self.look_name(project_dir, record)?;
        let mut notes = Vec::new();
        // What the accept would change in the project: from the project's commit to the
        // merge. Work that cannot be merged is shown as what it changed since the two last
        // had a commit in common, and said to conflict.
        let withheld = !look.held.is_empty();
        let (from, to) = match &look.merged {
            Some(merged) => (look.ours.clone(), merged.clone()),
            // No merge was run for work that holds a loan: nothing is said of a conflict.
            None if withheld => (look.ours.clone(), look.tree.clone()),
            None => {
                notes.push(format!(
                    "It conflicts with the project in {}. An accept is refused while it does; the conflict is settled in the copy. What is shown is what the work itself changed.",
                    look.conflicts.join(", ")
                ));
                (
                    git::merge_base(project_dir, &look.ours, &look.copy_head)?,
                    look.tree.clone(),
                )
            }
        };
        // Something git has unfinished in the copy (a merge, a pick, a rebase, patches
        // being applied): a commit there would finish it, or hold a conflict's marks.
        // Said, and no accept offered.
        let mut conflicts = look.conflicts.clone();
        if let Some(what) = git::half_done(Path::new(&record.path))? {
            notes.push(format!(
                "Git has unfinished work in the copy: {what}. An accept is refused until it is finished or given up there; what is shown is the work as it stands."
            ));
            conflicts.push(format!("(git has unfinished work in the copy: {what})"));
        }
        // What an accept would refuse for before it compares anything: said, and no accept
        // is offered.
        match git::current_branch(project_dir) {
            Err(_) => {
                notes.push("The project's folder is on no branch: an accept is refused until one is checked out there.".to_owned());
                conflicts.push("(the project's folder is on no branch)".to_owned());
            }
            Ok(_) => {
                if let Some(why) = &look.on_the_projects_branch {
                    let why = why.strip_prefix("its copy").map_or(why.clone(), |rest| format!("Its copy{rest}"));
                    notes.push(format!("{why}. An accept is refused while that is so."));
                    conflicts.push("(its copy has the project's own branch checked out)".to_owned());
                }
            }
        }
        // A lent file is never part of the work. When one is not as the project has it,
        // that is not kept quiet: it is said, by its name and no more.
        if !look.lent_changed.is_empty() {
            // Each by its name, as far as a note is read; beyond that, how many more.
            let named: Vec<&str> = look.lent_changed.iter().take(LENT_NAMED_IN_A_NOTE).map(String::as_str).collect();
            let more = look.lent_changed.len() - named.len();
            let and_more = if more > 0 { format!(", and {more} more") } else { String::new() };
            notes.push(format!(
                "Files that are only lent to the copy are not as the project has them now (changed in the copy, or in the project since they were lent). They are left out of the work, as every lent file is: {}{and_more}.",
                named.join(", ")
            ));
        }
        if look.lent_not_read_for_changes > 0 {
            notes.push(format!(
                "{} more lent file(s) were written to since they were lent, to the same length, and were not read at this look to see whether what they hold changed. The cleanup of a copy reads every one before anything is removed.",
                look.lent_not_read_for_changes
            ));
        }
        if !look.lent_names_the_project_tracks.is_empty() {
            notes.push(format!(
                "The project now has a file of its own under a name that is lent to this copy: {}. The copy's lent file of that name stays out of the work; what is shown under that name is the project's own file, as merging the work changes it.",
                look.lent_names_the_project_tracks.join(", ")
            ));
        }
        if !look.lent_not_looked_at.is_empty() {
            notes.push(format!(
                "Files or folders that are only lent to the copy could not be looked at, or read to be compared: {}.",
                look.lent_not_looked_at.join(", ")
            ));
        }
        // A hint: the work is shown with it, and nothing is refused for it.
        if !look.same_bytes.is_empty() {
            notes.push(format!(
                "Look before you accept: files in its work have the same bytes as files that are only lent to the copy: {}. A lent file is the person's own and belongs in no commit; the board cannot tell a copy of one from a file that was made apart, so it shows them and refuses nothing.",
                look.same_bytes.join(", ")
            ));
        }
        // A lent name is kept for the lent file. Work that holds a file under one is not
        // drawn at all, and no merge was run for it. What it is is said, an accept refuses
        // the work, and it is sent back.
        if withheld {
            notes.push(format!(
                "The copy's index has entries under names that are only lent to the copy: {}. A lent name is kept for the lent file, which belongs in no commit.",
                look.held.join(", ")
            ));
            notes.push(
                "Nothing of the work is shown, and an accept refuses it, until these are taken out of the index."
                    .to_owned(),
            );
            conflicts.push("(the copy's index has entries under names that are only lent to the copy)".to_owned());
            let diff = WorktreeDiff {
                task_id: record.task_id.clone(),
                branch: record.branch.clone(),
                base_commit: from,
                files: Vec::new(),
                patch: String::new(),
                notes,
                conflicts,
                withheld: true,
            };
            return Ok((look, diff));
        }
        let (shown_from, shown_to) = (from.clone(), to.clone());
        let changes = git::changes_between(project_dir, &shown_from, &shown_to)?;
        let mut left_out: Vec<String> = Vec::new();
        let moved = Self::submodules_moved(project_dir, &to, &changes);
        if !moved.is_empty() {
            notes.push(format!(
                "A submodule moves: {}. A submodule is a repository of its own, which the board does not look into, so it cannot tell that the commit it now points at can be had by anyone else. An accept refuses work that moves a submodule.",
                moved.join(", ")
            ));
            conflicts.push("(its work moves a submodule)".to_owned());
        }
        let embedded = Self::embedded(project_dir, &to, &changes);
        if !embedded.is_empty() {
            notes.push(format!(
                "A git repository of its own is inside the copy: {}. Git would record only a link to it, and none of its files: an accept refuses it.",
                embedded.join(", ")
            ));
            conflicts.push("(a git repository of its own is inside the copy)".to_owned());
        }
        // A new file too large to read through is named with its size instead.
        let added: Vec<&str> = changes
            .iter()
            .filter(|change| change.status == 'A' && change.new_mode != "160000")
            .map(|change| change.path.as_str())
            .collect();
        let sizes = git::sizes_in(project_dir, &shown_to, &added)?;
        let mut too_large: Vec<(&str, u64)> = added
            .iter()
            .filter_map(|path| sizes.get(*path).map(|size| (*path, *size)))
            .filter(|(_, size)| *size > git::MAX_NEW_FILE_SHOWN)
            .collect();
        too_large.sort_unstable();
        left_out.extend(too_large.iter().map(|(path, _)| (*path).to_owned()));
        let mut patch = git::patch_between(project_dir, &shown_from, &shown_to, &left_out)?;
        for (path, size) in too_large {
            let _ = writeln!(patch, "new file {path}: {size} bytes, too large to show here");
        }
        let files = changes
            .iter()
            .map(|change| FileChange {
                // A rename names the file that goes as well as the one that comes.
                path: match &change.from {
                    Some(from) => format!("{from} → {}", change.path),
                    None => change.path.clone(),
                },
                kind: match change.status {
                    'A' => FileChangeKind::Added,
                    'D' => FileChangeKind::Deleted,
                    'R' | 'C' => FileChangeKind::Renamed,
                    _ => FileChangeKind::Modified,
                },
            })
            .collect();
        let diff = WorktreeDiff {
            task_id: record.task_id.clone(),
            branch: record.branch.clone(),
            base_commit: from,
            files,
            patch,
            notes,
            conflicts,
            withheld: false,
        };
        Ok((look, diff))
    }

    /// The picture alone: see [`WorktreeManager::look`].
    pub fn diff_worktree(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<WorktreeDiff, WorktreeError> {
        Ok(self.look(project_dir, record)?.1)
    }

    /// Accepts the copy's work as it is now, whatever was looked at before.
    pub fn accept_copy(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
        task_title: &str,
    ) -> Result<AcceptOutcome, WorktreeError> {
        self.accept(project_dir, record, task_title, None, &mut |_| Ok(()))
    }

    /// As [`WorktreeManager::accept_copy_shown`] (or [`WorktreeManager::accept_copy`] with
    /// nothing shown), and `before` is called once every check has passed and the one thing
    /// left is to put the work into the project: with the very commit that goes in, and
    /// the branch it goes into. Whoever keeps a board writes it down there: if nothing more
    /// is heard of this accept, that commit in that branch is the proof the merge was made
    /// ([`WorktreeManager::is_merged`]). When `before` fails, nothing is merged.
    pub fn accept_copy_marked(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
        task_title: &str,
        shown: Option<&str>,
        before: &mut dyn FnMut(&Merging) -> Result<(), WorktreeError>,
    ) -> Result<AcceptOutcome, WorktreeError> {
        self.accept(project_dir, record, task_title, shown, before)
    }

    /// Whether a commit is in a branch of the project: yes, no, or it could not be read.
    pub fn is_merged(
        &self,
        project_dir: &Path,
        commit: &str,
        branch: &str,
    ) -> Result<bool, WorktreeError> {
        git::ancestry(project_dir, commit, &format!("refs/heads/{branch}"))
    }

    /// Accepts the work that was shown, and no other: `shown` is the name a look at the copy
    /// gave ([`WorktreeManager::look_name`]). The commit that is merged is the one whose
    /// tree, common history with the project, task and branch are named again and compared
    /// with it, so what was shown is what is merged; anything else is refused with
    /// [`WorktreeError::ChangedSinceShown`], and nothing is merged.
    pub fn accept_copy_shown(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
        task_title: &str,
        shown: &str,
    ) -> Result<AcceptOutcome, WorktreeError> {
        self.accept(project_dir, record, task_title, Some(shown), &mut |_| Ok(()))
    }

    fn accept(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
        task_title: &str,
        shown: Option<&str>,
        before: &mut dyn FnMut(&Merging) -> Result<(), WorktreeError>,
    ) -> Result<AcceptOutcome, WorktreeError> {
        Self::at_the_top(project_dir)?;
        let copy_path = Path::new(&record.path);

        // 0. A merge, a pick or a rebase the worker began and did not finish: a commit here
        // would finish it for them, or commit a conflict's marks. Nothing is done there.
        if let Some(what) = git::half_done(copy_path)? {
            return Err(WorktreeError::NotMerged(format!(
                "git has unfinished work in its copy: {what}. It is finished or given up there first; nothing was committed"
            )));
        }

        // 0b. The project is on a branch: asked before anything is committed in the copy.
        let branch = git::current_branch(project_dir)?;

        // 1. Commit any non-carried changes inside the copy by staging individual paths (NEVER `git add -A`).
        let lent = Lent::read(project_dir, copy_path, record);
        let (to_add, gone) = Self::to_stage(git::status_porcelain_z(copy_path, false)?, &lent);

        // A file under a lent name that is in the copy's work would be committed with the
        // work, or sit staged for ever while the work beside it is refused. Said as what
        // it is, before anything is staged or committed. By the one rule a look goes by
        // too ([`WorktreeManager::under_lent_names`]): what is refused here is what a look
        // named and did not draw.
        let head_now = git::rev_parse_head(copy_path)?;
        let held = Self::under_lent_names(copy_path, &lent, &head_now)?;
        if let Some(refused) = Self::refused_for(&held) {
            return Ok(refused);
        }

        // A copy that has the project's own branch checked out: refused before anything
        // is staged or committed ([`WorktreeManager::on_the_projects_branch`]).
        if let Some(why) = Self::on_the_projects_branch(project_dir, copy_path)? {
            return Err(WorktreeError::NotMerged(format!("{why}. Nothing was committed")));
        }
        // The work, as a commit of its own that no branch is moved to: the tree a look
        // makes of the copy ([`git::tree_with`]: what is staged there, with each changed
        // path laid on it, in an index of its own), on the commit the copy has checked
        // out. **Nothing in the copy is touched for it, and no branch moves, until the
        // work has landed**: not the copy's index, not its files, not what it has checked
        // out. So an accept that is refused, for whatever reason and at whatever line,
        // has changed nothing in the copy and moved no branch, the project's included,
        // and there is nothing to undo.
        //
        // Before, the board staged and committed in the copy first. That commit moved
        // the branch the copy had checked out, which on a file system that takes two
        // spellings for one could be the project's own; five rounds of asking first and
        // undoing after each found a way past (T-71 to T-76: a spelling, a direction, a
        // commit read back wrongly, a hook of the project's that refused the undo).
        let stands_on = git::rev_parse_head(copy_path)?;
        let tree = git::tree_with(copy_path, &to_add, &gone)?;
        let work = if tree == git::tree_of(copy_path, &stands_on)? {
            // Nothing to commit: also a file that was staged one way and is in the folder
            // as the last commit has it.
            None
        } else {
            let message = format!("{}: {task_title}", record.task_id);
            let commit = git::commit_of(copy_path, &tree, &stands_on, &message)?;
            Some(Work { commit, tree, stands_on: stands_on.clone(), message })
        };
        at_this_point("the work is a commit of its own, and nothing has moved");

        // 2. What the project has checked out now, and the work: the commit just made,
        // or else what the copy has checked out.
        let expected_head = git::rev_parse_head(project_dir)?;
        let copy_head = work.as_ref().map_or(stands_on, |work| work.commit.clone());

        // 3. Dry-run merge with `git merge-tree --write-tree` without touching the project folder.
        let merged_tree = match git::merge_tree_dry_run(project_dir, &expected_head, &copy_head)? {
            MergeDryRun::Clean { tree_oid } => tree_oid,
            MergeDryRun::Conflict { paths, details } => {
                return Ok(AcceptOutcome::Conflict {
                    conflicting_paths: paths,
                    message: details,
                });
            }
        };

        // 3a. What the accept would do to the project is this merge, on this commit of the
        // project's, for this task and branch: when a look was what led here, that is the
        // name the look gave. The folder is not read again: what is compared here is what is
        // merged. Anything else (the work, the project, the branch) changed since the look.
        if let Some(shown) = shown {
            let name =
                git::snapshot(copy_path, &merged_tree, &expected_head, &record.task_id, &branch)?;
            if name != shown {
                return Err(WorktreeError::ChangedSinceShown);
            }
        }
        // A repository of its own that the merge would bring in would go in as a link to a
        // commit the project does not have, and none of its files: refused, whatever was
        // shown.
        let would_change = git::changes_between(project_dir, &expected_head, &merged_tree)?;
        let embedded = Self::embedded(project_dir, &merged_tree, &would_change);
        if !embedded.is_empty() {
            return Err(WorktreeError::EmbeddedRepository(embedded));
        }
        // A submodule that the merge would move: the board does not look into a
        // submodule's own repository, so it cannot tell that the commit can be had by
        // anyone else. Refused, whatever was shown.
        let moved = Self::submodules_moved(project_dir, &merged_tree, &would_change);
        if !moved.is_empty() {
            return Err(WorktreeError::SubmoduleMoved(moved));
        }

        // 4. Refuse if merging would overwrite any untracked or ignored file in the project folder.
        let merge_touched: HashSet<String> =
            git::diff_tree_paths(project_dir, &expected_head, &merged_tree)?
                .into_iter()
                .collect();
        let main_untracked_or_ignored = git::status_porcelain_z(project_dir, true)?;
        // Git's status of the project's folder before the landing is asked of git, by
        // each path and what git says of it: looked at again where git stops the landing.
        let project_as_it_was = main_untracked_or_ignored.clone();
        // A file where the person has a folder, or a folder where the person has a file, is
        // in the way as much as the same name is.
        let in_the_way = |theirs: &str| {
            let theirs = theirs.trim_end_matches('/');
            merge_touched.iter().any(|ours| {
                ours == theirs
                    || ours.strip_prefix(theirs).is_some_and(|rest| rest.starts_with('/'))
                    || theirs.strip_prefix(ours.as_str()).is_some_and(|rest| rest.starts_with('/'))
            })
        };
        let collisions: Vec<String> = main_untracked_or_ignored
            .into_iter()
            .filter(|e| (e.is_untracked() || e.is_ignored()) && in_the_way(&e.path))
            .map(|e| e.path)
            .collect();
        if !collisions.is_empty() {
            return Ok(AcceptOutcome::BlockedByMainFiles {
                message: format!(
                    "merge would overwrite untracked or ignored project files: {}",
                    collisions.join(", ")
                ),
                paths: collisions,
            });
        }

        // 5. Re-verify project HEAD did not move between dry-run and actual merge.
        let actual_head = git::rev_parse_head(project_dir)?;
        if actual_head != expected_head {
            return Ok(AcceptOutcome::HeadMoved {
                expected: expected_head,
                actual: actual_head,
            });
        }

        // 6. The work, of the very commit that was checked. The task's branch is not asked:
        // a worker may have left it for another branch or for no branch.
        if merged_tree == git::tree_of(project_dir, &expected_head)? {
            // The merge would change nothing in the project. Found by what the project's
            // files would become, and not by the copy's commit having landed before: a
            // landing that was taken back since has its work to land again.
            //
            // Nothing is marked as about to go into the project: nothing does. (Marked
            // with the commit the project already had, an accept that was cut short here
            // was told afterwards as "its work is in the project", which is not known:
            // under a merge setting that keeps the project's side it is not there, T-68.)
            return Self::merged(project_dir, &expected_head, true, copy_path, work.as_ref(), (&to_add, &gone));
        }
        // It lands as one commit, made beside the checkout from the tree that was checked:
        // what the look showed, on the project's commit, and nothing else of the copy. The
        // copy's own commits stay out of the project's history. The checkout is then
        // stepped onto it. Git refuses that step when it would write over a file of the
        // person's that is in no commit, ignored or not, and when the checkout has moved
        // on since: both at the moment of the step, with no gap for either.
        let landing_msg = format!(
            "{}: {task_title}\n\nThe work of {}, as it was shown to whoever accepted it.\n\n{}{copy_head}",
            record.task_id,
            record.branch,
            git::LANDED
        );
        let merged_commit =
            git::commit_of(project_dir, &merged_tree, &expected_head, &landing_msg)?;
        // 6a. Every check has passed: what is left is to put this commit into this branch.
        // Said before it is done, so that it can be written down: that commit in that
        // branch is the proof it was done.
        before(&Merging {
            commit: merged_commit.clone(),
            branch: branch.clone(),
        })?;
        // The step goes into whatever branch is checked out at that moment. It is the one
        // that was checked and written down, or nothing is merged: two branches at the
        // same commit cannot be told apart by the commit.
        let now_on = git::current_branch(project_dir)?;
        if now_on != branch {
            return Err(WorktreeError::NotMerged(format!(
                "the project was switched from {branch} to {now_on} while {} was being accepted; nothing was merged",
                record.task_id
            )));
        }
        match git::step_onto(project_dir, &branch, &merged_commit) {
            Ok(()) => {}
            Err(not_merged @ WorktreeError::NotMerged(_)) => return Err(not_merged),
            Err(stopped) => {
                let actual = git::rev_parse_head(project_dir)?;
                if actual != expected_head {
                    return Ok(AcceptOutcome::HeadMoved {
                        expected: expected_head,
                        actual,
                    });
                }
                // Git names the files it will not write over, each on a line of its own
                // that begins with a tab, whatever language the words around them are in.
                // With such a line, git stopped for files in the project's folder before
                // it wrote anything, and its words are passed on as the reason, whole.
                // The board names no file out of them: a name with a line end in it comes
                // as two lines, and three ways of telling which line is a file each named
                // one that was not in the way (T-69, T-71, T-74). This is asked first: a
                // file the person saved a moment before the step is what git names, and
                // is theirs (T-77).
                if let WorktreeError::Git { stderr, .. } = &stopped {
                    if stderr.split('\n').any(|line| line.starts_with('\t')) {
                        return Ok(AcceptOutcome::BlockedByMainFiles {
                            message: format!(
                                "git would not make the merge in the project's folder. In git's own words: {}",
                                stderr.trim_end()
                            ),
                            paths: Vec::new(),
                        });
                    }
                }
                // Git steps the folder forward first and moves the branch after. Where
                // something refuses the move of the branch (a hook of the project's that
                // git runs for every such move), the work's files are in the project's
                // folder by then, staged, and the branch is where it was. What is said
                // is what is read: the folder's index holds the files the work changes
                // as the work has them.
                let short: String = expected_head.chars().take(10).collect();
                let touched: Vec<String> = merge_touched.iter().cloned().collect();
                if git::index_is_as(project_dir, &merged_tree, &touched).unwrap_or(false) {
                    return Err(WorktreeError::NotMerged(format!(
                        "git did not move the project's branch, which is where it was ({short}), and the files the work changes are staged in the project's folder as the work has them, in no commit. Nothing was merged. In git's own words: {stopped}"
                    )));
                }
                // Anything else that git's status of the folder lists otherwise than
                // before the step, by the names git's status gives.
                if let Ok(now) = git::status_porcelain_z(project_dir, true) {
                    let mut otherwise: Vec<&str> = now
                        .iter()
                        .filter(|entry| !project_as_it_was.contains(entry))
                        .chain(project_as_it_was.iter().filter(|entry| !now.contains(entry)))
                        .map(|entry| entry.path.as_str())
                        .collect();
                    otherwise.sort_unstable();
                    otherwise.dedup();
                    if !otherwise.is_empty() {
                        return Err(WorktreeError::NotMerged(format!(
                            "git did not make the step, and the project's branch is where it was ({short}). Git's status of the project's folder lists these otherwise than before the step: {}. Nothing was merged. In git's own words: {stopped}",
                            otherwise.join(", ")
                        )));
                    }
                }
                // Git stopped for a reason of its own (a signature it wants, a hook of
                // the project's) with the folder as it was: passed on as git's error.
                return Err(stopped);
            }
        }
        Self::merged(project_dir, &merged_commit, false, copy_path, work.as_ref(), (&to_add, &gone))
    }

    /// The one place that says "merged": only with the work in what the project has checked
    /// out now, whatever git said on the way.
    ///
    /// `landed` is the commit the work is in: the one the accept made, or what the project
    /// had checked out when nothing was left to land. A hook of the project's may have
    /// committed on top of it since, and that commit is the hook's: what is named is
    /// `landed`.
    ///
    /// `nothing_landed`: merging the work changed nothing, and no commit was made. That is
    /// said as what it is, and not as a merge.
    ///
    /// Then, and only then, the copy takes the commit of its changes
    /// ([`WorktreeManager::copy_takes`]). Whatever comes of that, the work is merged.
    fn merged(
        project_dir: &Path,
        landed: &str,
        nothing_landed: bool,
        copy_path: &Path,
        work: Option<&Work>,
        changed: (&[String], &[String]),
    ) -> Result<AcceptOutcome, WorktreeError> {
        let checked_out = git::rev_parse_head(project_dir)?;
        if !git::is_ancestor(project_dir, landed, &checked_out) {
            return Err(WorktreeError::NotMerged(format!(
                "the work ({}) is not in what the project has checked out",
                landed.chars().take(10).collect::<String>()
            )));
        }
        Ok(AcceptOutcome::Merged {
            merged_commit: landed.to_owned(),
            committed_leftovers: work.is_some_and(|work| Self::copy_takes(copy_path, work, changed)),
            nothing_landed,
        })
    }

    /// Once the work has landed, the copy takes the commit of its changes: they are
    /// staged, and what the copy has checked out is moved onto that commit. So the copy
    /// is as its last commit has it, and can be removed.
    ///
    /// Only when the copy is as it was when the work was made a commit of: its changes
    /// make the tree that was committed, and what it has checked out is at the commit
    /// that one stands on (git moves it only then). Otherwise what it has checked out is
    /// not moved, and its changes are in no commit of its branch, staged by then or
    /// not; they are in the project. Says whether
    /// the copy took the commit. Nothing here turns "merged" into anything else.
    ///
    /// The branch that moves is the copy's own or one its worker made. It cannot be the
    /// project's: that one is at the landing by now, and not at the commit the work
    /// stands on.
    fn copy_takes(copy_path: &Path, work: &Work, (to_add, gone): (&[String], &[String])) -> bool {
        at_this_point("the work has landed, and the copy has not taken its commit");
        // Asked first, with nothing touched: the copy's changes still make that tree.
        if !git::tree_with(copy_path, to_add, gone).is_ok_and(|now| now == work.tree) {
            return false;
        }
        let staged = git::unstage_gone(copy_path, gone).and_then(|()| git::stage_individual_paths(copy_path, to_add));
        if staged.is_err() || !git::write_tree(copy_path).is_ok_and(|now| now == work.tree) {
            return false;
        }
        let moved = match git::head_names(copy_path) {
            Ok(Some(branch)) => git::move_branch(copy_path, &branch, &work.commit, &work.stands_on, &work.message),
            Ok(None) => git::move_own_head(copy_path, &work.commit, &work.stands_on, &work.message),
            Err(why) => Err(why),
        };
        moved.is_ok()
    }

    /// Takes away what a failed making of a copy left: the checkout git has registered now
    /// and had not in `before`, at the copy's folder and on its branch; then an empty
    /// folder, the two files beside it, and the branch if it is there now, which it was not
    /// before.
    fn discard_made_since(
        &self,
        project_dir: &Path,
        before: &[git::Checkout],
        record: &WorktreeRecord,
    ) {
        if let Ok(now) = git::worktrees_registered(project_dir) {
            let copy_path = Path::new(&record.path);
            for made in now.iter().filter(|made| {
                !before.iter().any(|was| was.at == made.at)
                    && made.branch.as_deref() == Some(record.branch.as_str())
                    && git::same_place(Path::new(&made.at), copy_path)
            }) {
                let _ = git::run_git(project_dir, &["worktree", "remove", "--force", &made.at]);
            }
        }
        self.discard_leftovers(project_dir, record);
    }

    /// The rest of a copy that is no longer registered: its folder if nothing is in it, the
    /// two files beside it, and its branch. Git itself keeps a branch a checkout stands on.
    fn discard_leftovers(&self, project_dir: &Path, record: &WorktreeRecord) {
        let _ = fs::remove_dir(&record.path);
        let _ = fs::remove_file(excludes_path(&record.path));
        let _ = fs::remove_file(git_config_path(&record.path));
        if git::branch_exists(project_dir, &record.branch) {
            let _ = git::run_git(project_dir, &["branch", "-D", &record.branch]);
        }
    }

    /// Takes away a copy that was just made and never given to anyone: its folder, the two
    /// files beside it and its branch. Nobody has worked in it, so nothing is asked.
    ///
    /// The copy is what git has on the copy's branch at the copy's folder: both are asked.
    /// A checkout under this folder's name on another branch, or on this branch at another
    /// folder, is somebody else's and is left alone.
    pub fn discard_new_copy(&self, project_dir: &Path, record: &WorktreeRecord) {
        let copy_path = Path::new(&record.path);
        let ours = git::worktrees_registered(project_dir)
            .unwrap_or_default()
            .into_iter()
            .find(|made| {
                made.branch.as_deref() == Some(record.branch.as_str())
                    && git::same_place(Path::new(&made.at), copy_path)
            });
        let Some(ours) = ours else {
            return;
        };
        let _ = git::run_git(project_dir, &["worktree", "remove", "--force", &ours.at]);
        self.discard_leftovers(project_dir, record);
    }

    /// Why a copy is kept when a program has its working folder inside it, or when that
    /// cannot be told; nothing when nobody works in it.
    fn kept_for_whoever_works_in(copy_path: &Path) -> Option<RemoveOutcome> {
        match cf_process::tree::working_in(copy_path) {
            Some(nobody) if nobody.is_empty() => None,
            Some(pids) => {
                let named: Vec<String> = pids.iter().map(u32::to_string).collect();
                Some(RemoveOutcome::Kept {
                    explanation: format!(
                        "a program is still working in it (process {})",
                        named.join(", ")
                    ),
                    blocking_paths: Vec::new(),
                    anyway_removes: false,
                })
            }
            None => Some(RemoveOutcome::Kept {
                explanation: "it could not be told whether a program is still working in it"
                    .to_owned(),
                blocking_paths: Vec::new(),
                anyway_removes: false,
            }),
        }
    }

    /// Where a task's copy is, as git has it. The copy is the checkout git made for it,
    /// known by git's own name for it; not whatever stands at its folder, and not whatever
    /// has its branch checked out.
    ///
    /// An error whenever it cannot be told: the project's folder away, a copy that cannot
    /// be seen or read, a repository that is not the copy's answering at the project's
    /// folder, a record of git's that does not say where the checkout is. Nothing is
    /// concluded from any of that. "Git has no such checkout" is said only when git
    /// answered, for the copy's own repository, about a copy whose name is known.
    fn whereabouts(
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<Whereabouts, WorktreeError> {
        let copy_path = Path::new(&record.path);
        // Asked first, and its answer needed: what git has registered for this project.
        let registered = git::worktrees_registered(project_dir)?;
        // Git answers at the project's folder for whatever repository that folder is in. The
        // copy's own repository has the commit the copy was made from; one that does not is
        // another (a project that lost its own `.git` is answered for by the one around
        // it), and nothing it says is about this copy.
        if !git::has_commit(project_dir, &record.base_commit) {
            return Err(WorktreeError::Git {
                cmd: format!("git -C {} cat-file -e {}", project_dir.display(), record.base_commit),
                stderr: "the repository that answers at the project's folder does not have the \
                         commit this copy was made from: it is not the copy's repository"
                    .to_owned(),
            });
        }
        let at_the_folder = registered
            .iter()
            .any(|made| git::same_place(Path::new(&made.at), copy_path));
        // "Cannot be seen" is an error, not "is not there".
        let there = copy_path.try_exists()?;
        // What the folder says of itself, when it is there and is a linked checkout.
        let own = if there {
            git::linked_checkout(copy_path)?
        } else {
            None
        };
        if let Some(own) = &own {
            // Git answers at the project's folder for whatever repository that folder is
            // in. It must be the one the copy belongs to: a project that has lost its own
            // `.git` is answered for by the repository around it.
            let asked = git::common_dir(project_dir)?;
            if !git::same_place(&asked, &own.common_dir) {
                return Err(WorktreeError::Git {
                    cmd: format!("git -C {} worktree list", project_dir.display()),
                    stderr: format!(
                        "git answers there for the repository at {}, and the copy belongs to \
                         the one at {}",
                        asked.display(),
                        own.common_dir.display()
                    ),
                });
            }
        }
        // For a copy made before names were kept: the name the folder itself gives.
        let name = record
            .git_name
            .clone()
            .or_else(|| own.as_ref().map(|own| own.name.clone()));
        let Some(name) = name else {
            // No name on record, and the folder gives none: it is away, or is no checkout.
            return Ok(if there {
                Whereabouts::NotTheCopy
            } else if at_the_folder {
                Whereabouts::FolderAway
            } else {
                // Nothing says which of git's checkouts it is, if any. Not the task's
                // branch either: the person may have that checked out in the project
                // itself, to look at it.
                Whereabouts::CannotTell(
                    registered
                        .iter()
                        .filter(|made| !git::same_place(Path::new(&made.at), project_dir))
                        .map(|made| made.at.clone())
                        .collect(),
                )
            });
        };
        Ok(match git::worktree_named(project_dir, &name)? {
            Some(at) if git::same_place(&at, copy_path) => {
                if !there {
                    Whereabouts::FolderAway
                } else if own.is_some_and(|own| own.name == name) {
                    Whereabouts::Here
                } else {
                    // The folder says itself which checkout it is: a folder somebody put in
                    // the copy's place is not the copy.
                    Whereabouts::NotTheCopy
                }
            }
            Some(at) => Whereabouts::Moved(at),
            None if there => Whereabouts::NotTheCopy,
            None => Whereabouts::Gone,
        })
    }

    /// What is said of a copy that is not a checkout at its folder; nothing when it is there
    /// and is to be looked at. Nothing is removed that is not the copy at the copy's folder:
    /// a copy that was moved is left where it is, a folder git does not know is left, and
    /// git is not told to let go of a checkout whose folder is away. `the_persons_word` is
    /// their saying that a copy the board cannot find is gone.
    fn unless_here(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
        the_persons_word: bool,
        branch: BranchRule,
    ) -> Result<Option<RemoveOutcome>, WorktreeError> {
        let kept = |explanation: String, anyway_removes: bool| {
            Some(RemoveOutcome::Kept {
                explanation,
                blocking_paths: Vec::new(),
                anyway_removes,
            })
        };
        let gone = || {
            let tidied = self.tidy(project_dir, record, branch);
            Some(RemoveOutcome::NotThere {
                branch_deleted: tidied.deleted,
                branch_left: tidied.left,
            })
        };
        Ok(match Self::whereabouts(project_dir, record)? {
            Whereabouts::Here => None,
            // Git still has the checkout, and with it what was staged there. A folder that
            // was moved with the file manager would be left with no index if git were told
            // to let go: the person says which it was.
            Whereabouts::FolderAway => kept(
                format!(
                    "its folder is not at {path} now, and git still has the checkout, with \
                     whatever was staged in it. If it is on a disk that is away, bring that \
                     back and ask again. If the folder was moved, tell git where it is \
                     with: git worktree repair <where it is now>. Only if it was deleted, \
                     tell git with: git worktree remove --force {quoted}; then ask again",
                    path = record.path,
                    quoted = quoted(&record.path),
                ),
                false,
            ),
            Whereabouts::Moved(at) => kept(
                format!(
                    "it was moved: git has it at {at} now, and nothing there is touched. Move \
                     it back with: git worktree move {from} {back}; or remove it there \
                     yourself with: git worktree remove {from}; then ask again",
                    at = at.display(),
                    from = quoted(&at.to_string_lossy()),
                    back = quoted(&record.path),
                ),
                false,
            ),
            Whereabouts::NotTheCopy => kept(
                format!(
                    "what is at {} is not a checkout git has for this task any more, and the \
                     board does not delete a folder it cannot tell is the copy. Remove the \
                     folder yourself, then ask again",
                    record.path
                ),
                false,
            ),
            Whereabouts::Gone => gone(),
            // On the person's word the board lets go of its own row, and of nothing else:
            // it could not tell what became of the copy, so the task's branch stays.
            Whereabouts::CannotTell(_) if the_persons_word => {
                let _ = fs::remove_file(excludes_path(&record.path));
                let _ = fs::remove_file(git_config_path(&record.path));
                Some(RemoveOutcome::NotThere {
                    branch_deleted: None,
                    branch_left: git::branch_tip(project_dir, &record.branch).map(|_| {
                        format!(
                            "{} is left as it is, since the board could not tell what became \
                             of the copy",
                            record.branch
                        )
                    }),
                })
            }
            Whereabouts::CannotTell(others) => kept(
                format!(
                    "nothing is at {path}, and this copy was made before the board kept \
                     git's name for copies: it cannot tell whether the copy was removed or \
                     moved. Git has {others} now. If none of that is this task's copy, the \
                     board lets go of it, and removes nothing, with: cf4 copy remove {task} \
                     --anyway",
                    path = record.path,
                    task = record.task_id,
                    others = if others.is_empty() {
                        "no other checkout of the project".to_owned()
                    } else {
                        format!("these checkouts of the project: {}", others.join(", "))
                    },
                ),
                // Nothing would be removed, so removing is not what is offered.
                false,
            ),
        })
    }

    /// After git was asked to remove the copy: it is said to be removed only when it is seen
    /// to be gone, folder and checkout.
    fn seen_gone(project_dir: &Path, record: &WorktreeRecord) -> Result<(), WorktreeError> {
        let copy_path = Path::new(&record.path);
        // Looked at, not assumed: a look that fails is an error, not "gone".
        let still_listed = git::worktrees_registered(project_dir)?
            .iter()
            .any(|made| git::same_place(Path::new(&made.at), copy_path));
        if copy_path.try_exists()? || still_listed {
            return Err(WorktreeError::Git {
                cmd: format!("git worktree remove {}", record.path),
                stderr: "git ended well, and the copy is still there".to_owned(),
            });
        }
        Ok(())
    }

    /// What is left beside a copy that is gone: the two files of the board's beside its
    /// folder, and the task's branch. Says what became of the branch.
    ///
    /// **The board never force-deletes a branch.** After an accept
    /// ([`BranchRule::DeleteWhenMerged`]) the branch is deleted when its tip is one of the
    /// project's own branch, and then by git's own guard (`git branch -d`). Any other
    /// branch is left, and said, with the command that deletes it.
    ///
    /// An accepted task lands as one commit of the board's, so the commits made in its copy
    /// are not in the project's history, and the branch that has them is left. That is
    /// the price of deleting nothing on a guess: whether the project holds what a branch
    /// has was judged by what a merge would do, then by which commit the board had landed,
    /// and each was untrue under a merge setting of the project's that keeps its own side
    /// (T-62, T-64, T-66). The history is the only thing git itself vouches for.
    ///
    /// The board looks at the branch by its exact name (a tag may have the same one)
    /// against the project's own branch by name (what the project has checked out may be no
    /// branch at all, and then nothing is judged), and leaves a branch that anything has
    /// checked out.
    fn tidy(&self, project_dir: &Path, record: &WorktreeRecord, rule: BranchRule) -> Tidied {
        let _ = fs::remove_file(excludes_path(&record.path));
        let _ = fs::remove_file(git_config_path(&record.path));
        let branch = record.branch.as_str();
        let mut tidied = Tidied::default();
        let Some(tip) = git::branch_tip(project_dir, branch) else {
            return tidied;
        };
        let left = |why: String| Tidied {
            deleted: None,
            left: Some(why),
        };
        // The one thing that is compared: whether the branch's tip is in the history of
        // the branch the project has checked out. `None`: the project has none checked
        // out, or one with no commit yet, and nothing was compared.
        let own = git::current_branch(project_dir).ok();
        let in_the_history = own
            .as_ref()
            .and_then(|own| git::in_history(project_dir, &tip, &format!("refs/heads/{own}")));
        let short: String = tip.chars().take(10).collect();
        // What is said of a branch that is left is its name, its tip and that: nothing of
        // whose commits it has, which the board does not know. The command stands inside
        // its sentence, so that no full stop is copied with it.
        let not_in_the_history = |own: &str| {
            format!(
                "{branch} is left: its last commit ({short}) is not in {own}'s history; git branch -D {branch} deletes it all the same"
            )
        };
        let not_compared = || {
            format!(
                "{branch} is left: its last commit ({short}) was compared with no branch of the project's (the project's folder is on none, or on one with no commit yet); git branch -d {branch} deletes it if git finds it merged"
            )
        };
        if rule == BranchRule::Leave {
            return left(match (&own, in_the_history) {
                (Some(_), Some(true)) => {
                    format!("{branch} is left as it is; git branch -d {branch} deletes it when you no longer want it")
                }
                (Some(own), Some(false)) => not_in_the_history(own),
                _ => not_compared(),
            });
        }
        // One name on a file system that takes two spellings for one.
        let same_name = |other: &str| other.eq_ignore_ascii_case(branch);
        match git::worktrees_registered(project_dir) {
            Ok(registered) => {
                if let Some(holder) = registered
                    .iter()
                    .find(|made| made.branch.as_deref().is_some_and(same_name))
                {
                    return left(format!(
                        "{branch} could not be deleted (it is checked out at {})",
                        holder.at
                    ));
                }
            }
            Err(why) => {
                return left(format!(
                    "{branch} is left: it could not be told whether it is checked out ({why})"
                ))
            }
        }
        match (&own, in_the_history) {
            (Some(_), Some(true)) => {}
            (Some(own), Some(false)) => return left(not_in_the_history(own)),
            _ => return left(not_compared()),
        }
        // Its commits are the project's own. Git is asked with its own guard, which also
        // knows of a bisect and the like.
        match git::run_git(project_dir, &["branch", "-d", branch]) {
            Ok(_) => tidied.deleted = Some(branch.to_owned()),
            Err(refused) => {
                let said = match &refused {
                    WorktreeError::Git { stderr, .. } => {
                        stderr.lines().next().unwrap_or("").trim().to_owned()
                    }
                    other => other.to_string(),
                };
                tidied.left = Some(format!(
                    "{branch} could not be deleted ({})",
                    said.trim_start_matches("error: ").trim_start_matches("fatal: ")
                ));
            }
        }
        tidied
    }

    /// Takes a copy away on the person's word, whatever it holds that exists nowhere else:
    /// work that is in no commit of the project's, files of the worker's own, lent files it
    /// changed. They were shown the reason and the files first ([`remove_kept_copy`]). Their
    /// word does not cover three things: a program that works in the copy does not have its
    /// folder taken from under it; a copy that was moved is not followed; and the task's
    /// branch is left, with whatever commits it holds, and the command for it named.
    ///
    /// [`remove_kept_copy`]: Self::remove_kept_copy
    pub fn remove_copy_anyway(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<RemoveOutcome, WorktreeError> {
        if let Some(said) = self.unless_here(project_dir, record, true, BranchRule::Leave)? {
            return Self::with_what_was_set_aside(project_dir, record, said);
        }
        let copy_path = Path::new(&record.path);
        if let Some(kept) = Self::kept_while_locked(project_dir, copy_path)? {
            return Ok(kept);
        }
        if let Some(kept) = Self::kept_for_whoever_works_in(copy_path) {
            return Ok(kept);
        }
        let aside = aside_path(&record.path);
        if let Some(kept) = Self::put_back_from_before(copy_path, &aside)? {
            return Ok(kept);
        }
        // Lent folders may be closed to writing, and git would stop at them: they are set
        // aside, and go once git has removed the folder. Only what is lent still: a file
        // the project gave the copy through git is git's to remove. Where git refuses
        // all the same (a checkout the person locked), they are put back: the copy is as
        // it was, and the refusal is git's.
        let lent = Lent::read(project_dir, copy_path, record);
        let removed = carry::set_aside(copy_path, &aside, &lent.names_now(project_dir, copy_path))
            .and_then(|()| git::run_git(project_dir, &["worktree", "remove", "--force", &record.path]).map(|_| ()));
        if let Err(why) = removed {
            let _ = carry::bring_back(copy_path, &aside);
            return Err(why);
        }
        // Git has removed the folder. Nothing is put back from here on: whatever is at
        // the copy's path now is not the copy.
        at_this_point("git has removed the folder");
        if let Some(kept) = Self::unless_seen_gone(project_dir, record, &aside) {
            return Ok(kept);
        }
        // On the person's word the copy goes with what it holds: the lent files too,
        // changed or not.
        if let Err(why) = carry::drop_all_set_aside(&aside) {
            return Ok(Self::set_aside_folder_stays(&aside, &why));
        }
        Ok(RemoveOutcome::Removed {
            branch_left: self.tidy(project_dir, record, BranchRule::Leave).left,
        })
    }

    /// The look the person asks for at a kept copy (`cf4 copy remove <T-n>`): the copy goes
    /// when nothing in it would be lost. The task's branch is left, and the command for it
    /// is named.
    pub fn remove_kept_copy(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<RemoveOutcome, WorktreeError> {
        self.remove_carefully(project_dir, record, BranchRule::Leave)
    }

    /// The look an accept takes at the copy it has just merged: the copy goes when nothing
    /// in it would be lost, and its branch with it when nothing in that would be.
    pub fn remove_copy(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
    ) -> Result<RemoveOutcome, WorktreeError> {
        self.remove_carefully(project_dir, record, BranchRule::DeleteWhenMerged)
    }

    fn remove_carefully(
        &self,
        project_dir: &Path,
        record: &WorktreeRecord,
        branch: BranchRule,
    ) -> Result<RemoveOutcome, WorktreeError> {
        if let Some(said) = self.unless_here(project_dir, record, false, branch)? {
            return Self::with_what_was_set_aside(project_dir, record, said);
        }
        let copy_path = Path::new(&record.path);
        if let Some(kept) = Self::kept_while_locked(project_dir, copy_path)? {
            return Ok(kept);
        }
        // What a removal that did not end (the host was stopped in the middle of it) had
        // set aside goes back first: everything below looks at the copy as it was.
        let aside = aside_path(&record.path);
        if let Some(kept) = Self::put_back_from_before(copy_path, &aside)? {
            return Ok(kept);
        }

        // Nobody may be working in it. This asks nothing about who started whom: a program
        // whose folder this is would have it taken from under it, and what it wrote next
        // would be lost. It is a look of its own, beside everything known about the seat's
        // terminal, and it comes first: whoever was there and has gone has finished writing,
        // and what they wrote is seen by everything that is looked at below. Looked at the
        // other way round, a save that lands after the files were compared and before its
        // program is gone would go with the copy.
        if let Some(kept) = Self::kept_for_whoever_works_in(copy_path) {
            return Ok(kept);
        }

        // What git itself is in the middle of there. It holds that in its own folder for the
        // checkout, with whatever it set aside (the changes `--autostash` put by for a
        // merge, the commits a rebase has yet to replay), and none of it shows as a changed
        // file: removing the checkout lets go of it.
        let unfinished = git::unfinished_work(copy_path)?;
        if !unfinished.is_empty() {
            return Ok(RemoveOutcome::Kept {
                // Said as what was found: whether it is something to finish, or something
                // git or a tool left behind, is for whoever looks at it there.
                explanation: format!(
                    "git's own folder for it holds more than a quiet copy's ({}), which may be \
                     work that is nowhere else; look at it there, and finish it or give it up, \
                     before the copy is removed",
                    unfinished.join(", ")
                ),
                blocking_paths: Vec::new(),
                anyway_removes: true,
            });
        }

        // What the copy has checked out now, on whatever branch or none: a commit made after
        // the merge, or on a branch of the worker's own, lives in this copy alone. It is
        // looked for in the project's own branch, by name: a project that has no branch
        // checked out (the person looking at a commit) is not judged against, since what
        // it has checked out then is on no branch once they switch back.
        let copy_head = git::rev_parse_head(copy_path)?;
        // A file staged or committed in the copy under a lent name is in none of the lists
        // below (they leave lent paths out), and the lent files are taken away first: a
        // staged one would be the last of its kind.
        let lent = Lent::read(project_dir, copy_path, record);
        let held = Self::under_lent_names(copy_path, &lent, &copy_head)?;
        if !held.is_empty() {
            return Ok(RemoveOutcome::Kept {
                explanation: "the copy's index has entries under names that are only lent to it; \
                              take them out there, or keep what they hold, before the copy is removed"
                    .to_owned(),
                blocking_paths: held.under_lent_names(),
                anyway_removes: true,
            });
        }

        // Check both uncommitted changes AND non-carried ignored files (`git worktree remove` deletes ignored files silently).
        let dirty_or_ignored: Vec<String> = git::status_porcelain_z(copy_path, true)?
            .into_iter()
            .filter(|e| !lent.is(&e.path))
            .map(|e| e.path)
            .collect();
        if !dirty_or_ignored.is_empty() {
            return Ok(RemoveOutcome::Kept {
                explanation:
                    "worktree has uncommitted changes or non-carried ignored files; kept for safety"
                        .to_owned(),
                blocking_paths: dirty_or_ignored,
                anyway_removes: true,
            });
        }

        // A lent harness file that is new or changed in the copy exists nowhere else.
        let changed =
            carry::changed_since_lent(project_dir, copy_path, &lent.names_now(project_dir, copy_path))?;
        if !changed.is_empty() {
            return Ok(RemoveOutcome::Kept {
                explanation: "files lent to the copy are not as the project has them now \
                              (changed in the copy or in the project since), or could not be \
                              read to be compared; kept for safety"
                    .to_owned(),
                blocking_paths: changed,
                anyway_removes: true,
            });
        }

        // Removing a checkout lets go of the commit it has checked out. With a branch
        // checked out there, a commit is the branch's, and one made while this cleanup
        // looks is too; git refuses to delete a branch that a checkout has, and the board
        // force-deletes none. With no branch checked out, the copy is kept: whatever its
        // commit was a moment ago, one made there now would be held by nothing (T-67,
        // T-68). What is said is what was checked, and the one command that keeps what is
        // checked out: switching to another branch would leave it behind (T-69).
        let no_branch = || -> Result<Option<RemoveOutcome>, WorktreeError> {
            // Git's own word that no branch is checked out; when git cannot say, that is
            // an error, and not this sentence.
            if git::branch_checked_out(copy_path)?.is_some() {
                return Ok(None);
            }
            let at: String = git::rev_parse_head(copy_path)?.chars().take(10).collect();
            Ok(Some(RemoveOutcome::Kept {
                explanation: format!(
                    "no branch is checked out there (it is at {at}); give what is checked out a branch there (git switch -c <name>) and ask again"
                ),
                blocking_paths: Vec::new(),
                anyway_removes: true,
            }))
        };
        if let Some(kept) = no_branch()? {
            return Ok(kept);
        }
        // The lent files are set aside first: git would stop at a lent folder that is
        // closed to writing. Moved, each under its own name, to a folder beside the copy;
        // not deleted. From here on, whatever stops the removal puts them back as they
        // are, and the copy is as it was: with a save that landed in one meanwhile, and
        // without one its worker had taken out (T-71).
        let lent_now = lent.names_now(project_dir, copy_path);
        let stays = |kept: RemoveOutcome| -> RemoveOutcome {
            let not_back = match carry::bring_back(copy_path, &aside) {
                Ok(taken) if taken.is_empty() => return kept,
                Ok(taken) => format!(
                    "the copy has something under these names again, and what was set aside of them is at {}: {}",
                    aside.display(),
                    taken.join(", ")
                ),
                Err(why) => format!("they could not all be put back ({why}): what was not is at {}", aside.display()),
            };
            match kept {
                RemoveOutcome::Kept { explanation, blocking_paths, .. } => RemoveOutcome::Kept {
                    explanation: format!("{explanation}; the files lent to it had been set aside for the removal, and {not_back}"),
                    blocking_paths,
                    // Not offered: a removal begins by putting those back.
                    anyway_removes: false,
                },
                other => other,
            }
        };
        let back_and = |why: WorktreeError| -> WorktreeError {
            let _ = carry::bring_back(copy_path, &aside);
            why
        };
        carry::set_aside(copy_path, &aside, &lent_now).map_err(back_and)?;
        at_this_point("the lent files are set aside");
        // They are compared with the project's once more, where they are now: a save that
        // landed in one after the first comparison and before it was moved is in it.
        let changed = carry::changed_since_lent(project_dir, &aside, &lent_now).map_err(back_and)?;
        if !changed.is_empty() {
            return Ok(stays(RemoveOutcome::Kept {
                explanation: "files lent to the copy are not as the project has them now: compared a second time, once they were set aside for the removal, these differ".to_owned(),
                blocking_paths: changed,
                anyway_removes: true,
            }));
        }
        at_this_point("the lent files are compared");
        // Then the two things that something else may have changed while this looked are
        // asked once more, of the copy as it is now, and the folder goes at once after:
        // git's status of it, and the branch. Nothing is left out of the status this
        // time: the lent files are out of the copy, so a file under a lent name is one
        // that was put there since (git removes an ignored file without a word).
        let changed_meanwhile: Vec<String> = git::status_porcelain_z(copy_path, true)
            .map_err(back_and)?
            .into_iter()
            .map(|e| e.path)
            .collect();
        if !changed_meanwhile.is_empty() {
            return Ok(stays(RemoveOutcome::Kept {
                explanation: "git's status of the copy, asked again once the files lent to it were set aside, names these".to_owned(),
                blocking_paths: changed_meanwhile,
                anyway_removes: true,
            }));
        }
        if let Some(kept) = no_branch().map_err(back_and)? {
            return Ok(stays(kept));
        }
        at_this_point("git is asked to remove the folder");
        if let Err(why) = git::run_git(project_dir, &["worktree", "remove", &record.path]) {
            // Git's own refusal (a checkout the person locked, a file written in this very
            // moment): said in git's words, with the copy as it was.
            return Ok(stays(RemoveOutcome::Kept {
                explanation: format!("git would not remove its folder: {why}"),
                blocking_paths: Vec::new(),
                // Not offered: the removal on the person's word asks the same git.
                anyway_removes: false,
            }));
        }
        // Git has removed the folder. Nothing is put back from here on: whatever is at
        // the copy's path now is not the copy (put back there, the lent files made a
        // plain folder in the copy's place, which the board then would not touch: T-72).
        at_this_point("git has removed the folder");
        // The copy is looked for once more, and then what was set aside goes, file by
        // file, each compared with the project's as it goes: a program that had one open
        // may have written to it since the comparison before git's removal.
        if let Some(kept) = Self::unless_seen_gone(project_dir, record, &aside).or_else(|| Self::unless_dropped(project_dir, &aside)) {
            return Ok(kept);
        }
        Ok(RemoveOutcome::Removed {
            branch_left: self.tidy(project_dir, record, branch).left,
        })
    }

    /// Git has reported the copy's folder removed, and it is looked for once more. When
    /// that look does not find it gone (something is at its path, git lists the checkout
    /// still, or the look itself failed), the board keeps its line for the copy and says
    /// what the look gave, and where the files lent to it are set aside when some are.
    /// As a reply and not an error: an accept turns an error into "kept, and removable
    /// on your word", which is not so of something that is not known to be the copy
    /// (T-73).
    fn unless_seen_gone(project_dir: &Path, record: &WorktreeRecord, aside: &Path) -> Option<RemoveOutcome> {
        let why = Self::seen_gone(project_dir, record).err()?;
        let set_aside = match carry::set_aside_there(aside) {
            Ok(there) if there.is_empty() => String::new(),
            _ => format!(" The files lent to it are set aside at {}, and stay there.", aside.display()),
        };
        Some(RemoveOutcome::Kept {
            explanation: format!(
                "git reported its folder removed, and the look after that did not find it gone: {why}.{set_aside} Ask again"
            ),
            blocking_paths: Vec::new(),
            anyway_removes: false,
        })
    }

    /// Removes what was set aside from a copy that is gone, each file as it is found to be
    /// as the project has it ([`carry::drop_what_is_as_the_project_has_it`]). When a file
    /// is not, or the folder cannot be removed, the board keeps its line for the copy and
    /// says so: removal on the person's word is not offered, since there is no copy to
    /// remove.
    fn unless_dropped(project_dir: &Path, aside: &Path) -> Option<RemoveOutcome> {
        match carry::drop_what_is_as_the_project_has_it(project_dir, aside) {
            Ok(kept) if kept.is_empty() => None,
            Ok(kept) => Some(RemoveOutcome::Kept {
                explanation: format!(
                    "its folder is gone, and the folder {}, where a removal sets the files lent to a copy aside, holds these, which could not be shown to be as the project has them now. Keep what you want of them, remove that folder, then ask again",
                    aside.display()
                ),
                blocking_paths: kept,
                anyway_removes: false,
            }),
            Err(why) => Some(Self::set_aside_folder_stays(aside, &why)),
        }
    }

    fn set_aside_folder_stays(aside: &Path, why: &WorktreeError) -> RemoveOutcome {
        RemoveOutcome::Kept {
            explanation: format!(
                "its folder is removed, and the folder {}, where the files lent to it were set aside, could not be removed ({why}). Keep what you want of what it holds, remove that folder, then ask again",
                aside.display()
            ),
            blocking_paths: Vec::new(),
            anyway_removes: false,
        }
    }

    /// A checkout the person has locked (`git worktree lock`) is kept, and said first:
    /// the board removes no locked checkout, also not on the person's word, so no reply
    /// below this one offers that for a copy it cannot work on (T-74). (Git itself
    /// removes one when told to twice over; the board does not tell it so.) Git's own word of
    /// the lock, read from its list of checkouts.
    fn kept_while_locked(project_dir: &Path, copy_path: &Path) -> Result<Option<RemoveOutcome>, WorktreeError> {
        // (A list that cannot be read says nothing of a lock; git's own refusal says it
        // later.)
        let locked = git::worktrees_registered(project_dir)
            .unwrap_or_default()
            .into_iter()
            .find(|made| git::same_place(Path::new(&made.at), copy_path))
            .and_then(|made| made.locked);
        Ok(locked.map(|why| RemoveOutcome::Kept {
            explanation: format!(
                "git has this checkout locked{}, and the board removes no locked checkout. Unlock it, then ask again",
                if why.is_empty() { String::new() } else { format!(" ({why})") }
            ),
            blocking_paths: Vec::new(),
            anyway_removes: false,
        }))
    }

    /// Puts back what an earlier removal of this copy had set aside and neither put back
    /// nor removed: the host was stopped in the middle of it, or the copy had something
    /// under a name again. Says why the copy is kept when something still cannot go back.
    fn put_back_from_before(copy_path: &Path, aside: &Path) -> Result<Option<RemoveOutcome>, WorktreeError> {
        let taken = carry::bring_back(copy_path, aside)?;
        if taken.is_empty() {
            return Ok(None);
        }
        Ok(Some(RemoveOutcome::Kept {
            explanation: format!(
                "the folder {}, where a removal sets the files lent to a copy aside, holds these, and the copy has something under their names: they were left there. Keep what you want of each, remove that folder, then ask again",
                aside.display()
            ),
            blocking_paths: taken,
            anyway_removes: false,
        }))
    }

    /// For a copy that is not there any more: what a removal that did not end had set
    /// aside from it. It goes when all of it is as the project has it now. Else it is
    /// left, and the board keeps its line for the copy, with where the files are.
    fn with_what_was_set_aside(
        project_dir: &Path,
        record: &WorktreeRecord,
        said: RemoveOutcome,
    ) -> Result<RemoveOutcome, WorktreeError> {
        let aside = aside_path(&record.path);
        let there = carry::set_aside_there(&aside)?;
        if !said.copy_is_gone() {
            // A copy that is kept for where it is (moved, away, something else at its
            // path) and has lent files set aside: where those are is said with it.
            return Ok(match said {
                RemoveOutcome::Kept { explanation, blocking_paths, anyway_removes } if !there.is_empty() => RemoveOutcome::Kept {
                    explanation: format!(
                        "{explanation}; files lent to it are set aside at {}, and stay there",
                        aside.display()
                    ),
                    blocking_paths,
                    anyway_removes,
                },
                other => other,
            });
        }
        Ok(Self::unless_dropped(project_dir, &aside).unwrap_or(said))
    }
}

/// Where a task's copy is, as git has it.
enum Whereabouts {
    /// Git has it at the copy's folder, and the folder is that checkout.
    Here,
    /// Git has it at the copy's folder, and the folder is not there: moved or deleted with
    /// something other than git.
    FolderAway,
    /// Git has it somewhere else: it was moved.
    Moved(PathBuf),
    /// Something is at the copy's folder, and it is not the copy: not a linked checkout, or
    /// another one.
    NotTheCopy,
    /// Git has no such checkout, and nothing is at the copy's folder.
    Gone,
    /// A copy with no name on record, and nothing at its folder: removed or moved, and
    /// nothing says which. With it, the checkouts git has besides the project's own.
    CannotTell(Vec<String>),
}

/// What is done with a task's branch once its copy is gone.
#[derive(Clone, Copy, PartialEq, Eq)]
enum BranchRule {
    /// After an accept: deleted when the board and git both find nothing in it that the
    /// project lacks.
    DeleteWhenMerged,
    /// When the person asked for a kept copy to be removed: left, with the command named.
    Leave,
}

/// What became of a task's branch when what was left beside its copy was tidied.
#[derive(Default)]
struct Tidied {
    /// The branch, when it was deleted now.
    deleted: Option<String>,
    /// Why the branch is still there, when it is.
    left: Option<String>,
}

/// A path as it can be pasted into a shell, whatever is in its name.
fn quoted(path: &str) -> String {
    format!("'{}'", path.replace('\'', "'\\''"))
}

fn sanitize_segment(raw: &str) -> Result<String, WorktreeError> {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                c
            } else {
                '-'
            }
        })
        .collect();
    if cleaned.is_empty() || cleaned == "." || cleaned == ".." || cleaned.contains("..") {
        return Err(WorktreeError::InvalidPath(format!(
            "invalid path segment: {raw}"
        )));
    }
    Ok(cleaned)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::{MergeDryRun, StatusEntry};

    fn init_repo(dir: &Path) {
        git::run_git(dir, &["init", "-b", "main"]).unwrap();
        fs::write(dir.join("README.md"), "# demo\n").unwrap();
        fs::write(dir.join("app.txt"), "line1\nline2\n").unwrap();
        git::stage_individual_paths(dir, &["README.md".into(), "app.txt".into()]).unwrap();
        git::commit_staged(dir, "initial").unwrap();
    }

    #[test]
    fn happy_path_create_diff_accept_and_remove() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        assert_eq!(rec.branch, "cf4/T-1");
        assert!(Path::new(&rec.path).is_dir());

        fs::write(Path::new(&rec.path).join("app.txt"), "line1\nchanged\n").unwrap();
        fs::write(Path::new(&rec.path).join("new.txt"), "hello\n").unwrap();

        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert_eq!(diff.files.len(), 2);
        assert!(diff.patch.contains("+changed"));
        // A file the worker made new is shown too: whoever accepts sees all of the work.
        assert!(diff.patch.contains("new.txt"), "{}", diff.patch);
        assert!(diff.patch.contains("+hello"), "{}", diff.patch);

        let outcome = mgr.accept_copy(&repo, &rec, "update app").unwrap();
        assert!(matches!(
            outcome,
            AcceptOutcome::Merged {
                committed_leftovers: true,
                ..
            }
        ));
        assert_eq!(
            fs::read_to_string(repo.join("app.txt")).unwrap(),
            "line1\nchanged\n"
        );
        assert_eq!(fs::read_to_string(repo.join("new.txt")).unwrap(), "hello\n");

        let removed = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(matches!(&removed, RemoveOutcome::Removed { branch_left: Some(_) }), "{removed:?}");
        assert!(!Path::new(&rec.path).exists());
    }

    #[test]
    fn the_tree_a_look_gives_is_the_tree_accept_commits_and_looking_changes_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        let state = |copy: &Path| {
            (
                git::run_git_text(copy, &["status", "--porcelain=v1", "-z"]).unwrap(),
                git::rev_parse_head(copy).unwrap(),
                git::run_git_text(copy, &["ls-files", "--stage"]).unwrap(),
            )
        };

        // Untouched, the work is its last commit's tree, compared with the commit it began
        // from; and the look's name is none of the two.
        let first = mgr.look_name(&repo, &rec).unwrap();
        assert_eq!(first.tree, git::tree_of(copy, "HEAD").unwrap());
        assert_eq!(first.ours, git::rev_parse_head(&repo).unwrap());
        // Nothing to merge: the merge is the project as it is.
        assert_eq!(first.merged.as_deref(), Some(git::tree_of(&repo, "HEAD").unwrap().as_str()));
        assert!(first.name != first.tree && first.name != first.ours);
        let untouched = first.name;

        // A change, a new file, a file staged and then changed again, a file taken away:
        // each makes another tree, and the same folder gives the same tree again.
        fs::write(copy.join("app.txt"), "line1\nchanged\n").unwrap();
        let changed = mgr.look_name(&repo, &rec).unwrap().name;
        assert_ne!(changed, untouched);
        fs::write(copy.join("new.txt"), "hello\n").unwrap();
        let with_new = mgr.look_name(&repo, &rec).unwrap().name;
        assert_ne!(with_new, changed);
        fs::write(copy.join("staged.txt"), "one\n").unwrap();
        worker_git(copy, &["add", "staged.txt"]);
        fs::write(copy.join("staged.txt"), "two\n").unwrap();
        let before = state(copy);
        let shown = mgr.look_name(&repo, &rec).unwrap().name;
        assert_ne!(shown, with_new);
        assert_eq!(mgr.look_name(&repo, &rec).unwrap().name, shown, "the same folder, the same tree");
        // Looking changed nothing: what is staged, the files and the last commit are as
        // they were, and nothing of the look is left in git's own folder.
        assert_eq!(state(copy), before);
        let own = git::run_git_text(copy, &["rev-parse", "--absolute-git-dir"]).unwrap();
        let left: Vec<String> = fs::read_dir(&own)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains("cf4-shown-index"))
            .collect();
        assert!(left.is_empty(), "{left:?}");

        // Accepted as shown: the commit that is merged has that very tree.
        let shown_tree = mgr.look_name(&repo, &rec).unwrap().tree;
        let outcome = mgr.accept_copy_shown(&repo, &rec, "update app", &shown).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(git::tree_of(copy, "HEAD").unwrap(), shown_tree);
        assert_eq!(fs::read_to_string(repo.join("staged.txt")).unwrap(), "two\n");
        assert_eq!(fs::read_to_string(repo.join("new.txt")).unwrap(), "hello\n");
    }

    #[test]
    fn the_picture_is_of_what_the_merge_does_to_the_project() {
        // The project gained a file after the task began. The worker took the project's
        // newer history into its copy, and then removed that file. Compared with the commit
        // the task began from, nothing is seen of it: it was not there then, and is not
        // there now. The merge goes by the newer common history, and deletes it.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(repo.join("policy.txt"), "the policy\n").unwrap();
        worker_git(&repo, &["add", "policy.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "a policy"]);
        worker_git(copy, &["merge", "-q", "main"]);
        fs::remove_file(copy.join("policy.txt")).unwrap();
        fs::write(copy.join("note.txt"), "a note\n").unwrap();

        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        let named: Vec<(&str, FileChangeKind)> = diff.files.iter().map(|f| (f.path.as_str(), f.kind)).collect();
        assert!(named.contains(&("policy.txt", FileChangeKind::Deleted)), "{named:?}");
        assert!(diff.patch.contains("-the policy"), "{}", diff.patch);
        assert!(named.contains(&("note.txt", FileChangeKind::Added)) || named.contains(&("note.txt", FileChangeKind::Untracked)), "{named:?}");
        // What main itself did since the task began is not the task's work, and is not shown.
        assert!(!diff.patch.contains("+the policy"), "{}", diff.patch);
    }

    /// What an accept did to the project, as git says it: every path that differs between
    /// the project's commit before and after, with its letter.
    fn done_to_the_project(repo: &Path, before: &str) -> Vec<(char, String)> {
        let after = git::rev_parse_head(repo).unwrap();
        let mut done: Vec<(char, String)> = git::changes_between(repo, before, &after)
            .unwrap()
            .into_iter()
            .map(|change| (change.status, change.path))
            .collect();
        done.sort();
        done
    }

    /// What a look said the accept would do, in the same form.
    fn shown_to_be_done(mgr: &WorktreeManager, repo: &Path, rec: &WorktreeRecord) -> Vec<(char, String)> {
        let mut shown: Vec<(char, String)> = mgr
            .diff_worktree(repo, rec)
            .unwrap()
            .files
            .into_iter()
            .map(|file| {
                let letter = match file.kind {
                    FileChangeKind::Added | FileChangeKind::Untracked => 'A',
                    FileChangeKind::Deleted => 'D',
                    FileChangeKind::Renamed => 'R',
                    FileChangeKind::Modified => 'M',
                };
                // A rename is shown as "old → new"; git's own listing names the new.
                let path = file.path.rsplit(" → ").next().unwrap().to_owned();
                (letter, path)
            })
            .collect();
        shown.sort();
        shown
    }

    #[test]
    fn what_a_look_shows_is_what_the_accept_does_when_the_project_renamed_the_file_meanwhile() {
        // The project renamed README.md since the task began; the worker edited README.md.
        // A merge follows the rename: the accept edits the file under its new name. Shown
        // against the common history, the picture was of an edit to a file the project no
        // longer has (the second look, T-49).
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        worker_git(&repo, &["mv", "README.md", "release-notes.md"]);
        worker_git(&repo, &["commit", "-q", "-m", "renamed"]);
        fs::write(Path::new(&rec.path).join("README.md"), "# demo\nwith a line more\n").unwrap();

        let before = git::rev_parse_head(&repo).unwrap();
        let shown = shown_to_be_done(&mgr, &repo, &rec);
        assert_eq!(shown, [('M', "release-notes.md".to_owned())], "the picture");
        let look = mgr.look_name(&repo, &rec).unwrap();
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(done_to_the_project(&repo, &before), shown);
    }

    #[test]
    fn what_a_look_shows_is_what_the_accept_does_when_histories_cross() {
        // The project and the worker each merged the same two branches by themselves: the
        // two have more than one newest commit in common. The worker then deleted both
        // branches' files. Against one of those commits, one deletion was shown; the accept
        // made two (T-49).
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        for (branch, file) in [("l", "left"), ("r", "right")] {
            worker_git(&repo, &["checkout", "-q", "-b", branch, "main"]);
            fs::write(repo.join(file), format!("{file}\n")).unwrap();
            worker_git(&repo, &["add", file]);
            worker_git(&repo, &["commit", "-q", "-m", file]);
        }
        worker_git(&repo, &["checkout", "-q", "main"]);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        worker_git(&repo, &["merge", "-q", "--no-ff", "-m", "both, in the project", "l", "r"]);
        worker_git(copy, &["merge", "-q", "--no-ff", "-m", "both, in the copy", "l", "r"]);
        fs::remove_file(copy.join("left")).unwrap();
        fs::remove_file(copy.join("right")).unwrap();

        let before = git::rev_parse_head(&repo).unwrap();
        let shown = shown_to_be_done(&mgr, &repo, &rec);
        assert_eq!(shown, [('D', "left".to_owned()), ('D', "right".to_owned())], "the picture");
        let look = mgr.look_name(&repo, &rec).unwrap();
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(done_to_the_project(&repo, &before), shown);
    }

    // The third look (T-51): corners of git where the picture and the accept still parted.

    #[test]
    fn a_file_taken_away_with_git_is_looked_at_and_accepted_like_any_other() {
        // `git rm` stages the deletion and takes the file: there is nothing left to stage,
        // and staging it again failed, for the look and for the accept alike.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        worker_git(Path::new(&rec.path), &["rm", "-q", "README.md"]);
        let before = git::rev_parse_head(&repo).unwrap();
        assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('D', "README.md".to_owned())]);
        let look = mgr.look_name(&repo, &rec).unwrap();
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(done_to_the_project(&repo, &before), [('D', "README.md".to_owned())]);
    }

    #[test]
    fn a_tracked_file_under_a_name_that_was_lent_is_shown_and_not_taken_for_the_loan() {
        // `.env.local` was lent to the copy. The project then gave that name to a file it
        // tracks (it renamed README.md to it). The worker edited README.md, and the merge
        // carries the edit to the new name. Left out of the picture as "lent", the look
        // said nothing had changed, and the accept changed the file.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
        git::stage_individual_paths(&repo, &[".worktreeinclude".into()]).unwrap();
        git::commit_staged(&repo, "lend it").unwrap();
        fs::write(repo.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        assert!(rec.carried_paths.contains(&".env.local".to_owned()));
        fs::remove_file(repo.join(".env.local")).unwrap();
        worker_git(&repo, &["mv", "README.md", ".env.local"]);
        worker_git(&repo, &["commit", "-q", "-m", "renamed onto the name"]);
        fs::write(Path::new(&rec.path).join("README.md"), "# demo\nwith a line more\n").unwrap();

        let before = git::rev_parse_head(&repo).unwrap();
        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('M', ".env.local".to_owned())]);
        assert!(diff.patch.contains("+with a line more"), "{}", diff.patch);
        // What is said is that the project has a file of its own under that name, and
        // that what is shown there is that file; not that a lent file "is left out", in
        // the same breath as a change shown under its name (T-64).
        assert_eq!(diff.notes.len(), 1, "{:?}", diff.notes);
        assert!(
            diff.notes[0].contains("has a file of its own under a name that is lent to this copy: .env.local")
                && !diff.notes[0].contains("not as the project has them now"),
            "{:?}",
            diff.notes
        );
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(done_to_the_project(&repo, &before), [('M', ".env.local".to_owned())]);
    }

    #[test]
    fn the_persons_own_git_settings_do_not_let_an_accept_touch_what_they_staged() {
        // With `merge.autostash` the step that moves the project put the person's changes
        // away and back: what they had staged was staged no more, and with an edit of the
        // same file the checkout was left in conflict, with "merged" said.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        worker_git(&repo, &["config", "merge.autostash", "true"]);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));

        // Staged one way, edited again; the task adds another file.
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        fs::write(Path::new(&rec.path).join("feature.txt"), "code\n").unwrap();
        fs::write(repo.join("README.md"), "# demo\nstaged\n").unwrap();
        worker_git(&repo, &["add", "README.md"]);
        fs::write(repo.join("README.md"), "# demo\nstaged\nand edited again\n").unwrap();
        let staged_before = git::run_git_text(&repo, &["diff", "--cached"]).unwrap();
        let outcome = mgr.accept_copy(&repo, &rec, "t").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(git::run_git_text(&repo, &["diff", "--cached"]).unwrap(), staged_before, "what was staged");
        assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "# demo\nstaged\nand edited again\n");
        assert_eq!(git::run_git_text(&repo, &["stash", "list"]).unwrap(), "");
        worker_git(&repo, &["reset", "-q", "--hard"]);

        // The task and the person both changed README.md: refused, and the person's file
        // is as they left it, with nothing put away.
        let rec = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        fs::write(Path::new(&rec.path).join("README.md"), "# demo\nthe worker's line\n").unwrap();
        fs::write(repo.join("README.md"), "# demo\nthe person's line\n").unwrap();
        let before = git::rev_parse_head(&repo).unwrap();
        let outcome = mgr.accept_copy(&repo, &rec, "t").unwrap();
        assert!(matches!(outcome, AcceptOutcome::BlockedByMainFiles { .. }), "{outcome:?}");
        assert_eq!(git::rev_parse_head(&repo).unwrap(), before);
        assert_eq!(fs::read_to_string(repo.join("README.md")).unwrap(), "# demo\nthe person's line\n");
        assert_eq!(git::run_git_text(&repo, &["stash", "list"]).unwrap(), "");
    }

    #[test]
    fn what_a_merge_driver_prints_is_not_read_as_what_git_says() {
        // A merge driver of the project's that writes a line of its own as it works: the
        // line came before the merged tree's id, and was taken for it.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join("app.txt"), "one\ntwo\nthree\nfour\nfive\nsix\nseven\n").unwrap();
        fs::write(repo.join(".gitattributes"), "app.txt merge=noisy\n").unwrap();
        worker_git(&repo, &["add", "app.txt", ".gitattributes"]);
        worker_git(&repo, &["commit", "-q", "-m", "a driver"]);
        worker_git(&repo, &["config", "merge.noisy.driver", "echo merging %P; git merge-file -q --union %A %O %B"]);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        // Both change the file, in different places: the driver is run.
        fs::write(repo.join("app.txt"), "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\n").unwrap();
        worker_git(&repo, &["commit", "-q", "-am", "the project's line"]);
        fs::write(Path::new(&rec.path).join("app.txt"), "one\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n").unwrap();

        let before = git::rev_parse_head(&repo).unwrap();
        let look = mgr.look_name(&repo, &rec).unwrap();
        assert!(look.merged.is_some() && look.conflicts.is_empty(), "{look:?}");
        assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('M', "app.txt".to_owned())]);
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(done_to_the_project(&repo, &before), [('M', "app.txt".to_owned())]);
        assert_eq!(fs::read_to_string(repo.join("app.txt")).unwrap(), "ONE\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n");
    }

    #[test]
    fn the_patch_is_drawn_as_the_project_draws_it_and_shows_bytes_that_are_no_text() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        // The project told git not to show README.md's changes when the task began, and
        // has since taken that back. The copy still has the old word on it.
        fs::write(repo.join(".gitattributes"), "README.md -diff\n").unwrap();
        fs::write(repo.join("latin.txt"), b"Caf\xe9\n").unwrap();
        worker_git(&repo, &["add", ".gitattributes", "latin.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "not shown"]);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        worker_git(&repo, &["rm", "-q", ".gitattributes"]);
        worker_git(&repo, &["commit", "-q", "-m", "shown again"]);
        fs::write(Path::new(&rec.path).join("README.md"), "# demo\nwith a line more\n").unwrap();
        // A file that is not UTF-8: one accent for another.
        fs::write(Path::new(&rec.path).join("latin.txt"), b"Caf\xe8\n").unwrap();

        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.patch.contains("+with a line more"), "{}", diff.patch);
        assert!(!diff.patch.contains("Binary files"), "{}", diff.patch);
        // The two lines differ in what is shown, as they differ in the file.
        let (was, is) = (
            diff.patch.lines().find(|line| line.starts_with("-Caf")).unwrap(),
            diff.patch.lines().find(|line| line.starts_with("+Caf")).unwrap(),
        );
        assert_ne!(&was[1..], &is[1..], "{}", diff.patch);
        assert!(was.contains("\\xE9") && is.contains("\\xE8"), "{was} {is}");
    }

    #[test]
    fn a_loan_that_is_in_the_copys_commits_is_said_to_be_there_and_the_remedy_for_a_staged_one_works() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "!.env.local\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()]).unwrap();
        git::commit_staged(&repo, "lend it").unwrap();
        fs::write(repo.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));

        // Staged, and then edited again: the remedy that is named takes it out of what is
        // staged and leaves the file as it is.
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("feature.txt"), "code\n").unwrap();
        worker_git(copy, &["add", "-A"]);
        fs::write(copy.join(".env.local"), "SECRET_TOKEN=12345\nMORE=1\n").unwrap();
        let AcceptOutcome::CarriedPathsCommitted { message, .. } = mgr.accept_copy(&repo, &rec, "t").unwrap() else {
            panic!("not refused");
        };
        // No command that takes an entry out is printed: one that is only in the index
        // would go with it (T-71). The one that is printed only shows.
        assert!(message.contains("git show :0:<file>") && !message.contains("restore --staged"), "{message}");
        worker_git(copy, &["restore", "--staged", "--", ".env.local"]);
        assert_eq!(fs::read_to_string(copy.join(".env.local")).unwrap(), "SECRET_TOKEN=12345\nMORE=1\n");
        let outcome = mgr.accept_copy(&repo, &rec, "t").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");

        // Committed by the worker, and then changed and staged again: what is in the way
        // is the commit, and unstaging does not take it out of that. Said as that, with
        // nothing more committed. Taken out of the copy's commit, it is in the work no
        // more: an accepted task lands as one commit, so what the copy's own commits held
        // on the way does not reach the project.
        let rec = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        let copy = Path::new(&rec.path);
        worker_git(copy, &["add", "-A"]);
        worker_git(copy, &["commit", "-q", "-m", "everything"]);
        fs::write(copy.join(".env.local"), "SECRET_TOKEN=12345\nMORE=1\n").unwrap();
        worker_git(copy, &["add", "-A"]);
        let head = git::rev_parse_head(copy).unwrap();
        let AcceptOutcome::CarriedPathsCommitted { message, paths } = mgr.accept_copy(&repo, &rec, "t").unwrap() else {
            panic!("not refused");
        };
        assert_eq!(paths, [".env.local"]);
        assert!(message.contains("the copy's last commit has"), "{message}");
        assert!(!message.contains("git restore --staged"), "{message}");
        assert!(message.contains("git --literal-pathspecs rm --cached -- <file>"), "{message}");
        assert_eq!(git::rev_parse_head(copy).unwrap(), head, "nothing more was committed");
        // Unstaging alone leaves it in the commit: refused the same.
        worker_git(copy, &["restore", "--staged", "--", ".env.local"]);
        assert!(matches!(mgr.accept_copy(&repo, &rec, "t").unwrap(), AcceptOutcome::CarriedPathsCommitted { .. }));
        // The remedy that is named: out of the copy's commit, left as it is in the folder.
        worker_git(copy, &["rm", "-q", "--cached", "-f", "--", ".env.local"]);
        assert!(matches!(mgr.accept_copy(&repo, &rec, "t").unwrap(), AcceptOutcome::Merged { .. }));
        assert!(copy.join(".env.local").is_file());
        let ever = git::run_git_text(&repo, &["log", "--format=%H", "main", "--", ".env.local"]).unwrap();
        assert_eq!(ever, "", "the project's history has had the lent file");
    }

    // The fourth look (T-53).

    #[test]
    fn a_merge_driver_that_prints_an_objects_id_does_not_change_what_is_merged() {
        // The driver writes the tree it began from before it merges: an object's id, on a
        // line of its own, ahead of git's answer. Taken for the answer, the project's own
        // tree was "the merge": the look said nothing had changed, the accept said merged,
        // and the worker's paragraph was not there.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join("app.txt"), "one\ntwo\nthree\nfour\nfive\nsix\nseven\n").unwrap();
        fs::write(repo.join(".gitattributes"), "app.txt merge=noisy\n").unwrap();
        worker_git(&repo, &["add", "app.txt", ".gitattributes"]);
        worker_git(&repo, &["commit", "-q", "-m", "a driver"]);
        worker_git(
            &repo,
            &["config", "merge.noisy.driver", "git rev-parse 'HEAD^{tree}'; git merge-file -q --union %A %O %B"],
        );
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        fs::write(repo.join("app.txt"), "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\n").unwrap();
        worker_git(&repo, &["commit", "-q", "-am", "the project's line"]);
        fs::write(Path::new(&rec.path).join("app.txt"), "one\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n").unwrap();

        let before = git::rev_parse_head(&repo).unwrap();
        assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('M', "app.txt".to_owned())]);
        let look = mgr.look_name(&repo, &rec).unwrap();
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(done_to_the_project(&repo, &before), [('M', "app.txt".to_owned())]);
        assert_eq!(fs::read_to_string(repo.join("app.txt")).unwrap(), "ONE\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n");
    }

    #[test]
    fn a_folder_below_the_top_of_its_repository_is_no_project() {
        // A copy is all of the repository, made by git: what is lent, what is shown and
        // what is merged are all named from its top. A project that was a folder inside
        // one was shown a file of the same name from the wrong folder (its size, and so
        // "too large to show", while 17 other bytes were merged), and a lent file's text.
        // It is refused, with where the top is, before anything is made.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("docs")).unwrap();
        init_repo(&repo);
        fs::write(repo.join("docs/catalog.txt"), "x".repeat(270_000)).unwrap();
        worker_git(&repo, &["add", "docs/catalog.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "docs"]);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let below = repo.join("docs");

        let refused = mgr.create_copy(&below, "demo", "T-1", None);
        assert!(matches!(&refused, Err(WorktreeError::NotTheTop(top)) if top.ends_with("repo")), "{refused:?}");
        assert!(refused.unwrap_err().to_string().contains("top folder of its git repository"));
        assert!(!tmp.path().join("copies").join("demo").join("T-1").exists(), "something was made");

        // A copy made at the top, and then asked about from below: refused the same way.
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        fs::write(Path::new(&rec.path).join("catalog.txt"), "seventeen bytes.\n").unwrap();
        assert!(matches!(mgr.look(&below, &rec), Err(WorktreeError::NotTheTop(_))));
        assert!(matches!(mgr.accept_copy(&below, &rec, "t"), Err(WorktreeError::NotTheTop(_))));
        // From the top, the new file is shown with its own size and text.
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.patch.contains("+seventeen bytes."), "{}", diff.patch);
    }

    #[test]
    fn a_loan_is_what_the_worker_staged_under_a_lent_name_wherever_git_shows_it() {
        // Whether something is the loan is not read off the merged picture's letters and
        // names: a file the merge puts under a formerly lent name is work (hidden, it was
        // merged unseen); and a loan git pairs with a file that was taken away, as a rename,
        // is still the loan (its text was shown).
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("old")).unwrap();
        init_repo(&repo);
        fs::write(repo.join("old/keep.txt"), "kept\n").unwrap();
        fs::write(repo.join("template.local.txt"), "NAME=\nTOKEN=\nREGION=\nMODE=\nLEVEL=\n").unwrap();
        fs::write(repo.join(".gitignore"), "!.env.local\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), ".env.local\nnew/notes.txt\n").unwrap();
        worker_git(&repo, &["add", "old/keep.txt", "template.local.txt", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend them"]);
        worker_git(&repo, &["config", "merge.directoryRenames", "true"]);
        // Two loans: a secret much like the tracked template, and a note in a folder.
        fs::write(repo.join(".env.local"), "NAME=\nTOKEN=unpublished\nREGION=\nMODE=\nLEVEL=\n").unwrap();
        fs::create_dir_all(repo.join("new")).unwrap();
        fs::write(repo.join("new/notes.txt"), "the person's own notes\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));

        // A file the merge puts under a lent name: the project renamed `old` to `new`, and
        // the worker added a file to `old`. It is work, and is shown.
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        assert!(rec.carried_paths.contains(&"new/notes.txt".to_owned()), "{:?}", rec.carried_paths);
        fs::remove_dir_all(repo.join("new")).unwrap();
        worker_git(&repo, &["mv", "old", "new"]);
        worker_git(&repo, &["commit", "-q", "-m", "renamed the folder"]);
        fs::write(Path::new(&rec.path).join("old/notes.txt"), "the worker's notes\n").unwrap();
        let before = git::rev_parse_head(&repo).unwrap();
        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('A', "new/notes.txt".to_owned())]);
        assert!(diff.patch.contains("+the worker's notes"), "{}", diff.patch);
        // (The project took its own lent folder away: said, as what it is.)
        assert!(diff.notes.iter().all(|note| note.contains("not as the project has them now")), "{:?}", diff.notes);
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(done_to_the_project(&repo, &before), [('A', "new/notes.txt".to_owned())]);

        // A loan staged by `git add -A` beside a tracked file much like it that was taken
        // away: git calls that a rename. Its text is not shown, and it is named.
        let rec = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::remove_file(copy.join("template.local.txt")).unwrap();
        worker_git(copy, &["add", "-A"]);
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(!diff.patch.contains("unpublished"), "{}", diff.patch);
        assert!(diff.notes.iter().any(|note| note.contains(".env.local")), "{:?}", diff.notes);
        // Nothing of work that holds a loan is drawn, and it is said to be so: the look
        // does not say "has changed nothing yet" of work it will not show (T-54), and a
        // file's text cannot come out under another name (T-55).
        assert!(diff.withheld && diff.files.is_empty() && diff.patch.is_empty(), "{diff:?}");
        // And no accept is offered for work that an accept refuses.
        assert!(!diff.conflicts.is_empty(), "an accept is offered");
        assert!(matches!(mgr.accept_copy(&repo, &rec, "t").unwrap(), AcceptOutcome::CarriedPathsCommitted { .. }));
    }

    // The fifth look (T-54).

    #[test]
    fn what_a_merge_driver_writes_before_gits_answer_is_never_taken_for_it() {
        // A driver that writes a tree's id and a NUL (its own log, with `-z`), one that
        // writes a NUL-ended line of progress, and ones that leave a helper writing after
        // git has given its answer (T-55): none of it is where git's answer is read, because
        // a driver is run with what it writes sent to the error stream.
        for (noise, what) in [
            ("git log -1 -z --format=%T;", "a tree's id and a NUL"),
            ("printf 'merging\\0';", "a NUL-ended line"),
            ("git rev-parse 'HEAD^{tree}';", "a tree's id on a line"),
            ("( sleep 0.3; git log -1 -z --format=%T ) &", "a tree's id and a NUL, after git's answer"),
            ("( sleep 0.3; echo logged ) &", "a line, after git's answer"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let repo = tmp.path().join("repo");
            fs::create_dir_all(&repo).unwrap();
            init_repo(&repo);
            fs::write(repo.join("app.txt"), "one\ntwo\nthree\nfour\nfive\nsix\nseven\n").unwrap();
            fs::write(repo.join(".gitattributes"), "app.txt merge=noisy\n").unwrap();
            worker_git(&repo, &["add", "app.txt", ".gitattributes"]);
            worker_git(&repo, &["commit", "-q", "-m", "a driver"]);
            let driver = format!("{noise} git merge-file -q --union %A %O %B");
            worker_git(&repo, &["config", "merge.noisy.driver", &driver]);
            let mgr = WorktreeManager::new(tmp.path().join("copies"));
            let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
            fs::write(repo.join("app.txt"), "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\n").unwrap();
            worker_git(&repo, &["commit", "-q", "-am", "the project's line"]);
            fs::write(Path::new(&rec.path).join("app.txt"), "one\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n").unwrap();

            let before = git::rev_parse_head(&repo).unwrap();
            assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('M', "app.txt".to_owned())], "{what}");
            let look = mgr.look_name(&repo, &rec).unwrap();
            let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
            assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{what}: {outcome:?}");
            assert_eq!(done_to_the_project(&repo, &before), [('M', "app.txt".to_owned())], "{what}");
            assert_eq!(
                fs::read_to_string(repo.join("app.txt")).unwrap(),
                "ONE\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n",
                "{what}"
            );
        }
    }

    #[test]
    fn a_staged_loan_is_not_shown_when_the_project_comes_to_track_a_file_of_that_name() {
        // The worker staged a lent file (`git add -A`). Meanwhile the person began to
        // track another, public version under that name. The look showed the lent one's
        // text as the work's side of a conflict; the accept refused it as a loan after.
        // What an accept calls a loan is what a look leaves out: one rule for both.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "!editorial.txt\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "editorial.txt\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
        fs::write(repo.join("editorial.txt"), "unpublished paragraph\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("app.txt"), "line1\nthe work\n").unwrap();
        worker_git(copy, &["add", "-A"]);
        // The project comes to track a public version under the name.
        fs::write(repo.join("editorial.txt"), "the public version\n").unwrap();
        worker_git(&repo, &["add", "editorial.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "publish it"]);

        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(!diff.patch.contains("unpublished"), "{}", diff.patch);
        assert!(diff.notes.iter().any(|note| note.contains("editorial.txt")), "{:?}", diff.notes);
        // Nothing of it is drawn, the work beside the loan included, until the loan is
        // taken out of it.
        assert!(diff.withheld && diff.files.is_empty() && diff.patch.is_empty(), "{diff:?}");
        assert!(!diff.conflicts.is_empty(), "an accept is offered");
        let refused = mgr.accept_copy(&repo, &rec, "t").unwrap();
        assert!(
            matches!(&refused, AcceptOutcome::CarriedPathsCommitted { paths, .. } if paths == &["editorial.txt".to_owned()]),
            "{refused:?}"
        );
    }

    #[test]
    fn a_copy_in_the_middle_of_a_series_of_picks_or_reverts_is_not_accepted() {
        // Several commits picked or reverted at once; the first stopped at a conflict and
        // was settled with `git commit`. Git still says to run `--continue`: the rest is
        // outstanding. The look offered an accept and the accept finished the task.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));

        for (task, way) in [("T-1", "cherry-pick"), ("T-2", "revert")] {
            let rec = mgr.create_copy(&repo, "demo", task, None).unwrap();
            let copy = Path::new(&rec.path);
            let series: Vec<String> = if way == "cherry-pick" {
                // Two commits on a branch beside it; the first changes the line the copy changed.
                worker_git(copy, &["checkout", "-q", "-b", &format!("side-{task}")]);
                fs::write(copy.join("app.txt"), "line1\ntheirs\n").unwrap();
                worker_git(copy, &["commit", "-q", "-am", "theirs"]);
                fs::write(copy.join("more.txt"), "more\n").unwrap();
                worker_git(copy, &["add", "more.txt"]);
                // Its subject is in another encoding than UTF-8 (T-55): the list of what is
                // still to do could not be read as text, and the series looked finished.
                let subject = tmp.path().join("subject.txt");
                fs::write(&subject, b"caf\xe9 more\n").unwrap();
                worker_git(
                    copy,
                    &["-c", "i18n.commitEncoding=ISO-8859-1", "commit", "-q", "-F", &subject.to_string_lossy()],
                );
                let second = git::rev_parse_head(copy).unwrap();
                let first = git::run_git_text(copy, &["rev-parse", "HEAD^"]).unwrap();
                worker_git(copy, &["checkout", "-q", &rec.branch]);
                fs::write(copy.join("app.txt"), "line1\nours\n").unwrap();
                worker_git(copy, &["commit", "-q", "-am", "ours"]);
                vec![first, second]
            } else {
                // Two commits of its own on the same line; reverting the older one first
                // conflicts with the newer.
                fs::write(copy.join("app.txt"), "line1\nfirst\n").unwrap();
                worker_git(copy, &["commit", "-q", "-am", "first"]);
                let first = git::rev_parse_head(copy).unwrap();
                fs::write(copy.join("app.txt"), "line1\nsecond\n").unwrap();
                worker_git(copy, &["commit", "-q", "-am", "second"]);
                let second = git::rev_parse_head(copy).unwrap();
                vec![first, second]
            };
            let mut args = vec!["-c", "user.name=W", "-c", "user.email=w@example.com", way, "--no-edit"];
            args.extend(series.iter().map(String::as_str));
            let _ = git::run_git(copy, &args);
            // Settled by hand, and committed: the first is done, the second is still to do.
            fs::write(copy.join("app.txt"), "line1\nsettled\n").unwrap();
            worker_git(copy, &["add", "app.txt"]);
            worker_git(copy, &["commit", "-q", "--no-edit", "-m", "settled"]);
            let head = git::rev_parse_head(copy).unwrap();
            let says = String::from_utf8_lossy(&git::run_git(copy, &["status"]).unwrap()).into_owned();
            assert!(says.contains("--continue"), "{way}: git is not in the middle of it: {says}");

            let (look, diff) = mgr.look(&repo, &rec).unwrap();
            assert!(diff.notes.iter().any(|note| note.contains(way)), "{way}: {:?}", diff.notes);
            assert!(!diff.conflicts.is_empty(), "{way}: an accept is offered");
            let refused = mgr.accept_copy_shown(&repo, &rec, "t", &look.name);
            assert!(
                matches!(&refused, Err(WorktreeError::NotMerged(why)) if why.contains(way)),
                "{way}: {refused:?}"
            );
            assert_eq!(git::rev_parse_head(copy).unwrap(), head, "{way}");
        }
    }

    // The sixth look (T-55).

    #[test]
    fn what_git_keeps_for_a_copy_that_is_no_unfinished_operation_does_not_stop_an_accept() {
        // An accept refuses while git has an operation under way in the copy that the
        // worker can finish or give up. What git keeps for the copy otherwise is not that:
        // the folder of a submodule the worker set up, a tool's own folder, a message that
        // a pick with `--no-commit` left for the next commit, an editor's leftover. A task
        // refused for those could never be accepted, for a reason nobody can act on.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        // A repository to be a submodule of the project's.
        let lib = tmp.path().join("lib");
        fs::create_dir_all(&lib).unwrap();
        init_repo(&lib);
        worker_git(
            &repo,
            &["-c", "protocol.file.allow=always", "submodule", "add", "-q", &lib.to_string_lossy(), "vendor/lib"],
        );
        worker_git(&repo, &["commit", "-q", "-m", "a submodule"]);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        // The worker sets the submodule up in its copy, as a build needs it.
        worker_git(copy, &["-c", "protocol.file.allow=always", "submodule", "update", "-q", "--init"]);
        let own = git::run_git_text(copy, &["rev-parse", "--absolute-git-dir"]).unwrap();
        let own = Path::new(own.trim());
        assert!(own.join("modules").is_dir(), "git keeps the submodule's own folder with the copy's");
        // And other things that are no operation under way.
        fs::create_dir_all(own.join("lfs").join("tmp")).unwrap();
        fs::write(own.join(".COMMIT_EDITMSG.swp"), "an editor's").unwrap();
        fs::create_dir_all(own.join("sequencer")).unwrap();
        fs::write(copy.join("app.txt"), "line1\nthe work\n").unwrap();

        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.conflicts.is_empty() && diff.notes.is_empty(), "{diff:?}");
        let look = mgr.look_name(&repo, &rec).unwrap();
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(fs::read_to_string(repo.join("app.txt")).unwrap(), "line1\nthe work\n");
    }

    /// A project whose `app.txt` is merged by a driver of its own, set down in git's config
    /// as these bytes; a copy; a line changed on each side, so that the driver runs.
    fn with_a_driver(tmp: &Path, name: &str, command: &[u8]) -> (PathBuf, WorktreeManager, WorktreeRecord) {
        use std::io::Write as _;
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join("app.txt"), "one\ntwo\nthree\nfour\nfive\nsix\nseven\n").unwrap();
        fs::write(repo.join(".gitattributes"), format!("app.txt merge={name}\n")).unwrap();
        worker_git(&repo, &["add", "app.txt", ".gitattributes"]);
        worker_git(&repo, &["commit", "-q", "-m", "a driver"]);
        let mut config = fs::OpenOptions::new().append(true).open(repo.join(".git/config")).unwrap();
        config.write_all(format!("[merge \"{name}\"]\n\tdriver = ").as_bytes()).unwrap();
        config.write_all(command).unwrap();
        config.write_all(b"\n").unwrap();
        drop(config);
        let mgr = WorktreeManager::new(tmp.join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        fs::write(repo.join("app.txt"), "ONE\ntwo\nthree\nfour\nfive\nsix\nseven\n").unwrap();
        worker_git(&repo, &["commit", "-q", "-am", "the project's line"]);
        fs::write(Path::new(&rec.path).join("app.txt"), "one\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n").unwrap();
        (repo, mgr, rec)
    }

    #[test]
    fn a_merge_drivers_result_is_what_gits_own_merge_makes_whatever_its_command_is() {
        // Keeping a driver's output out of git's answer must not change what the driver
        // does (T-56): nothing is put after its command, nothing of it is read as text and
        // written again, and no driver is left out for its name.
        let cases: [(&str, &[u8], &[u8], &str); 3] = [
            // A byte that is no UTF-8 in the command itself. (In git's config a backslash
            // is doubled.)
            ("latin", b"printf 'Caf\xe9\\\\n' > %A", b"Caf\xe9\n", "a byte that is no UTF-8"),
            // A here-document ended by the end of the command, with no closing word.
            ("heredoc", b"\"cat > %A <<EOF\\nmerged\"", b"merged\n", "a here-document ended by the end"),
            // A name with `=` in it, and a tree's id with a NUL written before git's answer.
            (
                "xml=merge",
                // (In git's config a `;` begins a comment unless the value is quoted.)
                b"\"git log -1 -z --format=%T; git merge-file -q --union %A %O %B\"",
                b"ONE\ntwo\nthree\nfour\nfive\nsix\nSEVEN\n",
                "a name with = in it",
            ),
        ];
        for (name, command, merged, what) in cases {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = with_a_driver(tmp.path(), name, command);
            // What git's own merge makes of it, in a clone that has the driver too.
            let native = tmp.path().join("native");
            worker_git(tmp.path(), &["clone", "-q", &repo.to_string_lossy(), "native"]);
            fs::copy(repo.join(".git/config"), native.join(".git/config.driver")).unwrap();
            worker_git(&native, &["config", "include.path", "config.driver"]);
            let copy = Path::new(&rec.path);
            fs::copy(copy.join("app.txt"), native.join("app.txt.theirs")).unwrap();
            worker_git(&native, &["checkout", "-q", "-b", "work", "HEAD^"]);
            fs::rename(native.join("app.txt.theirs"), native.join("app.txt")).unwrap();
            worker_git(&native, &["commit", "-q", "-am", "the work"]);
            worker_git(&native, &["checkout", "-q", "main"]);
            worker_git(&native, &["merge", "-q", "--no-edit", "work"]);
            let natively = fs::read(native.join("app.txt")).unwrap();
            assert_eq!(natively, merged, "{what}: git's own merge");

            assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('M', "app.txt".to_owned())], "{what}");
            let look = mgr.look_name(&repo, &rec).unwrap();
            let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
            assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{what}: {outcome:?}");
            assert_eq!(fs::read(repo.join("app.txt")).unwrap(), natively, "{what}");
        }
    }

    #[test]
    fn a_conflict_is_in_the_files_git_names_and_in_nothing_a_driver_wrote() {
        // A driver with `=` in its name that writes a tree's id and a NUL, and then cannot
        // merge: the id was listed as a second file that conflicts (T-56).
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = with_a_driver(tmp.path(), "xml=merge", b"\"git log -1 -z --format=%T; exit 1\"");
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert_eq!(diff.conflicts, ["app.txt"], "{:?}", diff.notes);
    }

    #[test]
    fn what_is_left_in_gits_folder_is_said_as_what_it_is_and_only_an_operation_under_way_is_called_one() {
        // What git leaves behind after it has finished is not said to be unfinished (T-56):
        // `EDIT_DESCRIPTION` after a branch's description was saved, an empty `sequencer`,
        // the empty folder a merge of notes leaves when it is committed or given up.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        let own = git::run_git_text(copy, &["rev-parse", "--absolute-git-dir"]).unwrap();
        let own = Path::new(own.trim());
        fs::write(own.join("EDIT_DESCRIPTION"), "what the branch is for\n").unwrap();
        fs::create_dir_all(own.join("sequencer")).unwrap();
        fs::create_dir_all(own.join("NOTES_MERGE_WORKTREE")).unwrap();
        assert_eq!(git::unfinished_work(copy).unwrap(), Vec::<String>::new());
        assert_eq!(git::half_done(copy).unwrap(), None);

        // A leftover of an editor's is said as what was found, and stops no accept.
        fs::write(own.join("COMMIT_EDITMSG~"), "a backup").unwrap();
        let found = git::unfinished_work(copy).unwrap().join("; ");
        assert!(found.contains("`COMMIT_EDITMSG~`") && !found.contains("git keeps"), "{found}");
        assert_eq!(git::half_done(copy).unwrap(), None);
        // A message kept for the next commit (a pick with `--no-commit` leaves one) is that,
        // and no merge.
        fs::write(own.join("MERGE_MSG"), "picked\n").unwrap();
        let found = git::unfinished_work(copy).unwrap().join("; ");
        assert!(found.contains("a message kept for the next commit") && !found.contains("a merge"), "{found}");
        assert_eq!(git::half_done(copy).unwrap(), None);
        fs::remove_file(own.join("MERGE_MSG")).unwrap();
        fs::remove_file(own.join("COMMIT_EDITMSG~")).unwrap();

        // A merge of notes that stopped at a conflict is an operation under way; once it
        // is given up, it is none, though git leaves its empty folder.
        worker_git(copy, &["notes", "add", "-m", "one"]);
        worker_git(copy, &["notes", "--ref", "other", "add", "-m", "two"]);
        let _ = git::run_git(copy, &["-c", "user.name=W", "-c", "user.email=w@example.com", "notes", "merge", "other"]);
        let pending = git::half_done(copy).unwrap().unwrap_or_default();
        assert!(pending.contains("a merge of notes"), "{pending}");
        fs::write(copy.join("app.txt"), "line1\nthe work\n").unwrap();
        assert!(matches!(mgr.accept_copy(&repo, &rec, "t"), Err(WorktreeError::NotMerged(why)) if why.contains("notes")));
        worker_git(copy, &["notes", "merge", "--abort"]);
        assert!(own.join("NOTES_MERGE_WORKTREE").is_dir(), "git left its folder");
        assert_eq!(git::half_done(copy).unwrap(), None);
        assert!(matches!(mgr.accept_copy(&repo, &rec, "t").unwrap(), AcceptOutcome::Merged { .. }));
    }

    // The seventh look's lent files (T-56 1, 2, 3), and the cases of T-58 that are in the
    // work's own tree. What is promised: the board never stages a lent name; the exact
    // bytes of a lent file anywhere in the work are refused and named; a path the copy got
    // through the project's own commits is the project's file.

    /// A project that lends `old/editorial.local` (ignored by its own name) beside a
    /// tracked `old/guide.md`, and a copy of it.
    fn lends_a_file_in_a_folder(tmp: &Path) -> (PathBuf, WorktreeManager, WorktreeRecord) {
        let repo = tmp.join("repo");
        fs::create_dir_all(repo.join("old")).unwrap();
        init_repo(&repo);
        fs::write(repo.join("old/guide.md"), "# the guide\n").unwrap();
        fs::write(repo.join(".gitignore"), "old/editorial.local\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "old/editorial.local\n").unwrap();
        worker_git(&repo, &["add", "old/guide.md", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
        fs::write(repo.join("old/editorial.local"), "an unpublished paragraph\nand another\n").unwrap();
        let mgr = WorktreeManager::new(tmp.join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        assert!(rec.carried_paths.contains(&"old/editorial.local".to_owned()), "{:?}", rec.carried_paths);
        (repo, mgr, rec)
    }

    #[test]
    fn a_lent_files_bytes_under_another_name_are_said_at_the_look_and_shown() {
        // `git mv old new` takes the folder, and the lent file in it, to a name that is not
        // lent (T-56). Moved over a tracked file, its bytes are that file's new content
        // (T-58). The board cannot tell such a file from one that was made apart. It is
        // shown, with a note that names it and the lent file whose bytes it has, and
        // nothing is refused: it was refused, until six looks had each found another way
        // past the refusal or a file it refused wrongly (T-56 to T-64).
        for onto_a_tracked_file in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends_a_file_in_a_folder(tmp.path());
            let copy = Path::new(&rec.path);
            let held_at = if onto_a_tracked_file {
                fs::rename(copy.join("old/editorial.local"), copy.join("old/guide.md")).unwrap();
                "old/guide.md"
            } else {
                worker_git(copy, &["mv", "old", "new"]);
                "new/editorial.local"
            };
            let (look, diff) = mgr.look(&repo, &rec).unwrap();
            assert!(!diff.withheld && diff.conflicts.is_empty(), "{held_at}: {diff:?}");
            assert!(
                diff.notes.iter().any(|note| note.starts_with("Look before you accept")
                    && note.contains(&format!("{held_at} (the same bytes as the lent old/editorial.local)"))),
                "{held_at}: {:?}",
                diff.notes
            );
            assert!(diff.patch.contains("unpublished"), "{held_at}: {}", diff.patch);
            let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
            assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{held_at}: {outcome:?}");
        }
    }

    // The ninth look (T-62).

    #[test]
    fn work_the_person_picked_themselves_is_not_said_to_have_landed() {
        // The person picked the worker's two commits onto the project themselves. The
        // accept, rightly, had nothing to land, and says so. What was said of the branch
        // told a history that never was ("its work is in the project, as one commit").
        // The branch is left with its commits, and what is said of it is only that.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("one.txt"), "one\n").unwrap();
        worker_git(copy, &["add", "one.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "one"]);
        let first = git::rev_parse_head(copy).unwrap();
        fs::write(copy.join("two.txt"), "two\n").unwrap();
        worker_git(copy, &["add", "two.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "two"]);
        let second = git::rev_parse_head(copy).unwrap();
        // (The project has moved on first: picked onto the very commit they were made on,
        // within the same second, the picks would be the worker's own commits again.)
        fs::write(repo.join("other.txt"), "other\n").unwrap();
        worker_git(&repo, &["add", "other.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "other"]);
        worker_git(&repo, &["cherry-pick", &first]);
        worker_git(&repo, &["cherry-pick", &second]);
        assert!(!git::is_ancestor(&repo, &second, "HEAD"));
        let before = git::rev_parse_head(&repo).unwrap();
        assert!(shown_to_be_done(&mgr, &repo, &rec).is_empty());
        let outcome = mgr.accept_copy(&repo, &rec, "t").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { nothing_landed: true, .. }), "{outcome:?}");
        assert_eq!(git::rev_parse_head(&repo).unwrap(), before);
        let gone = mgr.remove_copy(&repo, &rec).unwrap();
        let RemoveOutcome::Removed { branch_left: Some(said) } = &gone else { panic!("{gone:?}") };
        assert!(said.contains("git branch -D ") && !said.contains("as one commit") && !said.contains("landed"), "{said}");
        still_held_by_a_branch(&repo, &second);
    }

    #[test]
    fn an_accept_with_nothing_to_land_is_no_proof_and_the_branch_stays() {
        // T-62's case with no other checkout at all. The copy's own commit takes a line
        // out of the changelog; the project respelled that line, and merges its changelog
        // with `union`. The merge keeps the project's line: the look shows nothing, and
        // the accept has nothing to land, and says so. The branch stays, with the commit
        // the merge did not take: nothing is deleted on the word of a merge.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join("CHANGELOG"), "first entry\nan obsolete entry\nlast entry\n").unwrap();
        fs::write(repo.join(".gitattributes"), "CHANGELOG merge=union\n").unwrap();
        worker_git(&repo, &["add", "CHANGELOG", ".gitattributes"]);
        worker_git(&repo, &["commit", "-q", "-m", "a changelog"]);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("CHANGELOG"), "first entry\nlast entry\n").unwrap();
        worker_git(copy, &["commit", "-q", "-am", "the obsolete entry goes"]);
        let work = git::rev_parse_head(copy).unwrap();
        fs::write(repo.join("CHANGELOG"), "first entry\nan obsolete entry with new spelling\nlast entry\n").unwrap();
        worker_git(&repo, &["commit", "-q", "-am", "respelled"]);
        let before = git::rev_parse_head(&repo).unwrap();
        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        assert!(diff.files.is_empty() && !diff.withheld, "{diff:?}");
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { nothing_landed: true, .. }), "{outcome:?}");
        assert_eq!(git::rev_parse_head(&repo).unwrap(), before);
        let removed = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(matches!(&removed, RemoveOutcome::Removed { branch_left: Some(_) }), "{removed:?}");
        still_held_by_a_branch(&repo, &work);
    }

    #[test]
    fn a_lent_file_that_changed_is_said_whatever_changed_and_what_was_not_read_is_said_too() {
        // Only the bit that makes a lent script runnable was changed: the look said
        // nothing, and "has changed nothing yet". So too for 260 lent files changed at
        // once (256 were named), and for a large one changed to the same length.
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("kit")).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "kit/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "kit/\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
        fs::write(repo.join("kit/run.sh"), "#!/bin/sh\n").unwrap();
        for at in 0..300 {
            fs::write(repo.join(format!("kit/f{at}")), format!("value {at:04}\n")).unwrap();
        }
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        assert!(mgr.diff_worktree(&repo, &rec).unwrap().notes.is_empty());

        fs::set_permissions(copy.join("kit/run.sh"), fs::Permissions::from_mode(0o755)).unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.notes.iter().any(|note| note.contains("kit/run.sh") && note.contains("left out of the work")), "{:?}", diff.notes);

        fs::set_permissions(copy.join("kit/run.sh"), fs::Permissions::from_mode(0o644)).unwrap();

        // Three hundred of them, each to the same length as before: as many as a look
        // reads are named, and how many it did not read is said, in so many words.
        for at in 0..300 {
            fs::write(copy.join(format!("kit/f{at}")), format!("VALUE {at:04}\n")).unwrap();
        }
        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        let said = diff.notes.join(" ");
        let not_read = 300 - LENT_FILES_COMPARED_AT_A_LOOK;
        assert_eq!(look.lent_changed.len(), LENT_FILES_COMPARED_AT_A_LOOK);
        assert!(said.contains(&format!("{not_read} more lent file(s)")) && said.contains("were not read"), "{said}");
        // The note names the first of them, and says how many more there are.
        let named = (0..300).filter(|at| said.contains(&format!("kit/f{at},"))).count();
        assert_eq!(named, LENT_NAMED_IN_A_NOTE, "{said}");
        assert!(said.contains(&format!(", and {} more.", LENT_FILES_COMPARED_AT_A_LOOK - LENT_NAMED_IN_A_NOTE)), "{said}");
        assert!(!diff.withheld);

        // The same by the bytes read: with room for two files of ten bytes, the third is
        // counted as not read; with room for all, none is.
        let lent = Lent::read(&repo, copy, &rec);
        let (files, _) = lent.files(&repo, copy);
        let (_, left_out, _) = lent_not_as_the_project_has_them(&files, &[], 25, usize::MAX);
        assert_eq!(left_out, 300 - 2);
        let (all, left_out, unread) = lent_not_as_the_project_has_them(&files, &[], u64::MAX, usize::MAX);
        assert_eq!((all.len(), left_out, unread.len()), (300, 0, 0));
    }

    #[test]
    fn a_lent_folder_that_cannot_be_listed_is_said() {
        // What is in it cannot be looked at: that is said, and the work is shown.
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("kit")).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "kit/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "kit/\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
        fs::write(repo.join("kit/secret"), "a line nobody published\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("app.txt"), "line1\nthe work\n").unwrap();
        fs::set_permissions(copy.join("kit"), fs::Permissions::from_mode(0o000)).unwrap();
        let unlistable = fs::read_dir(copy.join("kit")).is_err();
        let diff = mgr.diff_worktree(&repo, &rec);
        fs::set_permissions(copy.join("kit"), fs::Permissions::from_mode(0o755)).unwrap();
        // (Who runs these tests as the system's own account lists anything.)
        if unlistable {
            let diff = diff.unwrap();
            assert!(!diff.withheld && diff.files.len() == 1, "{diff:?}");
            assert!(diff.notes.iter().any(|note| note.contains("could not be looked at, or read to be compared: kit.")), "{:?}", diff.notes);
            // And the file in it is not said to be gone from the copy: it could not be seen.
            assert_eq!(diff.notes.len(), 1, "{:?}", diff.notes);
        }
    }

    /// Nothing was lost: the commit is one of the project's own, or a branch holds it.
    fn still_held_by_a_branch(repo: &Path, commit: &str) {
        let holders = git::run_git_text(repo, &["for-each-ref", "--format=%(refname)", "--contains", commit, "refs/heads"]).unwrap();
        assert!(!holders.is_empty(), "no branch holds {commit} any more");
    }

    // The replay of the fourteenth look (T-71).

    #[test]
    fn the_board_names_no_file_out_of_gits_words() {
        // The merge changes `a` and a file whose name is `a`, a line end, `b`. Git names
        // the one it will not write over on two lines, the first of which reads `a`.
        // Three ways of telling which line is a file each named `a` when it was not in
        // the way: any line (T-69), a line that is a path the merge touches (T-71), one
        // that the project's status names too (T-74, with `a` staged exactly as the
        // merge would write it). The board names no file: git's words are the reason.
        for a_is_staged_as_the_merge_writes_it in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
            let copy = Path::new(&rec.path);
            let odd = "a\nb";
            committed(&repo, "a", "one\n");
            committed(&repo, odd, "one\n");
            worker_git(copy, &["merge", "-q", "--ff-only", "main"]);
            fs::write(copy.join("a"), "the worker's\n").unwrap();
            fs::write(copy.join(odd), "the worker's\n").unwrap();
            if a_is_staged_as_the_merge_writes_it {
                fs::write(repo.join("a"), "the worker's\n").unwrap();
                worker_git(&repo, &["add", "a"]);
            }
            fs::write(repo.join(odd), "the person's, in no commit\n").unwrap();
            let refused = mgr.accept_copy(&repo, &rec, "t");
            let Ok(AcceptOutcome::BlockedByMainFiles { paths, message }) = &refused else { panic!("{refused:?}") };
            assert!(paths.is_empty(), "{paths:?}");
            assert!(message.starts_with("git would not make the merge in the project's folder. In git's own words: "), "{message}");
            assert!(message.contains("\ta\nb\n") && !message.contains("\ta\n\t"), "{message}");
            assert_eq!(fs::read_to_string(repo.join(odd)).unwrap(), "the person's, in no commit\n");
        }
    }

    #[test]
    fn what_git_writes_loses_one_line_end_and_no_more() {
        // A repository in a folder whose own name ends in a line end, asked from a folder
        // below its top: git writes the top with one line end more, and both were taken
        // off, so the refusal named a folder that is not there (T-71). The same with a
        // name that ends in a carriage return, or in a space.
        for ending in ["\n", "\r", " "] {
            let tmp = tempfile::tempdir().unwrap();
            let top = tmp.path().join(format!("project{ending}"));
            let below = top.join("part");
            fs::create_dir_all(&below).unwrap();
            worker_git(&top, &["init", "-q", "-b", "main"]);
            let said = git::below_the_top(&below).unwrap().expect("it is below the top");
            assert!(said.ends_with(&format!("project{ending}")), "{ending:?}: {said:?}");
            assert!(Path::new(&said).is_dir(), "{ending:?}: {said:?} is no folder");
            assert_eq!(git::below_the_top(&top).unwrap(), None);
        }
    }

    // The reading of the fourteenth round's diff (T-70).

    /// Runs `what` with `then` called at each named point of it, as another program might
    /// act at that moment.
    fn with_done_at_points<T>(then: impl Fn(&str) + 'static, what: impl FnOnce() -> T) -> T {
        DONE_AT_A_POINT.with(|slot| *slot.borrow_mut() = Some(Box::new(then)));
        let done = what();
        DONE_AT_A_POINT.with(|slot| *slot.borrow_mut() = None);
        done
    }

    /// Runs `what` with `then` done at the named point of it.
    fn with_this_done<T>(at: &'static str, then: impl Fn() + 'static, what: impl FnOnce() -> T) -> T {
        with_done_at_points(
            move |now: &str| {
                if now == at {
                    then();
                }
            },
            what,
        )
    }

    #[test]
    fn a_copy_that_git_will_not_remove_is_left_as_it_was_with_what_was_lent_to_it() {
        // The lent files are out of the copy before git removes its folder. Where git then
        // refuses (here: the checkout is locked in that very moment), the copy is as it
        // was: with the lent file that was there, and without the one its worker had
        // taken out, which came back when the files were copied in again from the
        // project (T-71).
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit\nnote", &[("kit/settings", "lent\n"), ("note", "lent too\n")]);
        let copy = Path::new(&rec.path).to_path_buf();
        fs::remove_file(copy.join("note")).unwrap();
        let lock = |at: &'static str| {
            let (project, path) = (repo.clone(), rec.path.clone());
            move |now: &str| {
                if now == at {
                    worker_git(&project, &["worktree", "lock", &path]);
                }
            }
        };
        let kept = with_done_at_points(lock("git is asked to remove the folder"), || mgr.remove_copy(&repo, &rec).unwrap());
        let RemoveOutcome::Kept { explanation, anyway_removes, .. } = &kept else { panic!("{kept:?}") };
        assert!(explanation.contains("git would not remove its folder"), "{explanation}");
        assert!(!explanation.contains("set aside"), "{explanation}");
        // Removing it on the person's word asks the same git: it is not offered (T-71).
        assert!(!anyway_removes);
        assert_eq!(fs::read_to_string(copy.join("kit/settings")).unwrap(), "lent\n");
        assert!(!copy.join("note").exists(), "a lent file its worker had taken out came back");
        assert!(!aside_path(&rec.path).exists());

        // Locked already when the removal is asked for, the lock is what is said, first
        // and whatever else would keep the copy: a changed lent file was said, with
        // removal on the person's word offered, which git then refused (T-74). Also on
        // the person's word. Nothing is set aside or touched.
        fs::write(copy.join("kit/settings"), "changed by the worker\n").unwrap();
        for on_the_persons_word in [false, true] {
            let said = if on_the_persons_word { mgr.remove_copy_anyway(&repo, &rec).unwrap() } else { mgr.remove_copy(&repo, &rec).unwrap() };
            let RemoveOutcome::Kept { explanation, blocking_paths, anyway_removes: false } = &said else { panic!("{said:?}") };
            assert_eq!(explanation, "git has this checkout locked, and the board removes no locked checkout. Unlock it, then ask again");
            assert!(blocking_paths.is_empty());
            assert_eq!(fs::read_to_string(copy.join("kit/settings")).unwrap(), "changed by the worker\n");
            assert!(!aside_path(&rec.path).exists());
        }
        // Unlocked, the changed lent file is what keeps it, and the person's word removes it.
        worker_git(&repo, &["worktree", "unlock", &rec.path]);
        let (why, paths, anyway) = kept_as(mgr.remove_copy(&repo, &rec).unwrap());
        assert!(why.contains("not as the project has them now") && anyway, "{why}");
        assert_eq!(paths, ["kit/settings"]);

        // A lock with a reason given for it is said with the reason; on the person's word
        // too, and the lent file that was there before the command is there after it (it
        // was gone: T-71).
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit", &[("kit/settings", "lent\n")]);
        let copy = Path::new(&rec.path).to_path_buf();
        worker_git(&repo, &["worktree", "lock", "--reason", "the person is looking at it", &rec.path]);
        let said = mgr.remove_copy_anyway(&repo, &rec).unwrap();
        let RemoveOutcome::Kept { explanation, anyway_removes: false, .. } = &said else { panic!("{said:?}") };
        assert_eq!(explanation, "git has this checkout locked (the person is looking at it), and the board removes no locked checkout. Unlock it, then ask again");
        assert_eq!(fs::read_to_string(copy.join("kit/settings")).unwrap(), "lent\n");
        worker_git(&repo, &["worktree", "unlock", &rec.path]);
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
        assert!(!copy.exists() && !aside_path(&rec.path).exists());
        assert_eq!(fs::read_to_string(repo.join("kit/settings")).unwrap(), "lent\n");
    }

    #[test]
    fn a_save_to_a_lent_file_while_its_copy_is_being_removed_is_kept() {
        // A folder and a file are lent. The first comparison with the project's found
        // both the same; then, while the folder was being deleted, a program saved new
        // text to the file, which was deleted next: the copy went, and the save with it
        // (T-71). The lent files are moved aside, not deleted, and compared again where
        // they are.
        //
        // 1. A program that has the file open saves through it after the file was moved:
        //    the save is in the file where it is, the second comparison finds it, and the
        //    file goes back with it.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit\nz-note", &[("kit/settings", "lent\n"), ("z-note", "old\n")]);
        let copy = Path::new(&rec.path);
        let open = std::rc::Rc::new(fs::OpenOptions::new().write(true).truncate(true).open(copy.join("z-note")).unwrap());
        // (Opened for writing with nothing written yet, it is empty: write the old text.)
        {
            use std::io::Write;
            (&*open).write_all(b"old\n").unwrap();
        }
        let its = open.clone();
        let kept = with_this_done(
            "the lent files are set aside",
            move || {
                use std::io::{Seek, SeekFrom, Write};
                let mut file = &*its;
                file.seek(SeekFrom::Start(0)).unwrap();
                file.write_all(b"a save that is nowhere else\n").unwrap();
                file.sync_all().unwrap();
            },
            || mgr.remove_copy(&repo, &rec).unwrap(),
        );
        let RemoveOutcome::Kept { explanation, blocking_paths, anyway_removes: true } = &kept else { panic!("{kept:?}") };
        assert!(explanation.contains("not as the project has them now"), "{explanation}");
        assert_eq!(blocking_paths, &["z-note".to_owned()]);
        assert_eq!(fs::read_to_string(copy.join("z-note")).unwrap(), "a save that is nowhere else\n");
        assert_eq!(fs::read_to_string(copy.join("kit/settings")).unwrap(), "lent\n");
        assert!(!aside_path(&rec.path).exists());
        assert_eq!(fs::read_to_string(repo.join("z-note")).unwrap(), "old\n");

        // 2. A program that saves by the file's name after it was moved writes a new file
        //    under that name. Git's status, asked with nothing left out, names it; the
        //    copy stays with the new file, and the one that was set aside stays where it
        //    was set aside, with where that is said.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit\nz-note", &[("kit/settings", "lent\n"), ("z-note", "old\n")]);
        let copy = Path::new(&rec.path).to_path_buf();
        let aside = aside_path(&rec.path);
        let into = copy.clone();
        let kept = with_this_done(
            "the lent files are compared",
            move || fs::write(into.join("z-note"), "saved by its name\n").unwrap(),
            || mgr.remove_copy(&repo, &rec).unwrap(),
        );
        let RemoveOutcome::Kept { explanation, blocking_paths, anyway_removes: false } = &kept else { panic!("{kept:?}") };
        assert!(explanation.contains("git's status of the copy, asked again once the files lent to it were set aside, names these"), "{explanation}");
        assert!(explanation.contains(&format!("what was set aside of them is at {}: z-note", aside.display())), "{explanation}");
        assert_eq!(blocking_paths, &["z-note".to_owned()]);
        assert_eq!(fs::read_to_string(copy.join("z-note")).unwrap(), "saved by its name\n");
        assert_eq!(fs::read_to_string(aside.join("z-note")).unwrap(), "old\n");
        assert_eq!(fs::read_to_string(copy.join("kit/settings")).unwrap(), "lent\n");
        // Asked again, the copy is kept for the one still set aside, and nothing is moved.
        for anyway in [false, true] {
            let again = if anyway { mgr.remove_copy_anyway(&repo, &rec).unwrap() } else { mgr.remove_copy(&repo, &rec).unwrap() };
            let RemoveOutcome::Kept { explanation, blocking_paths, anyway_removes: false } = &again else { panic!("{again:?}") };
            assert!(explanation.contains("where a removal sets the files lent to a copy aside, holds these, and the copy has something under their names"), "{explanation}");
            assert_eq!(blocking_paths, &["z-note".to_owned()]);
            assert_eq!(fs::read_to_string(copy.join("z-note")).unwrap(), "saved by its name\n");
            assert_eq!(fs::read_to_string(aside.join("z-note")).unwrap(), "old\n");
        }
        // With that folder removed, as the sentence says, the copy is kept for the save.
        fs::remove_dir_all(&aside).unwrap();
        let (why, paths, _) = kept_as(mgr.remove_copy(&repo, &rec).unwrap());
        assert!(why.contains("not as the project has them now"), "{why}");
        assert_eq!(paths, ["z-note"]);

        // 3. A file that is no lent one, written as git is asked to remove the folder:
        //    git refuses, and the lent files are back.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit\nz-note", &[("kit/settings", "lent\n"), ("z-note", "old\n")]);
        let copy = Path::new(&rec.path).to_path_buf();
        let into = copy.clone();
        let kept = with_this_done(
            "git is asked to remove the folder",
            move || fs::write(into.join("late.txt"), "written late\n").unwrap(),
            || mgr.remove_copy(&repo, &rec).unwrap(),
        );
        let RemoveOutcome::Kept { explanation, anyway_removes: false, .. } = &kept else { panic!("{kept:?}") };
        assert!(explanation.contains("git would not remove its folder") && !explanation.contains("set aside"), "{explanation}");
        assert_eq!(fs::read_to_string(copy.join("late.txt")).unwrap(), "written late\n");
        assert_eq!(fs::read_to_string(copy.join("z-note")).unwrap(), "old\n");
        assert_eq!(fs::read_to_string(copy.join("kit/settings")).unwrap(), "lent\n");
        assert!(!aside_path(&rec.path).exists());
    }

    #[test]
    fn a_write_through_an_open_file_after_the_last_comparison_is_kept_and_named() {
        // A program has a lent file open, and writes to it once the lent files have been
        // compared a second time: while the others are still being compared, while git's
        // status is asked, or once git has removed the folder. The set-aside files were
        // removed all together afterwards, and that save with them: the removal said
        // "removed", and the project had the old text (T-74, with 14,000 lent files and
        // 480 ms to spare). They go one at a time now, each compared as it goes.
        for at in ["the lent files are compared", "git is asked to remove the folder", "git has removed the folder"] {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "kit\na-note", &[("kit/settings", "lent\n"), ("a-note", "old\n")]);
            let copy = Path::new(&rec.path).to_path_buf();
            let aside = aside_path(&rec.path);
            let open = std::rc::Rc::new(fs::OpenOptions::new().append(true).open(copy.join("a-note")).unwrap());
            let its = open.clone();
            let said = with_this_done(
                at,
                move || {
                    use std::io::Write;
                    (&*its).write_all(b"a save that is nowhere else\n").unwrap();
                    its.sync_all().unwrap();
                },
                || mgr.remove_copy(&repo, &rec).unwrap(),
            );
            // The copy is gone; the file with the save in it is where it was set aside,
            // named, with where that is; the lent file that is as the project has it went.
            let RemoveOutcome::Kept { explanation, blocking_paths, anyway_removes: false } = &said else { panic!("{at}: {said:?}") };
            assert!(
                explanation.contains(&format!("its folder is gone, and the folder {}, where a removal sets the files lent to a copy aside, holds these, which could not be shown to be as the project has them now", aside.display())),
                "{at}: {explanation}"
            );
            assert_eq!(blocking_paths, &["a-note".to_owned()], "{at}");
            assert!(!copy.exists(), "{at}");
            assert_eq!(fs::read_to_string(aside.join("a-note")).unwrap(), "old\na save that is nowhere else\n", "{at}");
            assert!(!aside.join("kit").exists(), "{at}");
            assert_eq!(fs::read_to_string(repo.join("a-note")).unwrap(), "old\n");
            // Asked again, the same; with the file taken and that folder removed, as the
            // reply says, the board lets go.
            let again = mgr.remove_copy(&repo, &rec).unwrap();
            assert!(matches!(&again, RemoveOutcome::Kept { blocking_paths, anyway_removes: false, .. } if blocking_paths == &["a-note".to_owned()]), "{at}: {again:?}");
            assert_eq!(fs::read_to_string(aside.join("a-note")).unwrap(), "old\na save that is nowhere else\n", "{at}");
            fs::remove_dir_all(&aside).unwrap();
            assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::NotThere { .. }), "{at}");
        }
    }

    /// Everything an accept could change before the work has landed: every ref, what
    /// each folder has checked out, each folder's index, and git's status of each
    /// (ignored files too).
    fn all_there_is(repo: &Path, copy: &Path) -> String {
        let ask = |dir: &Path, args: &[&str]| match git::run_git(dir, args) {
            Ok(said) => String::from_utf8_lossy(&said).replace('\0', "\n"),
            Err(why) => format!("{why}"),
        };
        [
            ask(repo, &["for-each-ref", "--format=%(refname) %(objectname) %(symref)"]),
            ask(repo, &["symbolic-ref", "HEAD"]),
            ask(repo, &["rev-parse", "HEAD"]),
            ask(copy, &["symbolic-ref", "HEAD"]),
            ask(copy, &["rev-parse", "HEAD"]),
            ask(copy, &["ls-files", "--stage", "-z"]),
            ask(copy, &["status", "--porcelain=v1", "-z", "--ignored"]),
            ask(repo, &["ls-files", "--stage", "-z"]),
            ask(repo, &["status", "--porcelain=v1", "-z", "--ignored"]),
        ]
        .join("\n--\n")
    }

    /// A hook of the project's that git runs for every move of a branch: it writes down
    /// each move, and refuses those that `refuses` (a line of sh) sets `no` for.
    #[cfg(unix)]
    fn moves_are_written_down(repo: &Path, log: &Path, refuses: &str) {
        use std::os::unix::fs::PermissionsExt;
        let hook = repo.join(".git/hooks/reference-transaction");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(
            &hook,
            format!(
                "#!/bin/sh\nno=0\nwhile read old new name; do echo \"$1 $name\" >> '{}'; {refuses}; done\nexit $no\n",
                log.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    }

    /// How things are, and the moves written down so far.
    ///
    /// Not among the moves: `ORIG_HEAD`, git's own note of where a folder was, which
    /// `git merge` writes in the project's folder before it looks whether it may step
    /// forward. A landing that git refuses for a file of the person's has written it.
    #[cfg(unix)]
    fn picture(repo: &Path, copy: &Path) -> (String, String) {
        let moves = fs::read_to_string(repo.parent().unwrap().join("moves")).unwrap_or_default();
        let moves: Vec<&str> = moves.lines().filter(|line| !line.ends_with(" ORIG_HEAD")).collect();
        (all_there_is(repo, copy), moves.join("\n"))
    }

    /// Runs a refusal in a project of its own, with the hook that writes moves down, and
    /// holds it to the picture the refusal took just before the accept was asked.
    #[cfg(unix)]
    fn same_after(what: &str, refusal: &dyn Fn(&Path, &WorktreeManager, &WorktreeRecord) -> (String, String)) {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit", &[("kit/local", "lent\n")]);
        moves_are_written_down(&repo, &tmp.path().join("moves"), ":");
        let before = refusal(&repo, &mgr, &rec);
        let after = picture(&repo, Path::new(&rec.path));
        assert_eq!(after.0, before.0, "{what}: something changed");
        assert_eq!(after.1, before.1, "{what}: a branch was moved");
    }

    #[cfg(unix)]
    #[test]
    fn an_accept_that_is_refused_changes_nothing_in_the_copy_and_moves_no_branch() {
        // The property, in place of the cases: until the work has landed, an accept
        // touches nothing in the copy and moves no branch. Before, it staged and
        // committed in the copy first, and that commit moved the branch the copy had
        // checked out, which could be the project's own under another spelling. Asking
        // first and undoing after were each got past, five rounds running (T-71 to T-76).
        //
        // Every ref, what both folders have checked out, both indexes and both statuses
        // are the same after the refusal as before it. A hook of the project's that git
        // runs for every move of a branch is installed, and has written down none (but
        // git's own note of where the project was, where the landing itself was asked
        // of git and refused: see `picture`).
        same_after("what was shown is no longer what would be merged", &|repo, mgr, rec| {
            let copy = Path::new(&rec.path);
            fs::write(copy.join("draft"), "as shown\n").unwrap();
            let look = mgr.look_name(repo, rec).unwrap();
            fs::write(copy.join("draft"), "changed since\n").unwrap();
            let before = picture(repo, copy);
            assert!(matches!(mgr.accept_copy_shown(repo, rec, "t", &look.name), Err(WorktreeError::ChangedSinceShown)));
            before
        });
        same_after("the work conflicts with the project", &|repo, mgr, rec| {
            let copy = Path::new(&rec.path);
            fs::write(copy.join("README.md"), "# the worker's\n").unwrap();
            committed(repo, "README.md", "# the person's\n");
            let before = picture(repo, copy);
            assert!(matches!(mgr.accept_copy(repo, rec, "t").unwrap(), AcceptOutcome::Conflict { .. }));
            before
        });
        same_after("git will not write over a change of the person's", &|repo, mgr, rec| {
            let copy = Path::new(&rec.path);
            fs::write(copy.join("app.txt"), "the worker's\n").unwrap();
            committed(repo, "meanwhile", "x\n");
            fs::write(repo.join("app.txt"), "the person's, in no commit\n").unwrap();
            let before = picture(repo, copy);
            assert!(matches!(mgr.accept_copy(repo, rec, "t").unwrap(), AcceptOutcome::BlockedByMainFiles { .. }));
            before
        });
        same_after("a file is staged under a lent name", &|repo, mgr, rec| {
            let copy = Path::new(&rec.path);
            fs::write(copy.join("draft"), "the work\n").unwrap();
            worker_git(copy, &["add", "-f", "kit/local"]);
            let before = picture(repo, copy);
            assert!(matches!(mgr.accept_copy(repo, rec, "t").unwrap(), AcceptOutcome::CarriedPathsCommitted { .. }));
            before
        });
        same_after("the mark for the landing cannot be written down", &|repo, mgr, rec| {
            let copy = Path::new(&rec.path);
            fs::write(copy.join("draft"), "the work\n").unwrap();
            let before = picture(repo, copy);
            let stopped = mgr.accept_copy_marked(repo, rec, "t", None, &mut |_| Err(WorktreeError::NotMerged("not written down".to_owned())));
            assert!(matches!(stopped, Err(WorktreeError::NotMerged(_))));
            before
        });
        // The project changed while the accept runs, at the point where the work is a
        // commit and nothing has moved: switched to another spelling of the task's branch
        // (T-71, T-76), switched to a branch of its own, or committed in by the person.
        for meanwhile in [
            "the project is switched to CF4/T-1",
            "the project is switched to a branch of its own",
            "the person commits in the project",
        ] {
            same_after(meanwhile, &|repo, mgr, rec| {
                let copy = Path::new(&rec.path).to_path_buf();
                committed(&copy, "work", "the worker's own\n");
                fs::write(copy.join("draft"), "the work\n").unwrap();
                worker_git(repo, &["branch", "side"]);
                let look = mgr.look_name(repo, rec).unwrap();
                let taken = std::rc::Rc::new(std::cell::RefCell::new(None));
                let (project, into, takes) = (repo.to_path_buf(), copy.clone(), taken.clone());
                let refused = with_this_done(
                    "the work is a commit of its own, and nothing has moved",
                    move || {
                        match meanwhile {
                            "the project is switched to CF4/T-1" => drop(git::run_git(&project, &["switch", "-q", "CF4/T-1"])),
                            "the project is switched to a branch of its own" => worker_git(&project, &["switch", "-q", "side"]),
                            _ => committed(&project, "the-persons", "meanwhile\n"),
                        }
                        *takes.borrow_mut() = Some(picture(&project, &into));
                    },
                    || mgr.accept_copy_shown(repo, rec, "t", &look.name),
                );
                assert!(
                    matches!(&refused, Err(WorktreeError::ChangedSinceShown | WorktreeError::NotMerged(_)) | Ok(AcceptOutcome::HeadMoved { .. })),
                    "{meanwhile}: {refused:?}"
                );
                let before = taken.borrow_mut().take();
                before.expect("the point was not reached")
            });
        }
        // The person saves a file under a name the work adds, a moment before the step
        // (here: as the mark is written down). Git refuses before it writes anything, and
        // names the file. The reply said "files of the work may be there in no commit",
        // of the person's own file (T-77): git's refusal for files in the way is what is
        // said, and nothing of the work is in the folder.
        same_after("the person saves a file of that name a moment before the step", &|repo, mgr, rec| {
            let copy = Path::new(&rec.path);
            fs::write(copy.join("work"), "the worker's\n").unwrap();
            let taken = std::cell::RefCell::new(None);
            let refused = mgr.accept_copy_marked(repo, rec, "t", None, &mut |_| {
                fs::write(repo.join("work"), "the person's own\n").unwrap();
                *taken.borrow_mut() = Some(picture(repo, copy));
                Ok(())
            });
            let Ok(AcceptOutcome::BlockedByMainFiles { message, paths }) = &refused else { panic!("{refused:?}") };
            assert!(paths.is_empty() && message.contains("\twork\n") && !message.contains("the work changes"), "{message}");
            assert_eq!(fs::read_to_string(repo.join("work")).unwrap(), "the person's own\n");
            taken.into_inner().expect("the mark was not asked for")
        });
        // The **copy** is switched at that point, to another spelling of the project's
        // branch (T-72). The work was made a commit of before that, as it was shown: it
        // lands, by the one move of the project's branch, and no other branch moves. The
        // task's branch has the worker's commit still, and the copy does not take the
        // commit of its changes: it is not as it was.
        {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
            let copy = Path::new(&rec.path).to_path_buf();
            committed(&copy, "work", "the worker's own\n");
            fs::write(copy.join("draft"), "the work\n").unwrap();
            let the_workers = git::rev_parse_head(&copy).unwrap();
            let look = mgr.look_name(&repo, &rec).unwrap();
            moves_are_written_down(&repo, &tmp.path().join("moves"), ":");
            let into = copy.clone();
            let outcome = with_this_done(
                "the work is a commit of its own, and nothing has moved",
                move || drop(git::run_git(&into, &["switch", "-q", "Main"])),
                || mgr.accept_copy_shown(&repo, &rec, "t", &look.name),
            );
            if git::branch_checked_out(&copy).unwrap().as_deref() == Some("Main") {
                assert!(matches!(outcome, Ok(AcceptOutcome::Merged { committed_leftovers: false, nothing_landed: false, .. })), "{outcome:?}");
                assert_eq!(fs::read_to_string(repo.join("draft")).unwrap(), "the work\n");
                assert_eq!(fs::read_to_string(repo.join("work")).unwrap(), "the worker's own\n");
                assert_eq!(git::run_git_text(&repo, &["rev-parse", "refs/heads/cf4/T-1"]).unwrap(), the_workers);
                let moves = fs::read_to_string(tmp.path().join("moves")).unwrap();
                let moved: Vec<&str> = moves.lines().filter(|line| line.starts_with("committed refs/")).collect();
                assert_eq!(moved, ["committed refs/heads/main"], "{moves}");
            }
        }
        // A hook of the project's that refuses the landing's own move of the project's
        // branch. The step is git's own (`git merge --ff-only`), which writes the folder's
        // files first and moves the branch after: the work's files are then in the
        // project's folder, in no commit. No branch has moved and the copy is untouched;
        // the reply says what is so of the project's folder, and not that nothing changed.
        {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
            let copy = Path::new(&rec.path);
            fs::write(copy.join("draft"), "the work\n").unwrap();
            moves_are_written_down(&repo, &tmp.path().join("moves"), "case \"$1 $name\" in 'prepared refs/heads/main') no=1;; esac");
            let refs = |repo: &Path| git::run_git_text(repo, &["for-each-ref", "--format=%(refname) %(objectname)"]).unwrap();
            let (refs_before, copy_before) = (refs(&repo), git::run_git_text(copy, &["status", "--porcelain"]).unwrap());
            let main_before = git::rev_parse_head(&repo).unwrap();
            let refused = mgr.accept_copy(&repo, &rec, "t");
            let Err(WorktreeError::NotMerged(why)) = &refused else { panic!("{refused:?}") };
            assert!(
                why.starts_with(&format!("git did not move the project's branch, which is where it was ({}), and the files the work changes are staged in the project's folder as the work has them, in no commit", &main_before[..10])),
                "{why}"
            );
            assert!(why.contains("reference-transaction"), "{why}");
            assert_eq!(refs(&repo), refs_before);
            assert_eq!(git::rev_parse_head(&repo).unwrap(), main_before);
            assert_eq!(git::run_git_text(copy, &["status", "--porcelain"]).unwrap(), copy_before);
            // What git left in the project's folder: the work's file, staged, in no commit.
            assert_eq!(git::run_git_text(&repo, &["status", "--porcelain"]).unwrap(), "A  draft");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_takes_the_commit_of_its_changes_once_the_work_has_landed_and_not_before() {
        // The copy's changes are staged, and what it has checked out is moved onto the
        // commit of them, after the landing: the project's branch moves first, the copy's
        // after it, and the copy is then as its last commit has it.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        let stood_on = git::rev_parse_head(copy).unwrap();
        fs::write(copy.join("draft"), "the work\n").unwrap();
        let log = tmp.path().join("moves");
        moves_are_written_down(&repo, &log, ":");
        let outcome = mgr.accept_copy(&repo, &rec, "t").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { committed_leftovers: true, nothing_landed: false, .. }), "{outcome:?}");
        let moves = fs::read_to_string(&log).unwrap();
        let (the_projects, the_copys) = (moves.find("refs/heads/main").unwrap(), moves.find("refs/heads/cf4/T-1").unwrap());
        assert!(the_projects < the_copys, "the copy's branch moved before the project's: {moves}");
        // The copy is on the commit of its changes, which stands on what it had, and is
        // clean; the landing names that commit as the work it landed.
        let its = git::rev_parse_head(copy).unwrap();
        assert_eq!(git::run_git_text(copy, &["rev-parse", "HEAD^"]).unwrap(), stood_on);
        assert_eq!(git::run_git_text(copy, &["status", "--porcelain"]).unwrap(), "");
        assert!(git::run_git_text(&repo, &["log", "-1", "--format=%b"]).unwrap().contains(&format!("{}{its}", git::LANDED)));
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));

        // The accept is cut short once the work has landed, before the copy takes its
        // commit: the work is in the project, and the copy is as it was, with its changes
        // in no commit. It is kept for them; an accept asked again finds nothing to land,
        // and the copy takes its commit then.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        let stood_on = git::rev_parse_head(copy).unwrap();
        fs::write(copy.join("draft"), "the work\n").unwrap();
        let cut_short = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            with_this_done(
                "the work has landed, and the copy has not taken its commit",
                || panic!("the host is stopped here"),
                || mgr.accept_copy(&repo, &rec, "t"),
            )
        }));
        assert!(cut_short.is_err());
        DONE_AT_A_POINT.with(|slot| *slot.borrow_mut() = None);
        assert_eq!(fs::read_to_string(repo.join("draft")).unwrap(), "the work\n");
        assert_eq!(git::rev_parse_head(copy).unwrap(), stood_on);
        assert_eq!(git::run_git_text(copy, &["status", "--porcelain"]).unwrap(), "?? draft");
        let (why, paths, anyway) = kept(mgr.remove_copy(&repo, &rec).unwrap());
        assert!(why.contains("uncommitted changes") && anyway, "{why}");
        assert_eq!(paths, ["draft"]);
        let again = mgr.accept_copy(&repo, &rec, "t").unwrap();
        assert!(matches!(again, AcceptOutcome::Merged { committed_leftovers: true, nothing_landed: true, .. }), "{again:?}");
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));

        // Git will not move the copy's branch (a lock left beside it by a git that was
        // ended in the middle): the work is merged all the same, the copy's changes are
        // staged and in no commit of its branch, and it is kept for them.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        let stood_on = git::rev_parse_head(copy).unwrap();
        fs::write(copy.join("draft"), "the work\n").unwrap();
        let lock = repo.join(".git/refs/heads/cf4/T-1.lock");
        fs::write(&lock, "").unwrap();
        let outcome = mgr.accept_copy(&repo, &rec, "t").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { committed_leftovers: false, nothing_landed: false, .. }), "{outcome:?}");
        assert_eq!(fs::read_to_string(repo.join("draft")).unwrap(), "the work\n");
        assert_eq!(git::rev_parse_head(copy).unwrap(), stood_on);
        assert_eq!(git::run_git_text(copy, &["status", "--porcelain"]).unwrap(), "A  draft");
        let (why, _, _) = kept(mgr.remove_copy(&repo, &rec).unwrap());
        assert!(why.contains("uncommitted changes"), "{why}");
        fs::remove_file(&lock).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn where_the_walk_over_set_aside_files_stops_the_advice_keeps_what_is_left() {
        // The set-aside files go one at a time. When one cannot be removed (here: the
        // system is told to let nobody change it), the walk stops, and files after it
        // were never compared: one of them may hold a save. The reply said "Remove that
        // folder, then ask again" (T-75). It says to keep what is wanted of it first.
        fn flag(how: &str, at: &Path) {
            let done = cf_process::Program::new("chflags").arg(how).arg(at.as_os_str()).output().unwrap();
            assert!(done.success(), "chflags {how} {}", at.display());
        }
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "a-note\nz-note", &[("a-note", "lent\n"), ("z-note", "lent too\n")]);
        let copy = Path::new(&rec.path).to_path_buf();
        let aside = aside_path(&rec.path);
        let there = aside.clone();
        let said = with_this_done(
            "git has removed the folder",
            move || {
                for name in ["a-note", "z-note"] {
                    flag("uchg", &there.join(name));
                }
            },
            || mgr.remove_copy(&repo, &rec).unwrap(),
        );
        for name in ["a-note", "z-note"] {
            flag("nouchg", &aside.join(name));
        }
        let RemoveOutcome::Kept { explanation, blocking_paths, anyway_removes: false } = &said else { panic!("{said:?}") };
        assert!(
            explanation.contains(&format!("its folder is removed, and the folder {}, where the files lent to it were set aside, could not be removed (", aside.display())),
            "{explanation}"
        );
        assert!(explanation.ends_with("Keep what you want of what it holds, remove that folder, then ask again"), "{explanation}");
        assert!(blocking_paths.is_empty());
        assert!(!copy.exists());
        // Both are there still; asked again, with nothing in the way, they go.
        assert!(aside.join("a-note").exists() && aside.join("z-note").exists());
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::NotThere { .. }));
        assert!(!aside.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_lent_folder_that_stays_set_aside_for_a_file_in_it_is_closed_as_it_was_lent() {
        // A lent folder nobody may write to, with a file in it that a program writes to
        // once git has removed the copy. The file stays set aside; its folder was opened
        // to its owner for the walk and left open (T-76). It is closed again as it was.
        use std::os::unix::fs::PermissionsExt;
        let mode = |at: &Path| fs::symlink_metadata(at).unwrap().permissions().mode() & 0o777;
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit", &[("kit/a-note", "old\n"), ("kit/other", "lent\n")]);
        let copy = Path::new(&rec.path).to_path_buf();
        let aside = aside_path(&rec.path);
        for at in [repo.join("kit"), copy.join("kit")] {
            fs::set_permissions(at, fs::Permissions::from_mode(0o555)).unwrap();
        }
        let open = std::rc::Rc::new(fs::OpenOptions::new().append(true).open(copy.join("kit/a-note")).unwrap());
        let its = open.clone();
        let said = with_this_done(
            "git has removed the folder",
            move || {
                use std::io::Write;
                (&*its).write_all(b"a save that is nowhere else\n").unwrap();
                its.sync_all().unwrap();
            },
            || mgr.remove_copy(&repo, &rec).unwrap(),
        );
        let RemoveOutcome::Kept { blocking_paths, anyway_removes: false, .. } = &said else { panic!("{said:?}") };
        assert_eq!(blocking_paths, &["kit/a-note".to_owned()]);
        assert_eq!(fs::read_to_string(aside.join("kit/a-note")).unwrap(), "old\na save that is nowhere else\n");
        assert!(!aside.join("kit/other").exists());
        assert_eq!(mode(&aside.join("kit")), 0o555);
        for at in [repo.join("kit"), aside.join("kit")] {
            fs::set_permissions(at, fs::Permissions::from_mode(0o755)).unwrap();
        }
    }

    #[test]
    fn a_folder_the_board_made_to_set_a_file_aside_under_keeps_nothing() {
        // A lent folder in which the project came to track a file, which the copy took:
        // only the file that is lent still is set aside, under a folder of that name
        // which the board makes for it. That folder is no lent thing, and is not compared
        // with the project's (here open to its owner alone, unlike a folder made now).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "kit", &[("kit/local", "lent\n"), ("kit/later", "lent, and tracked later\n")]);
            let copy = Path::new(&rec.path);
            fs::set_permissions(repo.join("kit"), fs::Permissions::from_mode(0o700)).unwrap();
            worker_git(&repo, &["add", "-f", "kit/later"]);
            worker_git(&repo, &["commit", "-q", "-m", "the project tracks it now"]);
            // (The worker takes the project's commits: git will not write over the lent
            // file of that name, so it is moved out of the way first.)
            fs::remove_file(copy.join("kit/later")).unwrap();
            worker_git(copy, &["merge", "-q", "--ff-only", "main"]);
            assert!(git::is_tracked(copy, "kit/later") && !git::is_tracked(copy, "kit/local"));
            // At the point where the lent files are set aside: the one file, under a
            // folder the board made.
            let aside = aside_path(&rec.path);
            let (there, seen) = (aside.clone(), std::rc::Rc::new(std::cell::Cell::new(false)));
            let saw = seen.clone();
            let removed = with_this_done(
                "the lent files are set aside",
                move || saw.set(there.join("kit/local").is_file() && !there.join("kit/later").exists()),
                || mgr.remove_copy(&repo, &rec).unwrap(),
            );
            assert!(seen.get(), "the lent file was not set aside by itself");
            assert!(matches!(removed, RemoveOutcome::Removed { .. }), "{removed:?}");
            assert!(!copy.exists() && !aside.exists());
            assert_eq!(fs::read_to_string(repo.join("kit/local")).unwrap(), "lent\n");
        }
    }

    #[test]
    fn a_lent_folder_closed_to_writing_is_set_aside_and_put_back_as_it_was() {
        // Git stops at a folder nobody may write to, which is why lent files leave the
        // copy before git is asked. Such a folder is moved as any other, and comes back
        // closed as it was.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let closed = |at: &Path| fs::set_permissions(at, fs::Permissions::from_mode(0o555)).unwrap();
            let mode = |at: &Path| fs::symlink_metadata(at).unwrap().permissions().mode() & 0o777;
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "kit", &[("kit/deep/settings", "lent\n")]);
            let copy = Path::new(&rec.path);
            for at in [repo.join("kit/deep"), repo.join("kit"), copy.join("kit/deep"), copy.join("kit")] {
                closed(&at);
            }
            // Kept by git (the checkout is locked as git is asked): back, closed, with
            // what was in it.
            let (project, path) = (repo.clone(), rec.path.clone());
            let (why, _, _) = kept_as(with_this_done(
                "git is asked to remove the folder",
                move || worker_git(&project, &["worktree", "lock", &path]),
                || mgr.remove_copy(&repo, &rec).unwrap(),
            ));
            assert!(why.contains("git would not remove its folder") && !why.contains("set aside"), "{why}");
            assert_eq!((mode(&copy.join("kit")), mode(&copy.join("kit/deep"))), (0o555, 0o555));
            assert_eq!(fs::read_to_string(copy.join("kit/deep/settings")).unwrap(), "lent\n");
            assert!(!aside_path(&rec.path).exists());
            // Unlocked: the copy goes, and what was set aside with it.
            worker_git(&repo, &["worktree", "unlock", &rec.path]);
            assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
            assert!(!copy.exists() && !aside_path(&rec.path).exists());
            // The project's own are as they were. (Opened again so that the test's folder can go.)
            assert_eq!((mode(&repo.join("kit")), mode(&repo.join("kit/deep"))), (0o555, 0o555));
            for at in [repo.join("kit"), repo.join("kit/deep")] {
                fs::set_permissions(at, fs::Permissions::from_mode(0o755)).unwrap();
            }
        }
    }

    #[test]
    fn what_a_removal_cut_short_had_set_aside_is_put_back_or_goes_with_the_copy() {
        // The host is stopped in the middle of a removal: the lent files are beside the
        // copy, and the copy is without them.
        let cut_short = |rec: &WorktreeRecord, mgr: &WorktreeManager, repo: &Path| {
            let stopped = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                with_this_done("git is asked to remove the folder", || panic!("the host is stopped here"), || mgr.remove_copy(repo, rec))
            }));
            assert!(stopped.is_err());
            DONE_AT_A_POINT.with(|slot| *slot.borrow_mut() = None);
            let copy = Path::new(&rec.path);
            assert!(copy.exists() && !copy.join("kit").exists());
            assert_eq!(fs::read_to_string(aside_path(&rec.path).join("kit/settings")).unwrap(), "lent\n");
        };
        let lent: [(&str, &str); 2] = [("kit/settings", "lent\n"), ("note", "lent too\n")];

        // 1. Asked again: they are put back first, and the removal is done from its start.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit\nnote", &lent);
        let copy = Path::new(&rec.path);
        cut_short(&rec, &mgr, &repo);
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
        assert!(!copy.exists() && !aside_path(&rec.path).exists());

        // 2. One of them was changed where it was set aside (a program that had it open):
        //    put back, it is what keeps the copy.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit\nnote", &lent);
        let copy = Path::new(&rec.path);
        cut_short(&rec, &mgr, &repo);
        fs::write(aside_path(&rec.path).join("note"), "a save that is nowhere else\n").unwrap();
        let (why, paths, _) = kept_as(mgr.remove_copy(&repo, &rec).unwrap());
        assert!(why.contains("not as the project has them now"), "{why}");
        assert_eq!(paths, ["note"]);
        assert_eq!(fs::read_to_string(copy.join("note")).unwrap(), "a save that is nowhere else\n");
        assert_eq!(fs::read_to_string(copy.join("kit/settings")).unwrap(), "lent\n");
        assert!(!aside_path(&rec.path).exists());

        // 3. The copy's folder went meanwhile (here: git was told to remove it). What was
        //    set aside is as the project has it: it goes, and the board lets go of the copy.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit\nnote", &lent);
        cut_short(&rec, &mgr, &repo);
        worker_git(&repo, &["worktree", "remove", "--force", &rec.path]);
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::NotThere { .. }));
        assert!(!aside_path(&rec.path).exists());

        // 4. The same, with one of them changed: it is left where it is, the board keeps
        //    its line for the copy and says where the file is; once that folder is
        //    removed, as it says, it lets go.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit\nnote", &lent);
        cut_short(&rec, &mgr, &repo);
        let aside = aside_path(&rec.path);
        fs::write(aside.join("note"), "a save that is nowhere else\n").unwrap();
        worker_git(&repo, &["worktree", "remove", "--force", &rec.path]);
        for anyway in [false, true] {
            let said = if anyway { mgr.remove_copy_anyway(&repo, &rec).unwrap() } else { mgr.remove_copy(&repo, &rec).unwrap() };
            let RemoveOutcome::Kept { explanation, blocking_paths, anyway_removes: false } = &said else { panic!("{said:?}") };
            assert!(explanation.contains("its folder is gone") && explanation.contains(&aside.display().to_string()), "{explanation}");
            assert_eq!(blocking_paths, &["note".to_owned()]);
            assert_eq!(fs::read_to_string(aside.join("note")).unwrap(), "a save that is nowhere else\n");
        }
        fs::remove_dir_all(&aside).unwrap();
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::NotThere { .. }));
    }

    #[test]
    fn once_git_has_removed_a_copys_folder_nothing_is_put_back_at_its_path() {
        // After git removed the folder, the copy is looked for once more. When something
        // was at its path then, the lent files were put back there: a plain folder with
        // only them in the copy's place, which the board does not touch (T-72). Nothing
        // is put back once git has removed the folder; what was set aside stays where it
        // is, and each reply until the board lets go of the copy says where (T-73). No
        // removal on the person's word is offered for what is not known to be the copy.
        for on_the_persons_word in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "kit", &[("kit/settings", "lent\n")]);
            let copy = Path::new(&rec.path).to_path_buf();
            let aside = aside_path(&rec.path);
            let at = copy.clone();
            let removal = with_this_done(
                "git has removed the folder",
                move || {
                    fs::create_dir_all(&at).unwrap();
                    fs::write(at.join("somebody-elses"), "not the copy\n").unwrap();
                },
                || if on_the_persons_word { mgr.remove_copy_anyway(&repo, &rec) } else { mgr.remove_copy(&repo, &rec) },
            );
            let RemoveOutcome::Kept { explanation, anyway_removes: false, .. } = removal.unwrap() else { panic!("not kept") };
            assert!(explanation.contains("git reported its folder removed, and the look after that did not find it gone"), "{explanation}");
            assert!(explanation.contains(&format!("The files lent to it are set aside at {}, and stay there", aside.display())), "{explanation}");
            assert!(!copy.join("kit").exists(), "the lent files were put into a folder that is not the copy");
            assert_eq!(fs::read_to_string(aside.join("kit/settings")).unwrap(), "lent\n");
            // The folder that is there is not the copy, and is left; so is what was set
            // aside, and where it is is said again. Also asked on the person's word.
            for anyway in [false, true] {
                let again = if anyway { mgr.remove_copy_anyway(&repo, &rec).unwrap() } else { mgr.remove_copy(&repo, &rec).unwrap() };
                let (why, _, anyway_removes) = kept_as(again);
                assert!(why.contains("is not a checkout git has for this task any more") && !anyway_removes, "{why}");
                assert!(why.contains(&format!("files lent to it are set aside at {}, and stay there", aside.display())), "{why}");
            }
            assert_eq!(fs::read_to_string(copy.join("somebody-elses")).unwrap(), "not the copy\n");
            assert_eq!(fs::read_to_string(aside.join("kit/settings")).unwrap(), "lent\n");
            // With that folder away, the board lets go, and what was set aside goes: it
            // is as the project has it.
            fs::remove_dir_all(&copy).unwrap();
            assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::NotThere { .. }));
            assert!(!aside.exists());
            assert_eq!(fs::read_to_string(repo.join("kit/settings")).unwrap(), "lent\n");
        }
    }

    #[test]
    fn a_folder_of_set_aside_files_that_cannot_be_removed_is_said_and_no_removal_is_offered() {
        // The copy is gone, and the folder its lent files were set aside in cannot be
        // removed (here: the folder they are both in is closed to writing in that
        // moment). That was an error, which an accept turned into "kept, and removable on
        // your word", for a copy that is not there (T-72).
        #[cfg(unix)]
        for on_the_persons_word in [false, true] {
            use std::os::unix::fs::PermissionsExt;
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "kit", &[("kit/settings", "lent\n")]);
            let copy = Path::new(&rec.path).to_path_buf();
            let aside = aside_path(&rec.path);
            let beside = copy.parent().unwrap().to_path_buf();
            let closed = beside.clone();
            let said = with_this_done(
                "git has removed the folder",
                move || fs::set_permissions(&closed, fs::Permissions::from_mode(0o555)).unwrap(),
                || if on_the_persons_word { mgr.remove_copy_anyway(&repo, &rec) } else { mgr.remove_copy(&repo, &rec) },
            );
            fs::set_permissions(&beside, fs::Permissions::from_mode(0o755)).unwrap();
            let RemoveOutcome::Kept { explanation, anyway_removes: false, .. } = said.unwrap() else { panic!("not kept") };
            assert!(
                explanation.contains(&format!("its folder is removed, and the folder {}, where the files lent to it were set aside, could not be removed", aside.display())),
                "{explanation}"
            );
            assert!(!copy.exists() && aside.exists());
            // Asked again, with that folder free to go: the board lets go of the copy.
            assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::NotThere { .. }));
            assert!(!aside.exists());
        }
    }

    #[test]
    fn which_branch_a_checkout_has_is_one_of_three_answers() {
        let tmp = tempfile::tempdir().unwrap();
        let (_repo, _mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        assert_eq!(git::branch_checked_out(copy).unwrap().as_deref(), Some(rec.branch.as_str()));
        worker_git(copy, &["switch", "-q", "--detach"]);
        assert_eq!(git::branch_checked_out(copy).unwrap(), None);
        // Where git cannot say (no repository here), that is an error, and not "none".
        assert!(git::branch_checked_out(tmp.path()).is_err());
    }

    // The fourteenth look (T-69).

    #[test]
    fn the_command_a_kept_copy_is_told_keeps_what_it_has_checked_out() {
        // A copy with a commit of its own and no branch checked out was kept, and told two
        // ways on: `git switch cf4/T-1`, or `git switch -c <name>`. The first leaves the
        // commit behind; followed, and asked again, the copy went and the commit with it
        // (T-69). The one command it is told is run here, and the commit is looked for.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        worker_git(copy, &["switch", "-q", "--detach"]);
        committed(copy, "draft", "a draft\n");
        let draft = git::rev_parse_head(copy).unwrap();
        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        let RemoveOutcome::Kept { explanation, .. } = &kept else { panic!("{kept:?}") };
        assert!(!explanation.contains(&format!("git switch {}", rec.branch)), "{explanation}");
        let told = explanation.split("(git switch -c <name>)").count();
        assert_eq!(told, 2, "{explanation}");
        worker_git(copy, &["switch", "-q", "-c", "a-name"]);
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
        still_held_by_a_branch(&repo, &draft);
    }

    #[test]
    fn a_branch_is_known_by_its_whole_name_a_space_at_its_end_too() {
        // `release`, and a branch whose name is `release` with a no-break space after it.
        // What git said of a name was trimmed as it was read: the two were one to the
        // board, a look at the first had the name of a look at the second, and the accept
        // of that look went into the second.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        fs::write(copy.join("work"), "the work\n").unwrap();
        worker_git(&repo, &["switch", "-q", "-c", "release"]);
        let look = mgr.look_name(&repo, &rec).unwrap();
        let other = "release\u{a0}";
        worker_git(&repo, &["switch", "-q", "-c", other]);
        assert_eq!(git::current_branch(&repo).unwrap(), other);
        assert_ne!(mgr.look_name(&repo, &rec).unwrap().name, look.name, "two branches, one name for a look");
        let refused = mgr.accept_copy_shown(&repo, &rec, "t", &look.name);
        assert!(matches!(refused, Err(WorktreeError::ChangedSinceShown)), "{refused:?}");
        assert!(git::run_git(&repo, &["cat-file", "-e", "HEAD:work"]).is_err());
    }

    #[test]
    fn a_file_in_the_way_is_named_only_by_its_whole_name() {
        // A tracked file whose name has a line end in it, changed in the copy and, in no
        // commit, in the project. Git refuses to write over it and names it on lines of
        // its own; read line by line, the refusal named a file `a`, which is not there.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        let odd = "a\nb";
        committed(&repo, odd, "one\n");
        worker_git(copy, &["merge", "-q", "--ff-only", "main"]);
        fs::write(copy.join(odd), "the worker's\n").unwrap();
        fs::write(repo.join(odd), "the person's, in no commit\n").unwrap();
        let refused = mgr.accept_copy(&repo, &rec, "t");
        let Ok(AcceptOutcome::BlockedByMainFiles { paths, message }) = &refused else { panic!("{refused:?}") };
        assert!(paths.is_empty() && message.contains("\ta\nb\n"), "{message}");
        assert_eq!(fs::read_to_string(repo.join(odd)).unwrap(), "the person's, in no commit\n");
    }

    #[test]
    fn a_backslash_in_a_lent_files_name_stays_a_backslash() {
        // `kit/my\draft` is one file in the folder `kit`. The cleanup kept the copy for
        // it, and said `kit/my/draft`, which is not there.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit", &[("kit/my\\draft", "lent\n")]);
        let copy = Path::new(&rec.path);
        fs::write(copy.join("kit/my\\draft"), "changed by the worker\n").unwrap();
        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(
            matches!(&kept, RemoveOutcome::Kept { blocking_paths, .. } if blocking_paths == &["kit/my\\draft".to_owned()]),
            "{kept:?}"
        );
    }

    #[test]
    fn a_submodules_folder_is_read_whole_a_space_in_its_name_too() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, _mgr, _rec) = lends(tmp.path(), "", &[]);
        committed(&repo, ".gitmodules", "[submodule \"two words\"]\n\tpath = two words\n\turl = ./elsewhere\n[submodule \"plain\"]\n\tpath = vendor/plain\n\turl = ./elsewhere\n");
        let mut declared = git::declared_submodules(&repo, "HEAD");
        declared.sort();
        assert_eq!(declared, ["two words".to_owned(), "vendor/plain".to_owned()]);
    }

    // The thirteenth look (T-68).

    /// No sentence of the board's that refuses for a branch prints a command.
    fn prints_no_command(text: &str) -> bool {
        ["git switch", "git checkout", "git commit", "git restore", "git reset", "git rm", "git branch", "cf4 "]
            .iter()
            .all(|command| !text.contains(command))
    }

    /// The three ways a copy and the project came to have one branch checked out under
    /// two names on this Mac. `false`: this file system tells the two spellings apart.
    fn one_branch_by_two_names(repo: &Path, copy: &Path, who_switches: &str, to: &str) -> bool {
        match (who_switches, to) {
            ("the copy", "ς") => {
                worker_git(repo, &["switch", "-q", "-c", "Σ"]);
                git::run_git(copy, &["switch", "-q", "ς"]).is_ok()
            }
            ("the copy", name) => git::run_git(copy, &["switch", "-q", name]).is_ok(),
            (_, name) => git::run_git(repo, &["switch", "-q", name]).is_ok(),
        }
    }

    const TWO_NAMES: [(&str, &str); 3] = [("the copy", "Main"), ("the copy", "ς"), ("the project", "CF4/T-1")];

    #[test]
    fn a_copy_that_has_the_projects_own_branch_checked_out_is_not_accepted() {
        // On a file system that takes two spellings for one, a copy and the project can
        // have one branch checked out under two names: the copy on `Main` or `ς` beside a
        // project on `main` or `Σ` (T-68, T-69), or the project switched to `CF4/T-1`
        // beside a copy on its own `cf4/T-1` (T-71). A commit in the copy is then a
        // commit on the project's branch. Three rules that compared names each let one
        // of these past: with a draft, the board's own commit moved the project's
        // branch; with the worker's own commit, the accept said "nothing to land" and
        // took the copy away, and the project's folder showed the work as taken away.
        // One question now: where git keeps each, and whether that is one file.
        for (who_switches, to) in TWO_NAMES {
            for the_workers_own_commit in [false, true] {
                let tmp = tempfile::tempdir().unwrap();
                let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
                let copy = Path::new(&rec.path);
                assert_eq!(rec.branch, "cf4/T-1");
                // Before either is switched: two branches.
                assert_eq!(git::one_branch_checked_out(copy, &repo).unwrap(), None);
                if !one_branch_by_two_names(&repo, copy, who_switches, to) {
                    continue;
                }
                let said = format!("{who_switches} to {to}, the worker's own commit: {the_workers_own_commit}");
                let (its, the_projects) = git::one_branch_checked_out(copy, &repo).unwrap().expect(&said);
                assert_ne!(its, the_projects, "{said}");
                if the_workers_own_commit {
                    committed(copy, "work", "the work\n");
                } else {
                    fs::write(copy.join("work"), "the work\n").unwrap();
                }
                let before = (git::rev_parse_head(&repo).unwrap(), git::rev_parse_head(copy).unwrap());
                // The look offers no accept, and says what is so.
                let (look, diff) = mgr.look(&repo, &rec).unwrap();
                assert!(diff.conflicts.iter().any(|c| c.contains("the project's own branch")), "{said}: {diff:?}");
                let told = diff.notes.join(" ");
                assert!(told.contains(&format!("has the branch {its} checked out and the project's folder has the branch {the_projects}, as git resolves what each has")), "{said}: {told}");
                assert!(told.contains("they are one branch") && prints_no_command(&told), "{said}: {told}");
                // The accept refuses before anything is staged or committed.
                let refused = mgr.accept_copy_shown(&repo, &rec, "t", &look.name);
                let Err(WorktreeError::NotMerged(why)) = &refused else { panic!("{said}: {refused:?}") };
                assert!(why.contains("they are one branch") && why.contains("Nothing was committed") && prints_no_command(why), "{said}: {why}");
                assert_eq!((git::rev_parse_head(&repo).unwrap(), git::rev_parse_head(copy).unwrap()), before, "{said}");
                assert_eq!(git::run_git_text(copy, &["diff", "--cached", "--name-only"]).unwrap(), "", "{said}: something was staged");
                // The copy stays, with the work in it.
                assert_eq!(fs::read_to_string(copy.join("work")).unwrap(), "the work\n", "{said}");
            }
        }

        // Two branches, whatever commit each is at: a copy on its own branch, and one on
        // a branch its worker made. Also at the very commit the project's branch is at,
        // which the rule before this one took for the project's branch.
        for the_workers_branch in [None, Some("feature")] {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
            let copy = Path::new(&rec.path);
            if let Some(branch) = the_workers_branch {
                worker_git(copy, &["switch", "-q", "-c", branch]);
            }
            assert_eq!(git::one_branch_checked_out(copy, &repo).unwrap(), None, "{the_workers_branch:?}");
            assert_eq!(git::rev_parse_head(copy).unwrap(), git::rev_parse_head(&repo).unwrap());
            assert!(matches!(mgr.accept_copy(&repo, &rec, "t").unwrap(), AcceptOutcome::Merged { nothing_landed: true, .. }));
            // With a draft, the board commits it there, as it always did.
            fs::write(copy.join("draft"), "the work\n").unwrap();
            assert!(matches!(mgr.accept_copy(&repo, &rec, "t").unwrap(), AcceptOutcome::Merged { committed_leftovers: true, nothing_landed: false, .. }));
            assert_eq!(fs::read_to_string(repo.join("draft")).unwrap(), "the work\n");
        }
    }

    #[test]
    fn once_git_packs_its_branches_another_spelling_names_no_commit_and_nothing_is_committed() {
        // `git pack-refs --all` (git runs it by itself from time to time) takes each
        // branch out of its own file and into one list, where git finds a branch by its
        // exact name alone. The folder that had the other spelling checked out then names
        // no commit ("No commits yet on Main"): the file system has no answer to give, the
        // two are not one branch, and a look and an accept end with git's own word.
        // Nothing is committed, and the draft is as it was.
        for (who_switches, to) in TWO_NAMES {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
            let copy = Path::new(&rec.path);
            if !one_branch_by_two_names(&repo, copy, who_switches, to) {
                continue;
            }
            worker_git(&repo, &["pack-refs", "--all"]);
            assert_eq!(git::one_branch_checked_out(copy, &repo).unwrap(), None, "{to}");
            let (other_spelling, exact) = if who_switches == "the copy" { (copy, repo.as_path()) } else { (repo.as_path(), copy) };
            assert!(git::rev_parse_head(other_spelling).is_err(), "{to}: the other spelling still names a commit");
            let at = git::rev_parse_head(exact).unwrap();
            fs::write(copy.join("draft"), "the work\n").unwrap();
            assert!(matches!(mgr.look_name(&repo, &rec), Err(WorktreeError::Git { .. })), "{to}");
            assert!(matches!(mgr.accept_copy(&repo, &rec, "t"), Err(WorktreeError::Git { .. })), "{to}");
            assert_eq!(git::rev_parse_head(exact).unwrap(), at, "{to}");
            assert!(git::rev_parse_head(other_spelling).is_err(), "{to}: a commit was made");
            assert_eq!(fs::read_to_string(copy.join("draft")).unwrap(), "the work\n");
            assert!(git::run_git_text(copy, &["status", "--porcelain"]).unwrap().contains("?? draft"), "{to}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn no_commit_hook_of_the_projects_runs_for_the_commit_of_a_copys_changes() {
        // The board's commit of a copy's changes ran the project's hooks, as a
        // `git commit` does. One that rewrote a file as it was committed made other work
        // than was shown, and the accept was refused for a second look. One that
        // switched the copy to another spelling of the project's branch once the commit
        // was made had the board undo the wrong commit: the project's branch lost a
        // commit of its own that was there before the accept (T-74). The board's commit
        // is made of a tree and a parent it names, and none of the hooks git runs for a
        // commit runs for it: what lands is what was shown. (The hook git runs for every
        // move of a branch runs as always, at the landing and when the copy takes its
        // commit after it.)
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        let ran = tmp.path().join("a-hook-ran");
        for (hook, does) in [
            ("pre-commit", "echo 'formatted by the hook' >> app.txt\ngit add app.txt".to_owned()),
            ("post-commit", format!("unset $(git rev-parse --local-env-vars)\ngit -C '{}' switch -q MAIN 2>/dev/null", copy.display())),
        ] {
            let at = repo.join(".git/hooks").join(hook);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(&at, format!("#!/bin/sh\necho {hook} >> '{}'\n{does}\nexit 0\n", ran.display())).unwrap();
            fs::set_permissions(&at, fs::Permissions::from_mode(0o755)).unwrap();
        }
        let main_before = git::rev_parse_head(&repo).unwrap();
        fs::write(copy.join("app.txt"), "as it was reviewed\n").unwrap();
        let shown = mgr.look_name(&repo, &rec).unwrap().name;
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &shown).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { committed_leftovers: true, nothing_landed: false, .. }), "{outcome:?}");
        // Neither hook ran, and what landed is what was shown.
        assert!(!ran.exists(), "a hook ran: {}", fs::read_to_string(&ran).unwrap_or_default());
        assert_eq!(fs::read_to_string(repo.join("app.txt")).unwrap(), "as it was reviewed\n");
        // The project's branch has the commit it had, with the landing on it; and the
        // copy has the task's own branch checked out still.
        assert_eq!(git::in_history(&repo, &main_before, "refs/heads/main"), Some(true));
        assert_eq!(git::run_git_text(&repo, &["rev-list", "--count", &format!("{main_before}..main")]).unwrap(), "1");
        assert_eq!(git::branch_checked_out(copy).unwrap().as_deref(), Some("cf4/T-1"));
        // The hooks are there and do run for a commit made with `git commit`: the
        // person's own, here.
        worker_git(&repo, &["commit", "-q", "--allow-empty", "-m", "the person's own"]);
        assert_eq!(fs::read_to_string(&ran).unwrap(), "pre-commit\npost-commit\n");
    }

    #[test]
    fn a_branch_that_is_a_name_for_the_projects_own_is_the_projects_own() {
        // T-69's symbolic-ref cases, asked of the one question: a branch that is a
        // symbolic ref to the project's (`alias` for `main`), also at two removes; a HEAD
        // set by hand; and git's own way past its guard. Git resolves each to `main`, and
        // the two names are then the same. The sentence says "as git resolves what each
        // has": `git status` in the first two copies says `alias`.
        for how in ["a symbolic ref to main", "a symbolic ref to a symbolic ref", "HEAD set by hand", "git's own way past its guard"] {
            for the_workers_own_commit in [false, true] {
                let tmp = tempfile::tempdir().unwrap();
                let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
                let copy = Path::new(&rec.path);
                match how {
                    "a symbolic ref to main" => {
                        worker_git(&repo, &["symbolic-ref", "refs/heads/alias", "refs/heads/main"]);
                        worker_git(copy, &["switch", "-q", "alias"]);
                    }
                    "a symbolic ref to a symbolic ref" => {
                        worker_git(&repo, &["symbolic-ref", "refs/heads/alias", "refs/heads/main"]);
                        worker_git(&repo, &["symbolic-ref", "refs/heads/further", "refs/heads/alias"]);
                        worker_git(copy, &["switch", "-q", "further"]);
                    }
                    "HEAD set by hand" => worker_git(copy, &["symbolic-ref", "HEAD", "refs/heads/main"]),
                    _ => worker_git(copy, &["switch", "-q", "--ignore-other-worktrees", "main"]),
                }
                let said = format!("{how}, the worker's own commit: {the_workers_own_commit}");
                assert_eq!(
                    git::one_branch_checked_out(copy, &repo).unwrap(),
                    Some(("main".to_owned(), "main".to_owned())),
                    "{said}"
                );
                if the_workers_own_commit {
                    committed(copy, "work", "the work\n");
                } else {
                    fs::write(copy.join("work"), "the work\n").unwrap();
                }
                let before = git::rev_parse_head(&repo).unwrap();
                let (look, diff) = mgr.look(&repo, &rec).unwrap();
                let told = diff.notes.join(" ");
                assert!(
                    told.contains("Its copy and the project's folder both have the branch main checked out, as git resolves what each has"),
                    "{said}: {told}"
                );
                assert!(diff.conflicts.iter().any(|c| c.contains("the project's own branch")) && prints_no_command(&told), "{said}: {diff:?}");
                let refused = mgr.accept_copy_shown(&repo, &rec, "t", &look.name);
                assert!(
                    matches!(&refused, Err(WorktreeError::NotMerged(why)) if why.contains("both have the branch main checked out") && why.contains("Nothing was committed")),
                    "{said}: {refused:?}"
                );
                assert_eq!(git::rev_parse_head(&repo).unwrap(), before, "{said}: the accept moved the project's branch");
                assert_eq!(fs::read_to_string(copy.join("work")).unwrap(), "the work\n");
            }
        }
    }

    #[test]
    fn a_lent_file_whose_name_ends_in_a_space_is_compared_under_that_name() {
        // One file of a lent folder was published, so the rest is compared file by file.
        // The worker changed `draft ` (the name ends in a space). The look named it; the
        // cleanup trimmed the name, compared `draft`, which is not there, and the copy
        // went with the worker's edit.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("kit")).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "kit/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "kit/\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
        fs::write(repo.join("kit/published"), "to be published\n").unwrap();
        fs::write(repo.join("kit/draft "), "the old draft\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        worker_git(&repo, &["add", "-f", "kit/published"]);
        worker_git(&repo, &["commit", "-q", "-m", "publish one of them"]);
        worker_git(copy, &["merge", "-q", "--ff-only", "main"]);
        fs::write(copy.join("kit/draft "), "the draft, edited by the worker\n").unwrap();
        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        assert!(diff.notes.iter().any(|note| note.contains("kit/draft ")), "{:?}", diff.notes);
        assert!(matches!(mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap(), AcceptOutcome::Merged { .. }));
        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(
            matches!(&kept, RemoveOutcome::Kept { blocking_paths, .. } if blocking_paths.iter().any(|path| path == "kit/draft ")),
            "{kept:?}"
        );
        assert_eq!(fs::read_to_string(copy.join("kit/draft ")).unwrap(), "the draft, edited by the worker\n");
    }

    #[test]
    fn a_copy_with_no_branch_checked_out_is_kept_even_at_the_projects_own_commit() {
        // A clean copy, with no branch checked out, at a commit of the project's own: it
        // went. A commit made there by something else while the cleanup was looking was
        // held by nothing when the folder went (T-68). With a branch checked out, such a
        // commit is the branch's.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        worker_git(copy, &["switch", "-q", "--detach"]);
        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        let RemoveOutcome::Kept { explanation, anyway_removes: true, .. } = &kept else { panic!("{kept:?}") };
        assert!(explanation.contains("no branch is checked out there") && explanation.contains("git switch -c <name>"), "{explanation}");
        worker_git(copy, &["switch", "-q", "-c", "kept"]);
        // What is committed there now is the branch's, whenever it is committed.
        committed(copy, "draft", "made late\n");
        let late = git::rev_parse_head(copy).unwrap();
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
        still_held_by_a_branch(&repo, &late);
    }

    #[test]
    fn an_accept_with_nothing_to_land_marks_nothing_as_about_to_go_into_the_project() {
        // The mark is what a board that was cut short goes by afterwards: "this commit, in
        // this branch, is the task's work". With nothing to land it named the commit the
        // project already had, and the task was then told as "its work is in the
        // project": under a merge setting that keeps the project's side it is not.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let mut marks: Vec<Merging> = Vec::new();
        let outcome = mgr
            .accept_copy_marked(&repo, &rec, "t", None, &mut |mark| {
                marks.push(mark.clone());
                Ok(())
            })
            .unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { nothing_landed: true, .. }), "{outcome:?}");
        assert!(marks.is_empty(), "{marks:?}");
        // Where something lands, it is marked once, with the commit that goes in.
        let other = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        fs::write(Path::new(&other.path).join("new.txt"), "new\n").unwrap();
        let outcome = mgr
            .accept_copy_marked(&repo, &other, "t", None, &mut |mark| {
                marks.push(mark.clone());
                Ok(())
            })
            .unwrap();
        let AcceptOutcome::Merged { merged_commit, nothing_landed: false, .. } = &outcome else { panic!("{outcome:?}") };
        assert_eq!(marks.iter().map(|mark| mark.commit.as_str()).collect::<Vec<_>>(), [merged_commit.as_str()]);
    }

    #[test]
    fn a_branch_is_not_said_to_be_outside_the_history_of_a_branch_that_has_no_commit() {
        // The project is on a branch with no commit yet. Git cannot say whether the task's
        // commit is in its history; the cleanup said it was not.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        committed(Path::new(&rec.path), "feature.txt", "the work\n");
        worker_git(&repo, &["switch", "-q", "--orphan", "fresh"]);
        let removed = mgr.remove_copy_anyway(&repo, &rec).unwrap();
        let RemoveOutcome::Removed { branch_left: Some(said) } = &removed else { panic!("{removed:?}") };
        assert!(said.contains("was compared with no branch of the project's") && !said.contains("is not in"), "{said}");
        // No command ends the sentence, to be copied with its full stop.
        assert!(!said.trim_end().ends_with(&rec.branch), "{said}");
    }

    // The twelfth look (T-67).

    #[test]
    fn a_copy_with_no_branch_checked_out_is_kept_though_some_branch_holds_its_commit() {
        // The worker committed on a branch of its own and then checked that commit out
        // with no branch. A branch held the commit when the cleanup asked, so the copy
        // went; another git that deleted that branch in the same second (git lets it: no
        // checkout has the branch) left the commit with nothing (T-67). What is asked is
        // whether a branch is checked out there: git refuses to delete such a branch for
        // as long as the checkout stands.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        worker_git(copy, &["switch", "-q", "-c", "saved"]);
        committed(copy, "draft", "a draft\n");
        let draft = git::rev_parse_head(copy).unwrap();
        // With the branch checked out, git itself refuses to delete it, forced or not.
        assert!(git::run_git(&repo, &["branch", "-D", "saved"]).is_err());
        worker_git(copy, &["switch", "-q", "--detach"]);
        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        let RemoveOutcome::Kept { explanation, anyway_removes: true, .. } = &kept else { panic!("{kept:?}") };
        assert!(explanation.contains("no branch is checked out there") && explanation.contains("git switch"), "{explanation}");
        // What it says is what was asked: nothing of what would become of the commit,
        // which a tag or another checkout may hold.
        assert!(!explanation.contains("would go"), "{explanation}");
        assert!(copy.exists());
        // With the branch checked out again, the copy goes, and the branch stays.
        worker_git(copy, &["switch", "-q", "saved"]);
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
        still_held_by_a_branch(&repo, &draft);
    }

    #[test]
    fn what_is_said_of_a_branch_that_is_left_is_its_name_its_tip_and_what_was_compared() {
        // The worker switched to a branch of its own; the person committed something else
        // on the task's branch, from the project. The accept landed the worker's work,
        // and said the task's branch was left "with the copy's own commits", beside the
        // command that deletes them: they were the person's (T-67). Whose commits a
        // branch has, the board does not know, and does not say.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        worker_git(copy, &["switch", "-q", "-c", "feature"]);
        committed(copy, "feature.txt", "the work\n");
        worker_git(&repo, &["switch", "-q", &rec.branch]);
        committed(&repo, "separate-draft", "the person's own\n");
        let persons = git::rev_parse_head(&repo).unwrap();
        worker_git(&repo, &["switch", "-q", "main"]);
        assert!(matches!(mgr.accept_copy(&repo, &rec, "t").unwrap(), AcceptOutcome::Merged { nothing_landed: false, .. }));
        let removed = mgr.remove_copy(&repo, &rec).unwrap();
        let RemoveOutcome::Removed { branch_left: Some(said) } = &removed else { panic!("{removed:?}") };
        let short: String = persons.chars().take(10).collect();
        assert!(said.contains(&format!("{} is left: its last commit ({short}) is not in main's history", rec.branch)), "{said}");
        assert!(!said.contains("copy's own") && !said.contains("the board deletes"), "{said}");
        still_held_by_a_branch(&repo, &persons);
    }

    #[test]
    fn a_branch_is_not_said_to_be_outside_a_history_it_was_not_compared_with() {
        // The project has the task's own commit checked out, with no branch. Asked on the
        // person's word, the removal said the branch's tip was not in the project's
        // history: nothing had been compared, and `main` held it.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        committed(copy, "feature.txt", "the work\n");
        let work = git::rev_parse_head(copy).unwrap();
        worker_git(&repo, &["merge", "-q", "--ff-only", &rec.branch]);
        worker_git(&repo, &["checkout", "-q", "--detach", &work]);
        let removed = mgr.remove_copy_anyway(&repo, &rec).unwrap();
        let RemoveOutcome::Removed { branch_left: Some(said) } = &removed else { panic!("{removed:?}") };
        assert!(said.contains("was compared with no branch of the project's"), "{said}");
        assert!(!said.contains("is not in"), "{said}");
    }

    #[test]
    fn an_entry_only_marked_to_be_added_under_a_lent_name_is_said_as_an_entry() {
        // `git add -N` puts an entry in the index and no file: nothing of it would be
        // committed. The refusal stands (the name is lent), and said the file "would be
        // committed with its work". What is so of both is that the index has an entry.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit/local", &[("kit/local", "lent\n")]);
        let copy = Path::new(&rec.path);
        worker_git(copy, &["add", "-N", "-f", "--", "kit/local"]);
        assert!(mgr.diff_worktree(&repo, &rec).unwrap().withheld);
        let refused = mgr.accept_copy(&repo, &rec, "t").unwrap();
        let AcceptOutcome::CarriedPathsCommitted { message, paths } = &refused else { panic!("{refused:?}") };
        assert_eq!(paths, &["kit/local".to_owned()]);
        assert!(message.contains("the copy's index has entries under names that are only lent to the copy: kit/local"), "{message}");
        assert!(!message.contains("would be committed"), "{message}");
        // Taken out of the index by the worker, it is refused no more.
        worker_git(copy, &["--literal-pathspecs", "restore", "--staged", "--", "kit/local"]);
        assert!(!mgr.diff_worktree(&repo, &rec).unwrap().withheld);
    }

    #[test]
    fn an_entry_git_cannot_write_a_tree_of_under_a_lent_name_gets_the_refusal_and_not_gits_error() {
        // Two branches of the copy each committed a file under a lent name, and a merge of
        // them stopped there: the index has the name in conflict. The look made the
        // work's tree before it asked the index, and gave git's error.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit/local", &[("kit/local", "lent\n")]);
        let copy = Path::new(&rec.path);
        fs::write(copy.join("kit/local"), "one side\n").unwrap();
        worker_git(copy, &["add", "-f", "kit/local"]);
        worker_git(copy, &["commit", "-q", "-m", "one side"]);
        worker_git(copy, &["switch", "-q", "-c", "other", &rec.base_commit]);
        fs::create_dir_all(copy.join("kit")).unwrap();
        fs::write(copy.join("kit/local"), "the other side\n").unwrap();
        worker_git(copy, &["add", "-f", "kit/local"]);
        worker_git(copy, &["commit", "-q", "-m", "the other side"]);
        worker_git(copy, &["switch", "-q", &rec.branch]);
        let _ = git::run_git(copy, &["merge", "-q", "other"]);
        assert!(git::run_git_text(copy, &["ls-files", "--unmerged"]).unwrap().contains("kit/local"));
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.withheld, "{diff:?}");
        assert!(diff.notes.iter().any(|note| note.contains("under names that are only lent to the copy: kit/local")), "{:?}", diff.notes);
    }

    // The eleventh look (T-66).

    #[test]
    fn a_refused_accept_leaves_what_the_worker_staged_under_a_lent_name() {
        // `kit/local` is a lent name. The worker staged a draft under it (in the index
        // only), then made `kit` a file. The tree a look makes of the work adds `kit`,
        // which drops what was staged under it: asked of that tree, nothing was under a
        // lent name, so the look showed the work and the accept staged over the draft
        // before it refused for something else. The copy's own index is what is asked.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit/local", &[("kit/local", "baseline\n")]);
        let copy = Path::new(&rec.path);
        fs::write(copy.join("kit/local"), "index-only draft\n").unwrap();
        worker_git(copy, &["add", "-f", "kit/local"]);
        fs::remove_dir_all(copy.join("kit")).unwrap();
        fs::write(copy.join("kit"), "now a regular file\n").unwrap();

        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        assert!(diff.withheld, "{diff:?}");
        assert!(diff.notes.iter().any(|note| note.contains("under names that are only lent to the copy: kit/local")), "{:?}", diff.notes);
        let refused = mgr.accept_copy_shown(&repo, &rec, "finish", &look.name).unwrap();
        assert!(matches!(&refused, AcceptOutcome::CarriedPathsCommitted { paths, .. } if paths == &["kit/local".to_owned()]), "{refused:?}");
        assert_eq!(git::run_git_text(copy, &["show", ":kit/local"]).ok().as_deref(), Some("index-only draft"));
        // The one command the refusal prints is run from this very state. It was `git
        // restore --staged`, which drops an entry that is nowhere else: here, the draft.
        let AcceptOutcome::CarriedPathsCommitted { message, .. } = &refused else { unreachable!() };
        assert!(message.contains("git show :0:<file>") && !message.contains("restore"), "{message}");
        assert_eq!(git::run_git_text(copy, &["show", ":0:kit/local"]).unwrap(), "index-only draft");
        assert!(git::index_files_under(copy, &["kit/local".to_owned()]).unwrap().contains(&"kit/local".to_owned()));
        // With a name that begins like a stage of git's (`1:fixture`), `git show :<file>`
        // asked for stage 1 of `fixture` (T-74): the stage is named.
        {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "1:fixture", &[("1:fixture", "lent\n")]);
            let copy = Path::new(&rec.path);
            fs::write(copy.join("1:fixture"), "a staged draft\n").unwrap();
            worker_git(copy, &["add", "-f", "1:fixture"]);
            let refused = mgr.accept_copy(&repo, &rec, "t").unwrap();
            let AcceptOutcome::CarriedPathsCommitted { message, paths } = &refused else { panic!("{refused:?}") };
            assert_eq!(paths, &["1:fixture".to_owned()]);
            assert!(message.contains("git show :0:<file>"), "{message}");
            assert_eq!(git::run_git_text(copy, &["show", ":0:1:fixture"]).unwrap(), "a staged draft");
            assert!(git::run_git_text(copy, &["show", ":1:fixture"]).is_err());
        }
        // And the copy is not removed over it either.
        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(matches!(&kept, RemoveOutcome::Kept { blocking_paths, .. } if blocking_paths == &["kit/local".to_owned()]), "{kept:?}");
        assert_eq!(git::run_git_text(copy, &["show", ":kit/local"]).ok().as_deref(), Some("index-only draft"));
    }

    #[test]
    fn a_file_moved_and_marked_to_be_added_goes_from_its_old_name() {
        // `mv app.txt new.txt` and `git add -N new.txt`: git's status says one thing of
        // the two, "app.txt is now new.txt". The name that went was dropped as that line
        // was read, so the look and the accept both added `new.txt` and left `app.txt` in
        // the project. Each is listed by itself: one that went, one that came.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        fs::rename(copy.join("app.txt"), copy.join("new.txt")).unwrap();
        worker_git(copy, &["add", "-N", "new.txt"]);
        let mut shown = shown_to_be_done(&mgr, &repo, &rec);
        shown.sort();
        let moved = shown == [('R', "new.txt".to_owned())];
        let went_and_came = shown == [('A', "new.txt".to_owned()), ('D', "app.txt".to_owned())];
        assert!(moved || went_and_came, "{shown:?}");
        let look = mgr.look_name(&repo, &rec).unwrap();
        assert!(matches!(mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap(), AcceptOutcome::Merged { .. }));
        assert!(!repo.join("app.txt").exists(), "the file the worker moved away is still in the project");
        assert!(repo.join("new.txt").is_file());
    }

    #[test]
    fn a_lent_file_that_cannot_be_read_is_not_said_to_have_changed() {
        // Two lent files with the very same bytes and mode, written at different moments,
        // neither of which can be read. The look said the one in the copy had changed: it
        // could not know. It is said as what could not be compared.
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit", &[("kit/local", "the same bytes\n")]);
        let copy = Path::new(&rec.path);
        fs::File::options().write(true).open(copy.join("kit/local")).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        for at in [repo.join("kit/local"), copy.join("kit/local")] {
            fs::set_permissions(at, fs::Permissions::from_mode(0o000)).unwrap();
        }
        let unreadable = fs::read(copy.join("kit/local")).is_err();
        let look = mgr.look(&repo, &rec);
        for at in [repo.join("kit/local"), copy.join("kit/local")] {
            fs::set_permissions(at, fs::Permissions::from_mode(0o644)).unwrap();
        }
        // (Who runs these tests as the system's own account reads anything.)
        if unreadable {
            let (look, diff) = look.unwrap();
            assert!(look.lent_changed.is_empty(), "{:?}", look.lent_changed);
            assert_eq!(look.lent_not_looked_at, ["kit/local".to_owned()]);
            assert!(diff.notes.iter().any(|note| note.contains("read to be compared: kit/local")), "{:?}", diff.notes);
            assert!(diff.notes.iter().all(|note| !note.contains("not as the project has them now")), "{:?}", diff.notes);
        }
    }

    #[test]
    fn the_hint_names_only_files_the_picture_shows_as_changed() {
        // The project changed `app.txt` after the copy was made; the worker never touched
        // it, and its old text in the copy happens to be a lent file's bytes. The worker
        // added one file. The hint compared the project's commit with the copy's tree, so
        // it named `app.txt` as a file "in its work" though the picture showed only the
        // new file and the accept left the project's `app.txt` as it was.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit", &[("kit/fixture", "line1\nline2\n")]);
        let copy = Path::new(&rec.path);
        committed(&repo, "app.txt", "line1\nline2\nand the project's own line\n");
        fs::write(copy.join("feature"), "new\n").unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert_eq!(diff.files.len(), 1, "{:?}", diff.files);
        assert!(diff.notes.iter().all(|note| !note.contains("the same bytes")), "{:?}", diff.notes);
    }

    // The tenth look (T-64).

    /// Commits `body` at `path` in a checkout.
    fn committed(dir: &Path, path: &str, body: &str) {
        fs::write(dir.join(path), body).unwrap();
        worker_git(dir, &["--literal-pathspecs", "add", "--", path]);
        worker_git(dir, &["commit", "-q", "-m", path]);
    }

    /// A project that lends `names`, with `lent` files in its folder, and a copy of it.
    fn lends(tmp: &Path, names: &str, lent: &[(&str, &str)]) -> (PathBuf, WorktreeManager, WorktreeRecord) {
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        committed(&repo, ".worktreeinclude", names);
        for (name, body) in lent {
            let at = repo.join(name);
            fs::create_dir_all(at.parent().unwrap()).unwrap();
            fs::write(at, body).unwrap();
        }
        let mgr = WorktreeManager::new(tmp.join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        (repo, mgr, rec)
    }

    #[test]
    fn nothing_a_merge_setting_drops_is_deleted_with_a_branch_or_a_copy() {
        // T-62's case, with T-64's one ordinary change more, and T-66's. On the task's
        // branch the worker took a line out of the changelog and set VERSION to 2; then,
        // on no branch, wrote a report, which is what was looked at and accepted. The
        // project corrected the line and set VERSION to 2 itself, and merges its changelog
        // with `union`, which keeps the project's line.
        //
        // The cleanup went by what a merge of the branch would do (it changes nothing),
        // then also by a commit of the project's that looked like its merge (the VERSION
        // one), then by which commit the board had landed: each time it deleted the only
        // thing that held a worker's change. The board deletes no branch that git itself
        // would not, and removes no checkout whose commit no branch holds.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        committed(&repo, "CHANGELOG", "first\nobsolete\nlast\n");
        committed(&repo, ".gitattributes", "CHANGELOG merge=union\n");
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        committed(copy, "CHANGELOG", "first\nlast\n");
        committed(copy, "VERSION", "2\n");
        let draft = git::rev_parse_head(copy).unwrap();
        worker_git(copy, &["switch", "-q", "--detach", &rec.base_commit]);
        committed(copy, "report", "reviewed\n");
        let report = git::rev_parse_head(copy).unwrap();
        committed(&repo, "CHANGELOG", "first\nobsolete with corrected spelling\nlast\n");
        committed(&repo, "VERSION", "2\n");
        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        assert!(!diff.patch.contains("obsolete"), "{}", diff.patch);
        assert!(matches!(mgr.accept_copy_shown(&repo, &rec, "report", &look.name).unwrap(), AcceptOutcome::Merged { nothing_landed: false, .. }));
        // The report's own commit is on no branch: the copy is kept for it, and says so.
        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(matches!(&kept, RemoveOutcome::Kept { explanation, anyway_removes: true, .. } if explanation.contains("no branch is checked out there")), "{kept:?}");
        still_held_by_a_branch(&repo, &draft);
        // Given a branch, the copy goes; both branches stay.
        worker_git(copy, &["switch", "-q", "-c", "report"]);
        let removed = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(matches!(&removed, RemoveOutcome::Removed { branch_left: Some(_) }), "{removed:?}");
        still_held_by_a_branch(&repo, &draft);
        still_held_by_a_branch(&repo, &report);
        assert!(fs::read_to_string(repo.join("CHANGELOG")).unwrap().contains("corrected spelling"));
    }

    #[test]
    fn a_later_commit_that_a_look_did_not_show_is_not_deleted_with_the_branch() {
        // The one look showed an added file. Afterwards the worker committed the
        // changelog's line away; `union` keeps the project's line, so the merged picture,
        // and with it the look's name, stayed the same. The accept by that name landed the
        // file, took the later commit for "the commit that was shown and landed", and
        // deleted its branch (T-66). The picture's name says what goes into the project;
        // it never said which commit of the copy was looked at.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        committed(&repo, "CHANGELOG", "first\nobsolete\nlast\n");
        committed(&repo, ".gitattributes", "CHANGELOG merge=union\n");
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        committed(&repo, "CHANGELOG", "first\nobsolete with corrected spelling\nlast\n");
        committed(copy, "feature", "new\n");
        let look = mgr.look_name(&repo, &rec).unwrap();
        committed(copy, "CHANGELOG", "first\nlast\n");
        let later = git::rev_parse_head(copy).unwrap();
        assert!(matches!(mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap(), AcceptOutcome::Merged { .. }));
        assert!(fs::read_to_string(repo.join("CHANGELOG")).unwrap().contains("corrected spelling"));
        let removed = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(matches!(&removed, RemoveOutcome::Removed { branch_left: Some(_) }), "{removed:?}");
        still_held_by_a_branch(&repo, &later);
    }

    #[test]
    fn a_landed_copy_goes_whatever_the_project_has_committed_since() {
        // An ignored build file kept the copy at the accept. Many commits of the
        // project's later the build file is gone and the copy is asked about again. A
        // search through the project's newest commits said, of a landing further back,
        // "no commit there is that merge", which was untrue. Nothing is searched and
        // nothing of the kind is said: the copy goes, and its branch stays with its
        // commits.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "", &[]);
        let copy = Path::new(&rec.path);
        committed(copy, "thing", "new work\n");
        let work = git::rev_parse_head(copy).unwrap();
        committed(&repo, "main_only", "other\n");
        fs::write(repo.join(".git/info/exclude"), "build.out\n").unwrap();
        fs::write(copy.join("build.out"), "generated\n").unwrap();
        assert!(matches!(mgr.accept_copy(&repo, &rec, "done").unwrap(), AcceptOutcome::Merged { nothing_landed: false, .. }));
        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(matches!(&kept, RemoveOutcome::Kept { blocking_paths, .. } if blocking_paths == &["build.out".to_owned()]), "{kept:?}");
        fs::remove_file(copy.join("build.out")).unwrap();
        for at in 0..12 {
            committed(&repo, "progress", &format!("{at}\n"));
        }
        let removed = mgr.remove_copy(&repo, &rec).unwrap();
        let RemoveOutcome::Removed { branch_left: Some(said) } = &removed else { panic!("{removed:?}") };
        assert!(said.contains("is not in main's history") && said.contains("git branch -D "), "{said}");
        still_held_by_a_branch(&repo, &work);
    }

    #[test]
    fn a_file_made_into_a_folder_is_taken_out_by_its_name_and_what_is_lent_under_it_is_not_staged() {
        // `kit/local` is a lent name. The worker had a file `kit`, and made it a folder
        // with the lent `kit/local` and work of its own in it. The look told git to add
        // `kit`, which is a folder now: everything under it went in, the lent file too.
        // The work was withheld for a file "staged" that the worker had not staged, the
        // command it was given failed, and a filter of the project's was handed the lent
        // file by the board.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit/local\n", &[("kit/local", "lent, and private\n")]);
        let copy = Path::new(&rec.path);
        fs::remove_file(copy.join("kit/local")).unwrap();
        fs::remove_dir(copy.join("kit")).unwrap();
        committed(copy, "kit", "layout one\n");
        fs::remove_file(copy.join("kit")).unwrap();
        fs::create_dir(copy.join("kit")).unwrap();
        fs::write(copy.join("kit/local"), "lent, and private\n").unwrap();
        fs::write(copy.join("kit/work"), "new work\n").unwrap();
        let ran = tmp.path().join("the-filter-ran");
        fs::write(repo.join(".git/info/attributes"), "kit/local filter=audit\n").unwrap();
        worker_git(&repo, &["config", "filter.audit.clean", &format!("echo called >> '{}'; cat", ran.display())]);

        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        assert!(!diff.withheld, "{:?}", diff.notes);
        assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('A', "kit/work".to_owned())]);
        assert!(!ran.exists(), "the board handed the lent file to a filter of the project's");
        assert_eq!(git::run_git_text(copy, &["diff", "--cached", "--name-only"]).unwrap(), "");
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(fs::read_to_string(repo.join("kit/work")).unwrap(), "new work\n");
        assert_eq!(git::run_git_text(&repo, &["ls-files", "kit"]).unwrap(), "kit/work");
        assert!(!ran.exists());
    }

    #[test]
    fn a_lent_link_whose_name_is_not_text_is_compared_byte_for_byte() {
        // A lent link holds four bytes that are no text. A file with exactly those bytes
        // was not found, and one with another byte in the odd one's place was: both the
        // length and the bytes had been read as text, with a mark put for what is not.
        use std::os::unix::ffi::OsStrExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("kit")).unwrap();
        init_repo(&repo);
        committed(&repo, ".worktreeinclude", "kit\n");
        let name = b"caf\xe9";
        std::os::unix::fs::symlink(std::ffi::OsStr::from_bytes(name), repo.join("kit/label")).unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        assert_eq!(fs::read_link(copy.join("kit/label")).unwrap().as_os_str().as_bytes(), name);
        fs::write(copy.join("example"), name).unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.notes.iter().any(|note| note.contains("example (the same bytes as the lent kit/label)")), "{:?}", diff.notes);
        fs::write(copy.join("example"), String::from_utf8_lossy(name).as_bytes()).unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.notes.iter().all(|note| !note.contains("the same bytes")), "{:?}", diff.notes);
    }

    #[test]
    fn a_lent_file_taken_away_or_made_a_folder_in_the_copy_is_said() {
        // The look walked the copy's lent files only: one that was no longer there, or
        // was a folder now, was compared with nothing, and "has changed nothing yet".
        for how in ["taken away", "made a folder"] {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends(tmp.path(), "kit\n", &[("kit/sub/n", "ABCD")]);
            let copy = Path::new(&rec.path);
            assert!(mgr.diff_worktree(&repo, &rec).unwrap().notes.is_empty());
            fs::remove_file(copy.join("kit/sub/n")).unwrap();
            if how == "made a folder" {
                fs::create_dir(copy.join("kit/sub/n")).unwrap();
            }
            let diff = mgr.diff_worktree(&repo, &rec).unwrap();
            assert!(diff.files.is_empty() && !diff.withheld, "{how}: {diff:?}");
            assert!(
                diff.notes.iter().any(|note| note.contains("kit/sub/n") && note.contains("not as the project has them now")),
                "{how}: {:?}",
                diff.notes
            );
        }
    }

    #[test]
    fn lent_names_that_lie_inside_one_another_are_looked_at_once() {
        // `kit` and `kit/sub` are both lent. Each file under `kit/sub` was looked at
        // twice: 150 changed files used up the 256 that a look reads, and 44 were said
        // not to have been read, though every one had been.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "kit\nkit/sub\n", &[("kit/sub/n", "ABCD")]);
        let copy = Path::new(&rec.path);
        for at in 0..150 {
            let file = format!("kit/sub/n{at}");
            fs::write(repo.join(&file), "AA").unwrap();
            fs::write(copy.join(&file), "BB").unwrap();
            fs::File::options().write(true).open(copy.join(&file)).unwrap().set_modified(std::time::UNIX_EPOCH).unwrap();
        }
        let look = mgr.look_name(&repo, &rec).unwrap();
        assert_eq!((look.lent_changed.len(), look.lent_not_read_for_changes), (150, 0));
    }

    #[test]
    fn a_file_under_a_lent_name_is_refused_for_the_name_and_not_called_the_lent_file() {
        // The project had lent `local`, then published it; the worker took that; both
        // took a later rename of it to `reference`. The worker brought the published file
        // back under its old name, which is a lent name once more. The refusal said that
        // "files that are only lent to the copy are staged": that file is not the lent
        // one. What is so, and is said: the name is lent, and a file is staged under it.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends(tmp.path(), "local\n", &[("local", "private first\n")]);
        let copy = Path::new(&rec.path);
        committed(&repo, "local", "public release\n");
        fs::remove_file(copy.join("local")).unwrap();
        worker_git(copy, &["merge", "-q", "--ff-only", "main"]);
        let public = git::rev_parse_head(copy).unwrap();
        worker_git(&repo, &["mv", "local", "reference"]);
        worker_git(&repo, &["commit", "-q", "-m", "renamed"]);
        worker_git(copy, &["merge", "-q", "--ff-only", "main"]);
        worker_git(copy, &["restore", &format!("--source={public}"), "--staged", "--worktree", "--", "local"]);
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.withheld, "{diff:?}");
        let refused = mgr.accept_copy(&repo, &rec, "t").unwrap();
        let AcceptOutcome::CarriedPathsCommitted { message, paths } = &refused else { panic!("{refused:?}") };
        assert_eq!(paths, &["local".to_owned()]);
        assert!(message.contains("the copy's index has entries under names that are only lent to the copy"), "{message}");
        assert!(message.contains("whatever is under it") && !message.contains("files that are only lent to the copy are staged"), "{message}");
        // Taken out of the index by the worker, it is refused no more.
        worker_git(copy, &["--literal-pathspecs", "restore", "--staged", "--", "local"]);
        assert!(!mgr.diff_worktree(&repo, &rec).unwrap().withheld);
    }

    // The eighth look (T-60).

    #[test]
    fn work_that_landed_once_and_was_taken_back_is_landed_again_and_its_copy_is_not_removed_as_done() {
        // Two copies end at one commit. The first is accepted; its landing is reverted in
        // the project; the second is looked at (it shows the file to come) and accepted.
        // The accept found the commit named by a landing, said "merged", changed nothing,
        // and removed the copy and its branch: the work was in no branch any more. That a
        // commit landed once does not say its work is in the project now.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let one = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let two = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        fs::write(Path::new(&one.path).join("feature"), "needed\n").unwrap();
        worker_git(Path::new(&one.path), &["add", "feature"]);
        worker_git(Path::new(&one.path), &["commit", "-q", "-m", "the feature"]);
        worker_git(Path::new(&two.path), &["merge", "-q", "--ff-only", &one.branch]);
        assert!(matches!(mgr.accept_copy(&repo, &one, "t").unwrap(), AcceptOutcome::Merged { .. }));
        worker_git(&repo, &["revert", "--no-edit", "HEAD"]);
        assert!(!repo.join("feature").exists());

        let before = git::rev_parse_head(&repo).unwrap();
        assert_eq!(shown_to_be_done(&mgr, &repo, &two), [('A', "feature".to_owned())]);
        let look = mgr.look_name(&repo, &two).unwrap();
        let outcome = mgr.accept_copy_shown(&repo, &two, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(done_to_the_project(&repo, &before), [('A', "feature".to_owned())]);
        assert_eq!(fs::read_to_string(repo.join("feature")).unwrap(), "needed\n");
        // A landing line in a commit says nothing by itself: a commit of the person's that
        // names another copy's work does not make that work the project's.
        let three = mgr.create_copy(&repo, "demo", "T-3", None).unwrap();
        fs::write(Path::new(&three.path).join("more"), "more\n").unwrap();
        worker_git(Path::new(&three.path), &["add", "more"]);
        worker_git(Path::new(&three.path), &["commit", "-q", "-m", "more"]);
        let work = git::rev_parse_head(Path::new(&three.path)).unwrap();
        worker_git(&repo, &["commit", "-q", "--allow-empty", "-m", &format!("a note\n\n{}{work}", git::LANDED)]);
        let removed = mgr.remove_copy(&repo, &three).unwrap();
        assert!(matches!(&removed, RemoveOutcome::Removed { branch_left: Some(_) }), "{removed:?}");
        still_held_by_a_branch(&repo, &work);
    }

    #[test]
    fn a_lent_name_that_begins_with_a_colon_is_a_name() {
        // A lent file called `:draft`, which the project then published and the worker
        // took and edited. Asked of git as a path, a name that begins with a colon was
        // read as an instruction, the file was not found in the common commit, and the
        // worker's edit to a published file was still called lent (T-60's owner's list).
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), ":draft\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), ":draft\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
        fs::write(repo.join(":draft"), "private draft\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        assert!(copy.join(":draft").is_file(), "{:?}", rec.carried_paths);
        fs::write(repo.join(".gitignore"), "").unwrap();
        fs::write(repo.join(":draft"), "published revision\n").unwrap();
        worker_git(&repo, &["--literal-pathspecs", "add", ".gitignore", ":draft"]);
        worker_git(&repo, &["commit", "-q", "-m", "publish it"]);
        worker_git(copy, &["merge", "-q", "--ff-only", "main"]);
        fs::write(copy.join(":draft"), "an ordinary edit after it was published\n").unwrap();

        let before = git::rev_parse_head(&repo).unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(!diff.withheld && diff.conflicts.is_empty(), "{diff:?}");
        assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('M', ":draft".to_owned())]);
        let look = mgr.look_name(&repo, &rec).unwrap();
        assert!(matches!(mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap(), AcceptOutcome::Merged { .. }));
        assert_eq!(done_to_the_project(&repo, &before), [('M', ":draft".to_owned())]);
    }

    #[test]
    fn a_file_whose_name_reads_as_a_pattern_is_staged_as_that_file() {
        // Files of the work called `[id].txt`, `:notes` and `*.md`. Handed to git as
        // patterns they named other files, or none: a look of work with a file called
        // `:notes` failed, and `*.md` would have reached for an ignored file beside it.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "kept.md\n").unwrap();
        worker_git(&repo, &["add", ".gitignore"]);
        worker_git(&repo, &["commit", "-q", "-m", "an ignored file"]);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        for name in ["[id].txt", ":notes", "*.md"] {
            fs::write(copy.join(name), format!("in {name}\n")).unwrap();
        }
        fs::write(copy.join("kept.md"), "ignored, and not the work's\n").unwrap();
        let before = git::rev_parse_head(&repo).unwrap();
        let shown = shown_to_be_done(&mgr, &repo, &rec);
        assert_eq!(shown, [('A', "*.md".to_owned()), ('A', ":notes".to_owned()), ('A', "[id].txt".to_owned())]);
        let look = mgr.look_name(&repo, &rec).unwrap();
        assert!(matches!(mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap(), AcceptOutcome::Merged { .. }));
        assert_eq!(done_to_the_project(&repo, &before), shown);
    }

    #[test]
    fn one_published_file_of_a_lent_folder_leaves_the_rest_of_it_lent() {
        // The project lent a folder and then published one file of it; the worker took
        // that commit and edited another file of the folder, which is lent still. The
        // whole folder had gone out of what is compared and kept: the look said nothing,
        // the accept removed the copy, and the worker's edit went with it; and a copy of
        // that file under another name was shown and landed.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(repo.join("kit")).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "kit/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "kit/\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
        fs::write(repo.join("kit/public"), "to be published\n").unwrap();
        fs::write(repo.join("kit/draft"), "an unpublished draft\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        assert!(copy.join("kit/draft").is_file(), "{:?}", rec.carried_paths);
        worker_git(&repo, &["add", "-f", "kit/public"]);
        worker_git(&repo, &["commit", "-q", "-m", "publish one of them"]);
        worker_git(copy, &["merge", "-q", "--ff-only", "main"]);

        // A copy of the draft under another name: its very bytes, said as a hint.
        fs::write(copy.join("example"), "an unpublished draft\n").unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(!diff.withheld, "{diff:?}");
        assert!(diff.notes.iter().any(|note| note.contains("example (the same bytes as the lent kit/draft)")), "{:?}", diff.notes);
        fs::remove_file(copy.join("example")).unwrap();

        // The draft edited in the copy, and other work: said to be left out, and the copy
        // is kept for it once the work has landed.
        fs::write(copy.join("kit/draft"), "the draft, edited by the worker\n").unwrap();
        fs::write(copy.join("app.txt"), "line1\nthe work\n").unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.notes.iter().any(|note| note.contains("kit/draft") && note.contains("left out of the work")), "{:?}", diff.notes);
        assert!(!diff.patch.contains("edited by the worker"), "{}", diff.patch);
        assert!(matches!(mgr.accept_copy(&repo, &rec, "t").unwrap(), AcceptOutcome::Merged { .. }));
        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(
            matches!(&kept, RemoveOutcome::Kept { blocking_paths, .. } if blocking_paths.iter().any(|path| path == "kit/draft")),
            "{kept:?}"
        );
        assert_eq!(fs::read_to_string(copy.join("kit/draft")).unwrap(), "the draft, edited by the worker\n");
        // And the published file is the project's: it is where git put it.
        assert_eq!(fs::read_to_string(copy.join("kit/public")).unwrap(), "to be published\n");
    }

    #[test]
    fn work_beside_a_template_with_a_lent_files_bytes_is_never_refused_for_them() {
        // A tracked template with the very bytes of a lent file (`.env.example` beside
        // `.env.local`, before anyone has filled the local one in). The project then
        // changed the template, so the copy has it in its older form: the work was
        // refused for a file the worker never touched. So too when the worker renamed the
        // template, or made a copy of it. Nothing is refused for the same bytes now: at
        // most they are said, which is true of them.
        for what in ["the project changed it", "the worker renamed it", "the worker copied it"] {
            let tmp = tempfile::tempdir().unwrap();
            let repo = tmp.path().join("repo");
            fs::create_dir_all(&repo).unwrap();
            init_repo(&repo);
            fs::write(repo.join(".env.example"), "NAME=\nTOKEN=\n").unwrap();
            fs::write(repo.join(".gitignore"), ".env.local\n").unwrap();
            fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
            worker_git(&repo, &["add", ".env.example", ".gitignore", ".worktreeinclude"]);
            worker_git(&repo, &["commit", "-q", "-m", "a template, and a lent file"]);
            fs::write(repo.join(".env.local"), "NAME=\nTOKEN=\n").unwrap();
            let mgr = WorktreeManager::new(tmp.path().join("copies"));
            let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
            let copy = Path::new(&rec.path);
            assert!(rec.carried_paths.contains(&".env.local".to_owned()), "{:?}", rec.carried_paths);
            fs::write(copy.join("app.txt"), "line1\nthe work\n").unwrap();
            match what {
                "the project changed it" => {
                    fs::write(repo.join(".env.example"), "NAME=\nTOKEN=\nREGION=\n").unwrap();
                    worker_git(&repo, &["commit", "-q", "-am", "one more"]);
                }
                "the worker renamed it" => worker_git(copy, &["mv", ".env.example", ".env.sample"]),
                _ => {
                    fs::copy(copy.join(".env.example"), copy.join("docs.env")).unwrap();
                }
            }
            let diff = mgr.diff_worktree(&repo, &rec).unwrap();
            assert!(!diff.withheld && diff.conflicts.is_empty(), "{what}: {:?} {:?}", diff.notes, diff.conflicts);
            let look = mgr.look_name(&repo, &rec).unwrap();
            let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
            assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{what}: {outcome:?}");
        }
    }

    /// A measurement, not a check: what a look costs when a large folder is lent.
    #[test]
    #[ignore = "a measurement; run by name"]
    fn measure_a_look_with_twenty_thousand_lent_files() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "deps/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "deps/\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
        for folder in 0..200 {
            let at = repo.join(format!("deps/pkg{folder}"));
            fs::create_dir_all(&at).unwrap();
            for file in 0..100 {
                fs::write(at.join(format!("f{file}.js")), format!("module.exports = {};\n", folder * 100 + file)).unwrap();
            }
        }
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let made = std::time::Instant::now();
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let made = made.elapsed();
        let copy = Path::new(&rec.path);
        for file in 0..50 {
            fs::write(copy.join(format!("work{file}.js")), format!("export const n = {file};\n")).unwrap();
        }
        let first = std::time::Instant::now();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        let first = first.elapsed();
        let again = std::time::Instant::now();
        let _ = mgr.diff_worktree(&repo, &rec).unwrap();
        let again = again.elapsed();
        let accepted = std::time::Instant::now();
        let outcome = mgr.accept_copy(&repo, &rec, "t").unwrap();
        let accepted = accepted.elapsed();
        println!(
            "20,000 lent files, 50 new files of the work: the copy made in {made:?}; a look {first:?}, again {again:?} ({} files shown, withheld {}); an accept {accepted:?} ({})",
            diff.files.len(),
            diff.withheld,
            matches!(outcome, AcceptOutcome::Merged { .. })
        );
    }

    #[test]
    fn the_hint_compares_a_lent_file_whatever_its_size_its_depth_or_its_kind() {
        // The bytes of a lent file of a little over four megabytes, of one sixteen folders
        // down, and the target of a lent link, each copied under another name: the
        // comparing left them out and said nothing (T-60). Each is said.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let deep = "kit/a/b/c/d/e/f/g/h/i/j/k/l/m/n/o/p";
        fs::create_dir_all(repo.join(deep)).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "kit/\nlarge.local\nlink.local\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "kit/\nlarge.local\nlink.local\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend them"]);
        let large: Vec<u8> = (0..4_194_305_u32).map(|at| (at % 251) as u8).collect();
        fs::write(repo.join("large.local"), &large).unwrap();
        fs::write(repo.join(deep).join("draft"), "seventeen down\n").unwrap();
        std::os::unix::fs::symlink("README.md", repo.join("link.local")).unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        assert!(copy.join(deep).join("draft").is_file() && copy.join("large.local").is_file(), "{:?}", rec.carried_paths);
        assert!(rec.carried_paths.contains(&"link.local".to_owned()), "{:?}", rec.carried_paths);

        for (held_at, lent) in [("export", "large.local"), ("example", "draft"), ("export.link", "link.local")] {
            match held_at {
                "export" => fs::write(copy.join(held_at), &large).unwrap(),
                "example" => fs::write(copy.join(held_at), "seventeen down\n").unwrap(),
                _ => std::os::unix::fs::symlink("README.md", copy.join(held_at)).unwrap(),
            }
            let diff = mgr.diff_worktree(&repo, &rec).unwrap();
            assert!(!diff.withheld, "{held_at}: {:?} {:?}", diff.files, diff.notes);
            assert!(
                diff.notes.iter().any(|note| note.starts_with("Look before you accept") && note.contains(held_at) && note.contains(lent)),
                "{held_at}: {:?}",
                diff.notes
            );
            fs::remove_file(copy.join(held_at)).unwrap();
        }
    }

    #[test]
    fn a_file_with_the_same_bytes_is_said_as_that_and_no_more_and_an_empty_one_is_not_said() {
        // Two files made apart with the same bytes cannot be told from a copy of the lent
        // one (T-58 6). The note says the bytes are the same, and that the board cannot
        // tell: not that the file is the person's, and not that it conflicts. An empty
        // file is the same as nothing.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends_a_file_in_a_folder(tmp.path());
        let copy = Path::new(&rec.path);
        fs::write(copy.join("empty.txt"), "").unwrap();
        fs::write(copy.join("app.txt"), "line1\nthe work\n").unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(!diff.withheld && diff.conflicts.is_empty() && diff.notes.is_empty(), "{diff:?}");
        fs::write(copy.join("fixture.txt"), "an unpublished paragraph\nand another\n").unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(!diff.withheld && diff.conflicts.is_empty(), "{diff:?}");
        assert_eq!(diff.files.len(), 3, "{:?}", diff.files);
        let all = diff.notes.join(" ");
        assert!(all.contains("fixture.txt (the same bytes as the lent old/editorial.local)"), "{all}");
        assert!(all.contains("cannot tell") && all.contains("refuses nothing"), "{all}");
        assert!(!all.contains("conflicts with the project") && !all.contains("empty.txt"), "{all}");
        assert!(matches!(mgr.accept_copy(&repo, &rec, "t").unwrap(), AcceptOutcome::Merged { .. }));
    }

    #[test]
    fn a_lent_file_the_project_came_to_track_is_the_projects_file_once_the_copy_took_it() {
        // The project published a file it had lent; the worker took the project's commits
        // and edited the file. Left unstaged, the edit was not in the look ("changed
        // nothing yet") and the task was finished without it; staged or committed, it was
        // refused as "only lent"; and after an accept of other work the cleanup deleted
        // the tracked file from the copy (T-56 3).
        for how in ["unstaged", "staged", "committed", "untouched"] {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = lends_a_file_in_a_folder(tmp.path());
            let copy = Path::new(&rec.path);
            fs::write(repo.join(".gitignore"), "").unwrap();
            fs::write(repo.join("old/editorial.local"), "the published text\n").unwrap();
            worker_git(&repo, &["add", ".gitignore", "old/editorial.local"]);
            worker_git(&repo, &["commit", "-q", "-m", "publish it"]);
            worker_git(copy, &["merge", "-q", "--ff-only", "main"]);
            assert_eq!(fs::read_to_string(copy.join("old/editorial.local")).unwrap(), "the published text\n");
            if how == "untouched" {
                fs::write(copy.join("README.md"), "# demo, read again\n").unwrap();
            } else {
                fs::write(copy.join("old/editorial.local"), "the published text, edited by the worker\n").unwrap();
            }
            match how {
                "staged" => worker_git(copy, &["add", "old/editorial.local"]),
                "committed" => worker_git(copy, &["commit", "-q", "-am", "edited"]),
                _ => {}
            }
            let changed = if how == "untouched" { "README.md" } else { "old/editorial.local" };
            let before = git::rev_parse_head(&repo).unwrap();
            let diff = mgr.diff_worktree(&repo, &rec).unwrap();
            assert!(!diff.withheld && diff.conflicts.is_empty(), "{how}: {diff:?}");
            assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('M', changed.to_owned())], "{how}");
            let look = mgr.look_name(&repo, &rec).unwrap();
            let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
            assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{how}: {outcome:?}");
            assert_eq!(done_to_the_project(&repo, &before), [('M', changed.to_owned())], "{how}");
            // The cleanup leaves the project's file alone, and the copy goes.
            let removed = mgr.remove_copy(&repo, &rec).unwrap();
            assert!(matches!(removed, RemoveOutcome::Removed { .. }), "{how}: {removed:?}");
        }
    }

    #[test]
    fn no_merge_is_run_for_work_that_holds_a_loan() {
        // A merge driver sees the files it merges and may print them (a validator printed
        // the line of a staged loan it could not read: T-56 2). Whether the work holds a
        // loan is decided before any merge is run, and none is run for work that does.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let ran = tmp.path().join("the-driver-ran");
        fs::write(repo.join(".gitignore"), "!editorial.txt\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "editorial.txt\n").unwrap();
        fs::write(repo.join(".gitattributes"), "* merge=telltale\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", ".worktreeinclude", ".gitattributes"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
        worker_git(&repo, &["config", "merge.telltale.driver", &format!("cat %B >> '{}'; exit 1", ran.display())]);
        fs::write(repo.join("editorial.txt"), "an unpublished paragraph\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        worker_git(copy, &["add", "-A"]);
        // The project publishes another version under the name: a merge would run the driver.
        fs::write(repo.join("editorial.txt"), "the public version\n").unwrap();
        worker_git(&repo, &["add", "editorial.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "publish it"]);

        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.withheld, "{diff:?}");
        let _ = mgr.accept_copy(&repo, &rec, "t");
        assert!(!ran.exists(), "a merge was run: {}", fs::read_to_string(&ran).unwrap_or_default());
        let all: String = diff.notes.join(" ") + &diff.conflicts.join(" ");
        assert!(!all.contains("unpublished"), "{all}");
    }

    #[test]
    fn a_lent_file_that_was_changed_in_the_copy_is_said_to_be_left_out() {
        // A lent file is never part of the work, and that is not kept quiet when the worker
        // changed it: the look says it is left out, by its name and no more.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = lends_a_file_in_a_folder(tmp.path());
        let copy = Path::new(&rec.path);
        fs::write(copy.join("old/editorial.local"), "changed by the worker\n").unwrap();
        fs::write(copy.join("app.txt"), "line1\nthe work\n").unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(!diff.withheld && diff.conflicts.is_empty(), "{diff:?}");
        assert!(
            diff.notes.iter().any(|note| note.contains("old/editorial.local") && note.contains("left out")),
            "{:?}",
            diff.notes
        );
        assert!(!diff.patch.contains("changed by the worker"), "{}", diff.patch);
        assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('M', "app.txt".to_owned())]);
    }

    #[test]
    fn an_edit_to_a_file_the_project_published_is_work_wherever_a_merge_carries_it() {
        // The project came to track `editorial.txt`, which it had lent; the worker took
        // that commit, edited the file and staged it; the project then renamed the file.
        // The copy has the project's file, by a commit both have: the edit is the worker's
        // work on it, and is shown under the name the merge carries it to. (After the
        // sixth look this was refused as a loan; after the seventh, the same edit left
        // unstaged was left out of the look. A file is the project's once the copy has
        // taken it through the project's own commits: T-58, "what held".)
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "editorial.txt\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "editorial.txt\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
        worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
        fs::write(repo.join("editorial.txt"), "a draft of the person's\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        assert!(rec.carried_paths.contains(&"editorial.txt".to_owned()), "{:?}", rec.carried_paths);
        // The project publishes a version of it.
        fs::write(repo.join(".gitignore"), "").unwrap();
        fs::write(repo.join("editorial.txt"), "the public version\nwith a second line\nand a third\n").unwrap();
        worker_git(&repo, &["add", ".gitignore", "editorial.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "publish it"]);
        // The worker takes that, edits the published file, and stages all.
        worker_git(copy, &["merge", "-q", "--ff-only", "main"]);
        fs::write(copy.join("editorial.txt"), "the public version\nwith a line of the worker's\nand a third\n").unwrap();
        worker_git(copy, &["add", "-A"]);
        // The project renames the file.
        worker_git(&repo, &["mv", "editorial.txt", "guide.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "renamed"]);

        let before = git::rev_parse_head(&repo).unwrap();
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(!diff.withheld && diff.conflicts.is_empty(), "{diff:?}");
        assert!(diff.patch.contains("+with a line of the worker's"), "{}", diff.patch);
        let shown = shown_to_be_done(&mgr, &repo, &rec);
        assert_eq!(shown, [('M', "guide.txt".to_owned())]);
        let look = mgr.look_name(&repo, &rec).unwrap();
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(done_to_the_project(&repo, &before), shown);
    }

    #[test]
    fn what_the_project_itself_committed_is_not_held_against_the_worker_who_took_it() {
        // The project published a file that had been lent; the worker took the project's
        // commits (a fast-forward, or a merge) and changed something else. The accept
        // refused it for "its commits hold files under names that are only lent": they
        // were the project's own commits.
        for way in ["a fast-forward", "a merge"] {
            let tmp = tempfile::tempdir().unwrap();
            let repo = tmp.path().join("repo");
            fs::create_dir_all(&repo).unwrap();
            init_repo(&repo);
            fs::write(repo.join(".gitignore"), "editorial.txt\n").unwrap();
            fs::write(repo.join(".worktreeinclude"), "editorial.txt\n").unwrap();
            worker_git(&repo, &["add", ".gitignore", ".worktreeinclude"]);
            worker_git(&repo, &["commit", "-q", "-m", "lend it"]);
            fs::write(repo.join("editorial.txt"), "a draft of the person's\n").unwrap();
            let mgr = WorktreeManager::new(tmp.path().join("copies"));
            let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
            let copy = Path::new(&rec.path);
            if way == "a merge" {
                // Work of its own first, so that taking the project's commits is a merge.
                fs::write(copy.join("app.txt"), "line1\nthe work\n").unwrap();
                worker_git(copy, &["commit", "-q", "-am", "the work"]);
            }
            fs::write(repo.join(".gitignore"), "").unwrap();
            fs::write(repo.join("editorial.txt"), "the public version\n").unwrap();
            worker_git(&repo, &["add", ".gitignore", "editorial.txt"]);
            worker_git(&repo, &["commit", "-q", "-m", "publish it"]);
            if way == "a merge" {
                worker_git(copy, &["merge", "-q", "--no-edit", "main"]);
            } else {
                worker_git(copy, &["merge", "-q", "--ff-only", "main"]);
            }
            fs::write(copy.join("README.md"), "# demo, read again\n").unwrap();

            let before = git::rev_parse_head(&repo).unwrap();
            let diff = mgr.diff_worktree(&repo, &rec).unwrap();
            assert!(!diff.withheld && diff.conflicts.is_empty(), "{way}: {diff:?}");
            let shown = shown_to_be_done(&mgr, &repo, &rec);
            assert!(shown.contains(&('M', "README.md".to_owned())), "{way}: {shown:?}");
            assert!(shown.iter().all(|(_, path)| path != "editorial.txt"), "{way}: {shown:?}");
            let look = mgr.look_name(&repo, &rec).unwrap();
            let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
            assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{way}: {outcome:?}");
            assert_eq!(done_to_the_project(&repo, &before), shown, "{way}");
        }
    }

    #[test]
    fn a_mailbox_of_patches_that_stopped_is_said_to_be_that_and_not_a_rebase() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        // Two patches made beside it; the first changes the line the copy changed.
        worker_git(copy, &["checkout", "-q", "-b", "side"]);
        fs::write(copy.join("app.txt"), "line1\ntheirs\n").unwrap();
        worker_git(copy, &["commit", "-q", "-am", "theirs"]);
        fs::write(copy.join("more.txt"), "more\n").unwrap();
        worker_git(copy, &["add", "more.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "more"]);
        let mailbox = tmp.path().join("patches.mbox");
        let patches = git::run_git(copy, &["format-patch", "--stdout", "-2"]).unwrap();
        fs::write(&mailbox, patches).unwrap();
        worker_git(copy, &["checkout", "-q", &rec.branch]);
        fs::write(copy.join("app.txt"), "line1\nours\n").unwrap();
        worker_git(copy, &["commit", "-q", "-am", "ours"]);
        let _ = git::run_git(copy, &["-c", "user.name=W", "-c", "user.email=w@example.com", "am", &mailbox.to_string_lossy()]);
        let says = String::from_utf8_lossy(&git::run_git(copy, &["status"]).unwrap()).into_owned();
        assert!(says.contains("am session"), "git is not in the middle of it: {says}");

        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        let said: String = diff.notes.join(" ");
        assert!(said.contains("git am") && !said.contains("rebase"), "{said}");
        let refused = mgr.accept_copy(&repo, &rec, "t");
        assert!(
            matches!(&refused, Err(WorktreeError::NotMerged(why)) if why.contains("git am") && !why.contains("rebase")),
            "{refused:?}"
        );
    }

    #[test]
    fn a_copy_git_is_in_the_middle_of_a_merge_in_is_not_accepted_and_nothing_is_done_there() {
        // A merge the worker began and did not finish. The accept finished it in the copy by
        // committing, found other work than was shown, and blamed a hook; with a conflict in
        // it, it committed the conflict's marks.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        worker_git(&repo, &["checkout", "-q", "-b", "other"]);
        fs::write(repo.join("incoming.txt"), "incoming\n").unwrap();
        fs::write(repo.join("app.txt"), "line1\ntheirs\n").unwrap();
        worker_git(&repo, &["add", "incoming.txt", "app.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "other"]);
        worker_git(&repo, &["checkout", "-q", "main"]);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));

        for conflicting in [false, true] {
            let task = if conflicting { "T-2" } else { "T-1" };
            let rec = mgr.create_copy(&repo, "demo", task, None).unwrap();
            let copy = Path::new(&rec.path);
            if conflicting {
                fs::write(copy.join("app.txt"), "line1\nours\n").unwrap();
                worker_git(copy, &["commit", "-q", "-am", "ours"]);
            }
            // (`--no-ff`: with nothing of its own the copy would only be moved forward.)
            let _ = git::run_git(copy, &["-c", "user.name=W", "-c", "user.email=w@example.com", "merge", "--no-ff", "--no-commit", "other"]);
            let head = git::rev_parse_head(copy).unwrap();
            let project_before = git::rev_parse_head(&repo).unwrap();

            let (look, diff) = mgr.look(&repo, &rec).unwrap();
            assert!(diff.notes.iter().any(|note| note.contains("unfinished work") && note.contains("a merge")), "{task}: {:?}", diff.notes);
            assert!(!diff.conflicts.is_empty(), "{task}: an accept is offered");
            let refused = mgr.accept_copy_shown(&repo, &rec, "t", &look.name);
            assert!(
                matches!(&refused, Err(WorktreeError::NotMerged(why)) if why.contains("unfinished work") && why.contains("a merge")),
                "{task}: {refused:?}"
            );
            // Nothing was committed or staged for the worker, and the project is as it was.
            assert_eq!(git::rev_parse_head(copy).unwrap(), head, "{task}");
            assert!(git::run_git_text(copy, &["rev-parse", "-q", "--verify", "MERGE_HEAD"]).is_ok(), "{task}: the merge was ended");
            assert_eq!(git::rev_parse_head(&repo).unwrap(), project_before, "{task}");
        }
    }

    #[test]
    fn the_patch_goes_by_how_files_will_be_shown_once_merged_and_tells_a_byte_from_its_own_spelling() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitattributes"), "README.md -diff\n").unwrap();
        fs::write(repo.join("latin.txt"), b"Caf\xe9\n").unwrap();
        worker_git(&repo, &["add", ".gitattributes", "latin.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "not shown"]);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        // The worker takes the rule away and edits the file it hid, in one task.
        fs::write(copy.join(".gitattributes"), "").unwrap();
        fs::write(copy.join("README.md"), "# demo\nwith a line more\n").unwrap();
        // And turns a byte that is no text into the four characters that spell it.
        fs::write(copy.join("latin.txt"), "Caf\\xE9\n").unwrap();

        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert!(diff.patch.contains("+with a line more") && !diff.patch.contains("Binary files"), "{}", diff.patch);
        let (was, is) = (
            diff.patch.lines().find(|line| line.starts_with("-Caf")).unwrap(),
            diff.patch.lines().find(|line| line.starts_with("+Caf")).unwrap(),
        );
        assert_ne!(&was[1..], &is[1..], "{}", diff.patch);
    }

    #[test]
    fn the_commit_said_to_be_the_merge_is_the_merge_and_not_what_a_hook_made_after_it() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let hook = repo.join(".git/hooks/post-merge");
        fs::create_dir_all(hook.parent().unwrap()).unwrap();
        fs::write(&hook, "#!/bin/sh\ndate > stamp\ngit add stamp\ngit -c user.name=H -c user.email=h@example.com commit -q -m 'refresh stamp'\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        fs::write(Path::new(&rec.path).join("feature.txt"), "code\n").unwrap();
        // The project moves on too, so that the accept makes a merge of its own.
        fs::write(repo.join("other.txt"), "other\n").unwrap();
        worker_git(&repo, &["add", "other.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "other"]);

        let outcome = mgr.accept_copy(&repo, &rec, "feature").unwrap();
        let AcceptOutcome::Merged { merged_commit, .. } = outcome else { panic!("{outcome:?}") };
        // The hook committed on top; what is named is the merge under it.
        let head = git::rev_parse_head(&repo).unwrap();
        assert_ne!(merged_commit, head);
        assert_eq!(git::run_git_text(&repo, &["rev-parse", "HEAD^"]).unwrap(), merged_commit);
        // It is the board's one commit for the task: named for it, with one parent, and it
        // says which work it landed.
        let said = git::run_git_text(&repo, &["log", "-1", "--format=%s%n%b", &merged_commit]).unwrap();
        assert!(said.starts_with("T-1: feature") && said.contains(git::LANDED), "{said}");
        let parents = git::run_git_text(&repo, &["rev-list", "--parents", "-1", &merged_commit]).unwrap();
        assert_eq!(parents.split_whitespace().count(), 2, "{parents}");
    }

    #[test]
    fn what_a_commit_of_the_copys_own_added_and_a_later_one_took_away_never_reaches_the_project() {
        // A look shows what the project's files become. A worker's commit that added a
        // file and a later one that took it away change nothing in that, and were merged
        // into the project's history with the rest of the copy's commits: the text was
        // then in the project, readable from a parent commit, though no look had shown it
        // (T-58). An accepted task lands as one commit that holds what was shown; the
        // copy's own commits stay out of the project's history.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("scratch.txt"), "something that was never meant to stay\n").unwrap();
        worker_git(copy, &["add", "scratch.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "a try"]);
        let a_try = git::rev_parse_head(copy).unwrap();
        worker_git(copy, &["rm", "-q", "scratch.txt"]);
        fs::write(copy.join("app.txt"), "line1\nthe work\n").unwrap();
        worker_git(copy, &["commit", "-q", "-am", "the work"]);
        // The project moves on meanwhile too.
        fs::write(repo.join("other.txt"), "other\n").unwrap();
        worker_git(&repo, &["add", "other.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "other"]);

        let before = git::rev_parse_head(&repo).unwrap();
        assert_eq!(shown_to_be_done(&mgr, &repo, &rec), [('M', "app.txt".to_owned())]);
        let look = mgr.look_name(&repo, &rec).unwrap();
        let outcome = mgr.accept_copy_shown(&repo, &rec, "the work", &look.name).unwrap();
        let AcceptOutcome::Merged { merged_commit, .. } = outcome else { panic!("{outcome:?}") };
        assert_eq!(done_to_the_project(&repo, &before), [('M', "app.txt".to_owned())]);
        // One commit, on the project's own, and nothing of the copy's history under it.
        assert_eq!(git::run_git_text(&repo, &["rev-parse", "HEAD"]).unwrap(), merged_commit);
        assert_eq!(git::run_git_text(&repo, &["rev-parse", "HEAD^"]).unwrap(), before);
        assert!(!git::is_ancestor(&repo, &a_try, "HEAD"), "the copy's own commit is in the project's history");
        let ever = git::run_git_text(&repo, &["log", "--format=%H", "main", "--", "scratch.txt"]).unwrap();
        assert_eq!(ever, "", "the project's history has had the file");
        // The copy's work is in the project all the same, and the copy and its branch go.
        let removed = mgr.remove_copy(&repo, &rec).unwrap();
        assert!(matches!(&removed, RemoveOutcome::Removed { branch_left: Some(_) }), "{removed:?}");
        // Its branch stays, in the person's own repository and nowhere in the project's history.
        assert!(git::branch_exists(&repo, &rec.branch));
    }

    #[test]
    fn a_submodule_that_moved_is_shown_whatever_git_is_set_to_hide() {
        // A project may tell git not to show its submodules as changed (`ignore = all` in
        // its `.gitmodules`, `diff.ignoreSubmodules`). A dependency moved to another commit
        // was then "changed nothing yet", and the accept moved it (T-49).
        let tmp = tempfile::tempdir().unwrap();
        let (repo, dep) = (tmp.path().join("repo"), tmp.path().join("dep"));
        fs::create_dir_all(&repo).unwrap();
        fs::create_dir_all(&dep).unwrap();
        init_repo(&repo);
        init_repo(&dep);
        let first = git::rev_parse_head(&dep).unwrap();
        fs::write(dep.join("more.txt"), "more\n").unwrap();
        worker_git(&dep, &["add", "more.txt"]);
        worker_git(&dep, &["commit", "-q", "-m", "more"]);
        let second = git::rev_parse_head(&dep).unwrap();
        // The project declares the dependency, at its first commit, and hides its changes.
        fs::write(
            repo.join(".gitmodules"),
            format!("[submodule \"dep\"]\n\tpath = dep\n\turl = {}\n\tignore = all\n", dep.display()),
        )
        .unwrap();
        worker_git(&repo, &["add", ".gitmodules"]);
        worker_git(&repo, &["update-index", "--add", "--cacheinfo", &format!("160000,{first},dep")]);
        worker_git(&repo, &["commit", "-q", "-m", "a dependency"]);
        worker_git(&repo, &["config", "diff.ignoreSubmodules", "all"]);

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        // The worker moves it to its second commit.
        worker_git(copy, &["update-index", "--cacheinfo", &format!("160000,{second},dep")]);

        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        let named: Vec<(&str, FileChangeKind)> = diff.files.iter().map(|f| (f.path.as_str(), f.kind)).collect();
        assert_eq!(named, [("dep", FileChangeKind::Modified)], "{}", diff.patch);
        assert!(diff.patch.contains(&second), "{}", diff.patch);
        // It is shown; and it is not merged by the board (T-56): a submodule is a
        // repository of its own, which the board does not look into, so it cannot tell that
        // the commit it now points at can be had by anyone else (a conflicted update in a
        // worker's submodule left the project pointing at a commit only that copy had).
        assert!(diff.notes.iter().any(|note| note.contains("submodule") && note.contains("dep")), "{:?}", diff.notes);
        assert!(!diff.conflicts.is_empty(), "an accept is offered");
        let refused = mgr.accept_copy_shown(&repo, &rec, "t", &look.name);
        assert!(
            matches!(&refused, Err(WorktreeError::SubmoduleMoved(paths)) if paths == &["dep".to_owned()]),
            "{refused:?}"
        );
        let now = git::run_git_text(&repo, &["rev-parse", "HEAD:dep"]).unwrap();
        assert_eq!(now, first);
    }

    #[test]
    fn a_lent_file_that_was_staged_is_refused_for_what_it_is_and_nothing_is_committed() {
        // The project lends `.env.local`, and its own `.gitignore` un-ignores it: a worker's
        // `git add -A` stages the loan. The accept said a hook had changed the work "as it
        // was committed", though nothing was committed, and looking again gave the same
        // name and the same refusal (T-49).
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "!.env.local\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()]).unwrap();
        git::commit_staged(&repo, "lend it").unwrap();
        fs::write(repo.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));

        for with_work in [false, true] {
            let task = if with_work { "T-2" } else { "T-1" };
            let rec = mgr.create_copy(&repo, "demo", task, None).unwrap();
            let copy = Path::new(&rec.path);
            assert!(rec.carried_paths.contains(&".env.local".to_owned()));
            if with_work {
                fs::write(copy.join("feature.txt"), "code\n").unwrap();
            }
            worker_git(copy, &["add", "-A"]);
            let head_before = git::rev_parse_head(copy).unwrap();
            let project_before = git::rev_parse_head(&repo).unwrap();

            // The look names the loan and does not show it.
            let (look, diff) = mgr.look(&repo, &rec).unwrap();
            assert!(diff.notes.iter().any(|note| note.contains(".env.local")), "{:?}", diff.notes);
            assert!(!diff.patch.contains("SECRET_TOKEN"), "{}", diff.patch);
            // The accept says what is in the way, by its name, and commits nothing: not the
            // loan, and not the work beside it.
            for _ in 0..2 {
                let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
                let AcceptOutcome::CarriedPathsCommitted { message, paths } = outcome else {
                    panic!("{task}: {outcome:?}");
                };
                assert_eq!(paths, [".env.local"], "{task}");
                assert!(message.contains("the copy's index has entries under names that are only lent"), "{task}: {message}");
                assert_eq!(git::rev_parse_head(copy).unwrap(), head_before, "{task}: nothing committed");
                assert_eq!(git::rev_parse_head(&repo).unwrap(), project_before, "{task}");
            }
            // Unstaged, the work is looked at again and goes in without the loan.
            worker_git(copy, &["rm", "-q", "--cached", ".env.local"]);
            let look = mgr.look_name(&repo, &rec).unwrap();
            let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
            assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{task}: {outcome:?}");
            assert!(!git::is_tracked(&repo, ".env.local"));
            assert_eq!(git::is_tracked(&repo, "feature.txt"), with_work);
        }
    }

    #[test]
    fn a_look_is_of_one_task_one_base_and_one_branch_and_passes_for_no_other() {
        // The same files, reached another way, are not the work that was shown: from
        // another base, the accept does something else to the project.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        // T-1 began before the project had its rule, and adds a note.
        let first = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        fs::write(Path::new(&first.path).join("note.txt"), "a note\n").unwrap();
        // T-2 began after, removes the rule and adds the same note: the same files.
        fs::write(repo.join("rule.txt"), "the rule\n").unwrap();
        worker_git(&repo, &["add", "rule.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "a rule"]);
        let second = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        fs::remove_file(Path::new(&second.path).join("rule.txt")).unwrap();
        fs::write(Path::new(&second.path).join("note.txt"), "a note\n").unwrap();

        let (one, two) = (mgr.look_name(&repo, &first).unwrap(), mgr.look_name(&repo, &second).unwrap());
        assert_eq!(one.tree, two.tree, "the same files");
        // Merged into the project, they are not the same: one leaves the rule, one takes it.
        assert_ne!(one.merged, two.merged);
        assert_ne!(one.name, two.name);
        // T-1's look shows no rule; given for T-2, whose accept would delete it: refused.
        assert!(!mgr.diff_worktree(&repo, &first).unwrap().patch.contains("the rule"));
        let refused = mgr.accept_copy_shown(&repo, &second, "t", &one.name);
        assert!(matches!(refused, Err(WorktreeError::ChangedSinceShown)), "{refused:?}");
        assert!(repo.join("rule.txt").exists());

        // The same tree and the same base under another task's number is another name too.
        let third = mgr.create_copy(&repo, "demo", "T-3", None).unwrap();
        fs::remove_file(Path::new(&third.path).join("rule.txt")).unwrap();
        fs::write(Path::new(&third.path).join("note.txt"), "a note\n").unwrap();
        let three = mgr.look_name(&repo, &third).unwrap();
        assert_eq!((&three.tree, &three.merged, &three.ours), (&two.tree, &two.merged, &two.ours));
        assert_ne!(three.name, two.name);

        // The project on another branch: the same work would go somewhere else.
        worker_git(&repo, &["checkout", "-q", "-b", "release"]);
        let elsewhere = mgr.look_name(&repo, &second).unwrap();
        assert_ne!(elsewhere.name, two.name);
        let refused = mgr.accept_copy_shown(&repo, &second, "t", &two.name);
        assert!(matches!(refused, Err(WorktreeError::ChangedSinceShown)), "{refused:?}");
        worker_git(&repo, &["checkout", "-q", "main"]);

        // Its own look, on the branch it was looked at for: merged, and the rule goes, as
        // that look showed.
        let diff = mgr.diff_worktree(&repo, &second).unwrap();
        assert!(diff.patch.contains("-the rule"), "{}", diff.patch);
        let outcome = mgr.accept_copy_shown(&repo, &second, "t", &two.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert!(!repo.join("rule.txt").exists());
    }

    #[test]
    fn the_picture_is_read_from_the_look_itself_and_not_from_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("app.txt"), "line1\nstaged\n").unwrap();
        worker_git(copy, &["add", "app.txt"]);
        fs::write(copy.join("app.txt"), "line1\nas it is\n").unwrap();
        fs::write(copy.join("new.txt"), "new\n").unwrap();

        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        // Whatever is written in the copy after, the look's own two objects give this
        // very patch again: it was drawn from them.
        fs::write(copy.join("app.txt"), "written after the look\n").unwrap();
        fs::remove_file(copy.join("new.txt")).unwrap();
        let merged = look.merged.clone().unwrap();
        assert_eq!(diff.patch, git::patch_between(copy, &look.ours, &merged, &[]).unwrap());
        assert!(diff.patch.contains("+as it is") && diff.patch.contains("+new"), "{}", diff.patch);
        assert!(!diff.patch.contains("staged") && !diff.patch.contains("written after"), "{}", diff.patch);
        let kinds: Vec<(&str, FileChangeKind)> = diff.files.iter().map(|f| (f.path.as_str(), f.kind)).collect();
        assert_eq!(kinds, [("app.txt", FileChangeKind::Modified), ("new.txt", FileChangeKind::Added)]);
        assert_eq!(diff.base_commit, look.ours);
        assert!(diff.notes.is_empty(), "{:?}", diff.notes);
    }

    #[test]
    fn a_repository_inside_the_copy_is_said_and_never_merged_as_a_link() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        let project_before = git::rev_parse_head(&repo).unwrap();
        // The worker cloned or began a repository of its own inside its copy.
        let inside = copy.join("vendor");
        fs::create_dir_all(&inside).unwrap();
        worker_git(&inside, &["init", "-q", "-b", "main"]);
        fs::write(inside.join("lib.txt"), "a library\n").unwrap();
        worker_git(&inside, &["add", "lib.txt"]);
        worker_git(&inside, &["commit", "-q", "-m", "a library"]);

        let (look, diff) = mgr.look(&repo, &rec).unwrap();
        assert_eq!(diff.notes.len(), 1, "{:?}", diff.notes);
        assert!(diff.notes[0].contains("A git repository of its own is inside the copy: vendor"), "{}", diff.notes[0]);
        let refused = mgr.accept_copy_shown(&repo, &rec, "t", &look.name);
        assert!(matches!(&refused, Err(WorktreeError::EmbeddedRepository(paths)) if paths == &["vendor".to_owned()]), "{refused:?}");
        assert_eq!(git::rev_parse_head(&repo).unwrap(), project_before);
        assert!(!repo.join("vendor").exists());
        // And with no look named, the same.
        assert!(matches!(mgr.accept_copy(&repo, &rec, "t"), Err(WorktreeError::EmbeddedRepository(_))));
    }

    #[test]
    fn a_draft_that_is_only_staged_does_not_stop_an_accept_and_a_switched_branch_does() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));

        // Staged one way, and in the folder as the last commit has it: the folder is the
        // work, and there is none. The accept said "nothing to commit" and failed.
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("app.txt"), "a draft\n").unwrap();
        worker_git(copy, &["add", "app.txt"]);
        fs::write(copy.join("app.txt"), "line1\nline2\n").unwrap();
        let look = mgr.look_name(&repo, &rec).unwrap();
        assert_eq!(look.tree, git::tree_of(copy, "HEAD").unwrap());
        let outcome = mgr.accept_copy_shown(&repo, &rec, "t", &look.name).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { committed_leftovers: false, .. }), "{outcome:?}");

        // The project is switched to another branch at the same commit in the moment of
        // the merge: the commit cannot tell the two apart. Nothing is merged into either.
        let rec = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        fs::write(Path::new(&rec.path).join("new.txt"), "hello\n").unwrap();
        worker_git(&repo, &["branch", "release"]);
        let before = git::rev_parse_head(&repo).unwrap();
        let refused = mgr.accept_copy_marked(&repo, &rec, "t", None, &mut |merging| {
            assert_eq!(merging.branch, "main");
            worker_git(&repo, &["checkout", "-q", "release"]);
            Ok(())
        });
        assert!(matches!(&refused, Err(WorktreeError::NotMerged(why)) if why.contains("switched from main to release")), "{refused:?}");
        for branch in ["main", "release"] {
            assert_eq!(git::run_git_text(&repo, &["rev-parse", branch]).unwrap(), before, "{branch}");
        }
        assert!(!repo.join("new.txt").exists());
    }

    #[test]
    fn a_rename_names_the_file_that_goes_as_well_as_the_one_that_comes() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        worker_git(Path::new(&rec.path), &["mv", "README.md", "manual.md"]);
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        let all = format!("{:?}\n{}", diff.files, diff.patch);
        assert!(all.contains("README.md") && all.contains("manual.md"), "{all}");
    }

    #[test]
    fn a_file_taken_away_or_renamed_is_part_of_the_work_that_is_shown() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));

        // Taken away in the folder, renamed with git, renamed in the folder: each is work,
        // each makes another tree, and each tree is the one accept commits.
        type Change<'a> = &'a dyn Fn(&Path);
        let ways: [(&str, Change); 3] = [
            ("T-1", &|copy| fs::remove_file(copy.join("app.txt")).unwrap()),
            ("T-2", &|copy| worker_git(copy, &["mv", "README.md", "moved.md"])),
            ("T-3", &|copy| fs::rename(copy.join("moved.md"), copy.join("READ.md")).unwrap()),
        ];
        let mut trees = Vec::new();
        for (task, change) in ways {
            let rec = mgr.create_copy(&repo, "demo", task, None).unwrap();
            let copy = Path::new(&rec.path);
            let untouched = mgr.look_name(&repo, &rec).unwrap().name;
            change(copy);
            let shown = mgr.look_name(&repo, &rec).unwrap().name;
            assert_ne!(shown, untouched, "{task}");
            assert!(!trees.contains(&shown), "{task}");
            trees.push(shown.clone());
            let shown_tree = mgr.look_name(&repo, &rec).unwrap().tree;
            let outcome = mgr.accept_copy_shown(&repo, &rec, task, &shown).unwrap();
            assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{task}: {outcome:?}");
            assert_eq!(git::tree_of(copy, "HEAD").unwrap(), shown_tree, "{task}");
        }
        for gone in ["app.txt", "README.md", "moved.md"] {
            assert!(!repo.join(gone).exists(), "{gone}");
        }
        assert_eq!(fs::read_to_string(repo.join("READ.md")).unwrap(), "# demo\n");

        // Taken away after the look: the work is no longer what was shown.
        let rec = mgr.create_copy(&repo, "demo", "T-4", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("READ.md"), "# demo, reviewed\n").unwrap();
        let shown = mgr.look_name(&repo, &rec).unwrap().name;
        fs::remove_file(copy.join("READ.md")).unwrap();
        assert!(matches!(mgr.accept_copy_shown(&repo, &rec, "t", &shown), Err(WorktreeError::ChangedSinceShown)));
        assert_eq!(fs::read_to_string(repo.join("READ.md")).unwrap(), "# demo\n");
    }

    #[test]
    fn a_merge_is_said_before_it_is_made_and_is_found_in_the_branch_after() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        let project_before = git::rev_parse_head(&repo).unwrap();
        fs::write(copy.join("new.txt"), "hello\n").unwrap();

        // Whoever is told fails: nothing is merged, and nothing in the copy is touched.
        let stopped = mgr.accept_copy_marked(&repo, &rec, "t", None, &mut |_| {
            Err(WorktreeError::NotMerged("could not be written down".to_owned()))
        });
        assert!(matches!(stopped, Err(WorktreeError::NotMerged(_))), "{stopped:?}");
        assert_eq!(git::rev_parse_head(&repo).unwrap(), project_before);
        assert_eq!(git::rev_parse_head(copy).unwrap(), project_before);
        assert_eq!(git::run_git_text(copy, &["status", "--porcelain"]).unwrap(), "?? new.txt");

        // Told once, with the copy's own commit and the project's branch, while the
        // project is still where it was.
        let mut told = Vec::new();
        let outcome = mgr
            .accept_copy_marked(&repo, &rec, "t", None, &mut |merging| {
                assert_eq!(git::rev_parse_head(&repo).unwrap(), project_before);
                told.push(merging.clone());
                Ok(())
            })
            .unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        // What is told is the commit the work lands as (one commit, on the project's own),
        // and the branch it goes into.
        let AcceptOutcome::Merged { merged_commit: landed, .. } = &outcome else { unreachable!() };
        assert_eq!(told, [Merging { commit: landed.clone(), branch: "main".to_owned() }]);
        // And it is in that branch: the proof, whatever is checked out later. The copy's
        // own commit is not: it stays out of the project's history.
        assert!(mgr.is_merged(&repo, landed, "main").unwrap());
        assert!(!mgr.is_merged(&repo, &git::rev_parse_head(copy).unwrap(), "main").unwrap());
        let commit = landed.clone();
        worker_git(&repo, &["checkout", "-q", "-b", "elsewhere", &project_before]);
        assert!(mgr.is_merged(&repo, &commit, "main").unwrap());
        assert!(!mgr.is_merged(&repo, &commit, "elsewhere").unwrap());
        // What cannot be read is not "no".
        assert!(mgr.is_merged(&repo, &commit, "no-such-branch").is_err());
        assert!(mgr.is_merged(&repo, "0000000000000000000000000000000000000000", "main").is_err());
        assert!(mgr.is_merged(&tmp.path().join("gone"), &commit, "main").is_err());
        assert!(mgr.is_merged(tmp.path(), &commit, "main").is_err());

        // A conflict is found before anything is said.
        worker_git(&repo, &["checkout", "-q", "main"]);
        let rec = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        fs::write(Path::new(&rec.path).join("app.txt"), "theirs\n").unwrap();
        fs::write(repo.join("app.txt"), "ours\n").unwrap();
        worker_git(&repo, &["commit", "-q", "-am", "ours"]);
        let mut said = 0;
        let outcome = mgr
            .accept_copy_marked(&repo, &rec, "t", None, &mut |_| {
                said += 1;
                Ok(())
            })
            .unwrap();
        assert!(matches!(outcome, AcceptOutcome::Conflict { .. }), "{outcome:?}");
        assert_eq!(said, 0);
    }

    #[test]
    fn accept_refuses_work_that_changed_since_it_was_shown_and_merges_nothing() {
        // The Chief looked at one version. Something wrote the file again before the
        // accept: a command the worker left running, the worker's next turn. What landed
        // in the project was the later version, which nobody had looked at.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-1", None).unwrap();
        let copy = Path::new(&rec.path);
        let project_before = git::rev_parse_head(&repo).unwrap();

        fs::write(copy.join("app.txt"), "the version that was reviewed\n").unwrap();
        let shown = mgr.look_name(&repo, &rec).unwrap().name;
        assert!(mgr.diff_worktree(&repo, &rec).unwrap().patch.contains("the version that was reviewed"));
        fs::write(copy.join("app.txt"), "a later version\n").unwrap();

        for _ in 0..2 {
            let refused = mgr.accept_copy_shown(&repo, &rec, "update app", &shown);
            assert!(matches!(refused, Err(WorktreeError::ChangedSinceShown)), "{refused:?}");
            // Nothing was merged, and the project's file is as it was.
            assert_eq!(git::rev_parse_head(&repo).unwrap(), project_before);
            assert_eq!(fs::read_to_string(repo.join("app.txt")).unwrap(), "line1\nline2\n");
        }
        // Looked at again, the later version is what is shown, and what is merged.
        let shown_again = mgr.look_name(&repo, &rec).unwrap().name;
        assert_ne!(shown_again, shown);
        assert!(mgr.diff_worktree(&repo, &rec).unwrap().patch.contains("a later version"));
        let outcome = mgr.accept_copy_shown(&repo, &rec, "update app", &shown_again).unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(fs::read_to_string(repo.join("app.txt")).unwrap(), "a later version\n");

        // A new file made after the look, and a file taken away after it, are changes too.
        let rec = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("app.txt"), "reviewed again\n").unwrap();
        let shown = mgr.look_name(&repo, &rec).unwrap().name;
        fs::write(copy.join("sneaked.txt"), "not looked at\n").unwrap();
        assert!(matches!(mgr.accept_copy_shown(&repo, &rec, "t", &shown), Err(WorktreeError::ChangedSinceShown)));
        assert!(!repo.join("sneaked.txt").exists());
    }

    #[test]
    fn creating_a_copy_leaves_the_projects_own_git_ignoring_untouched() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
        git::stage_individual_paths(&repo, &[".worktreeinclude".into()]).unwrap();
        git::commit_staged(&repo, "worktreeinclude").unwrap();

        // The person's own untracked files in the project folder.
        fs::write(repo.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();
        fs::write(repo.join("CLAUDE.md"), "# notes\n").unwrap();
        let shared_exclude = repo.join(".git").join("info").join("exclude");
        let exclude_before = fs::read_to_string(&shared_exclude).unwrap_or_default();

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-9", None).unwrap();
        assert!(rec.carried_paths.contains(&".env.local".to_owned()));
        assert!(rec.carried_paths.contains(&"CLAUDE.md".to_owned()));

        assert_eq!(
            fs::read_to_string(&shared_exclude).unwrap_or_default(),
            exclude_before,
            "creating a copy changed the project's shared .git/info/exclude"
        );
        let still_untracked: Vec<String> = git::status_porcelain_z(&repo, false)
            .unwrap()
            .into_iter()
            .filter(StatusEntry::is_untracked)
            .map(|e| e.path)
            .collect();
        assert!(
            still_untracked.contains(&".env.local".to_owned())
                && still_untracked.contains(&"CLAUDE.md".to_owned()),
            "git in the project folder stopped showing the person's own untracked files: {still_untracked:?}"
        );
    }

    #[test]
    fn a_program_started_with_the_copys_git_environment_leaves_carried_files_alone() {
        use cf_process::Program;

        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
        git::stage_individual_paths(&repo, &[".worktreeinclude".into()]).unwrap();
        git::commit_staged(&repo, "worktreeinclude").unwrap();
        fs::write(repo.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();

        // The person's own global ignore file: its lines must keep working inside the copy.
        let own_ignores = tmp.path().join("own-global-ignore");
        fs::write(&own_ignores, ".DS_Store\n").unwrap();

        // The person's own global git config: what it sets must still hold inside the copy.
        let own_config = tmp.path().join("own-global-gitconfig");
        fs::write(&own_config, "[user]\n\tname = The Person\n").unwrap();

        let mgr = WorktreeManager::new(&copies)
            .with_global_excludes(Some(own_ignores))
            .with_global_git_configs(vec![own_config]);
        let rec = mgr.create_copy(&repo, "demo", "T-8", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("feature.txt"), "work\n").unwrap();
        fs::write(copy.join(".DS_Store"), "junk").unwrap();

        // The ignore file is beside the copy: not in it, and not in the project.
        let ignore_file = PathBuf::from(format!("{}.excludes", rec.path));
        assert!(ignore_file.is_file());
        assert!(!ignore_file.starts_with(copy) && !ignore_file.starts_with(&repo));

        let would_stage = |env: &[(String, String)]| -> String {
            let mut add = Program::new("git").args(["add", "-A", "-n"]).cwd(copy);
            for (name, value) in env {
                add = add.env(name, value);
            }
            String::from_utf8(add.output().unwrap().stdout).unwrap()
        };
        let pane_env = mgr.pane_git_env(&rec);
        assert_eq!(pane_env.len(), 1, "one variable, and no name a harness filters: {pane_env:?}");
        assert_eq!(pane_env[0].0, "GIT_CONFIG_GLOBAL");
        let mut who = Program::new("git").args(["config", "--get", "user.name"]).cwd(copy);
        for (name, value) in &pane_env {
            who = who.env(name, value);
        }
        assert_eq!(
            String::from_utf8(who.output().unwrap().stdout).unwrap().trim(),
            "The Person"
        );
        let in_a_pane = would_stage(&pane_env);
        assert!(in_a_pane.contains("feature.txt"), "{in_a_pane:?}");
        assert!(!in_a_pane.contains(".env.local"), "{in_a_pane:?}");
        assert!(!in_a_pane.contains(".DS_Store"), "{in_a_pane:?}");

        // Accepting and removing the copy takes its ignore file with it.
        fs::remove_file(copy.join(".DS_Store")).unwrap();
        assert!(matches!(
            mgr.accept_copy(&repo, &rec, "feature").unwrap(),
            AcceptOutcome::Merged { .. }
        ));
        assert!(!git::is_tracked(&repo, ".env.local"));
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { branch_left: Some(_) }));
        assert!(!ignore_file.exists());
        assert!(!PathBuf::from(format!("{}.gitconfig", rec.path)).exists());
    }

    #[test]
    fn carried_secrets_never_committed_even_with_tracked_gitignore_negation() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        // Tracked `.gitignore` explicitly un-ignores `.mcp.json` and `.env.local` (the CPT-02 secret-leak trap!).
        fs::write(repo.join(".gitignore"), "*.log\n!.mcp.json\n!.env.local\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "add gitignore negation and worktreeinclude").unwrap();

        // Untracked secrets present in main folder
        fs::write(repo.join(".mcp.json"), r#"{"secret":"do-not-commit"}"#).unwrap();
        fs::write(repo.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-2", None).unwrap();
        assert!(rec.carried_paths.contains(&".mcp.json".to_owned()));
        assert!(rec.carried_paths.contains(&".env.local".to_owned()));
        assert!(Path::new(&rec.path).join(".mcp.json").is_file());
        assert!(Path::new(&rec.path).join(".env.local").is_file());

        // Worker edits real code
        fs::write(Path::new(&rec.path).join("feature.txt"), "clean code\n").unwrap();

        // Diff must NOT show carried files!
        let diff = mgr.diff_worktree(&repo, &rec).unwrap();
        assert_eq!(diff.files.len(), 1);
        assert_eq!(diff.files[0].path, "feature.txt");

        // Accept commits feature.txt ONLY — never commits `.mcp.json` or `.env.local`!
        let outcome = mgr.accept_copy(&repo, &rec, "add feature").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }));
        assert!(!git::is_tracked(&repo, ".mcp.json"));
        assert!(!git::is_tracked(&repo, ".env.local"));
        assert!(git::is_tracked(&repo, "feature.txt"));
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { branch_left: Some(_) }));
    }

    #[test]
    fn accept_refuses_a_branch_on_which_the_worker_committed_a_carried_file() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        // A tracked `.gitignore` that un-ignores the secret beats every ignore file, so the
        // worker's own `git add -A` takes the carried file with it.
        fs::write(repo.join(".gitignore"), "!.env.local\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "gitignore negation").unwrap();
        fs::write(repo.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-7", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("feature.txt"), "work\n").unwrap();
        git::run_git(copy, &["add", "-A"]).unwrap();
        git::commit_staged(copy, "the worker's own commit").unwrap();
        assert!(git::is_tracked(copy, ".env.local"));

        // The branch's commits hold the secret, so the merge is refused and it does not reach
        // the project's branch.
        match mgr.accept_copy(&repo, &rec, "feature").unwrap() {
            AcceptOutcome::CarriedPathsCommitted { paths, .. } => {
                assert_eq!(paths, vec![".env.local".to_owned()]);
            }
            other => panic!("expected CarriedPathsCommitted, got {other:?}"),
        }
        assert!(!git::is_tracked(&repo, ".env.local"));
        assert!(!git::is_tracked(&repo, "feature.txt"));
        assert_eq!(
            fs::read_to_string(repo.join(".env.local")).unwrap(),
            "SECRET_TOKEN=12345\n"
        );
    }

    #[test]
    fn accept_refuses_a_committed_carried_file_even_when_the_project_no_longer_has_it() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "!.env.local\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "gitignore negation").unwrap();
        fs::write(repo.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-8", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("feature.txt"), "work\n").unwrap();
        git::run_git(copy, &["add", "-A"]).unwrap();
        git::commit_staged(copy, "the worker's own commit").unwrap();
        assert!(git::is_tracked(copy, ".env.local"));

        // The person has since removed the file from the project folder. Nothing there stands
        // in the merge's way any more, and the secret must still not reach the project.
        fs::remove_file(repo.join(".env.local")).unwrap();
        let head = git::rev_parse_head(&repo).unwrap();
        match mgr.accept_copy(&repo, &rec, "feature").unwrap() {
            AcceptOutcome::CarriedPathsCommitted { paths, .. } => {
                assert_eq!(paths, vec![".env.local".to_owned()]);
            }
            other => panic!("expected CarriedPathsCommitted, got {other:?}"),
        }
        assert_eq!(git::rev_parse_head(&repo).unwrap(), head);
        assert!(!repo.join(".env.local").exists());
        assert!(!git::is_tracked(&repo, "feature.txt"));
    }

    #[test]
    fn conflict_refuses_cleanly_via_merge_tree_without_touching_main_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-3", None).unwrap();

        // Conflicting edits on main and on cf4/T-3
        fs::write(repo.join("app.txt"), "main-edit\nline2\n").unwrap();
        git::stage_individual_paths(&repo, &["app.txt".into()]).unwrap();
        git::commit_staged(&repo, "main edit").unwrap();

        fs::write(Path::new(&rec.path).join("app.txt"), "task-edit\nline2\n").unwrap();

        let outcome = mgr.accept_copy(&repo, &rec, "conflicting task").unwrap();
        match outcome {
            AcceptOutcome::Conflict {
                conflicting_paths, ..
            } => {
                assert!(
                    conflicting_paths.iter().any(|p| p == "app.txt"),
                    "expected app.txt in conflicts: {conflicting_paths:?}"
                );
            }
            other => panic!("expected Conflict, got {other:?}"),
        }
        // Main folder remains clean and unmodified!
        assert!(git::status_porcelain_z(&repo, false).unwrap().is_empty());
        assert_eq!(
            fs::read_to_string(repo.join("app.txt")).unwrap(),
            "main-edit\nline2\n"
        );
    }

    #[test]
    fn refuses_merge_that_would_overwrite_ignored_project_file() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        fs::write(repo.join(".gitignore"), "local.cfg\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into()]).unwrap();
        git::commit_staged(&repo, "ignore local.cfg").unwrap();

        // User has a precious ignored file in main project folder
        fs::write(repo.join("local.cfg"), "precious-user-data\n").unwrap();

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-4", None).unwrap();

        // Task force-commits a tracked `local.cfg` on its branch
        fs::write(Path::new(&rec.path).join("local.cfg"), "from-task\n").unwrap();
        git::run_git(Path::new(&rec.path), &["add", "-f", "--", "local.cfg"]).unwrap();
        git::commit_staged(Path::new(&rec.path), "force add local.cfg").unwrap();

        let outcome = mgr.accept_copy(&repo, &rec, "adds local.cfg").unwrap();
        match outcome {
            AcceptOutcome::BlockedByMainFiles { paths, .. } => {
                assert_eq!(paths, vec!["local.cfg".to_owned()]);
            }
            other => panic!("expected BlockedByMainFiles, got {other:?}"),
        }
        // User's ignored file survived untouched!
        assert_eq!(
            fs::read_to_string(repo.join("local.cfg")).unwrap(),
            "precious-user-data\n"
        );
    }

    #[test]
    fn remove_keeps_worktree_when_worker_created_non_carried_ignored_file() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        let copies = tmp.path().join("copies");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);

        fs::write(repo.join(".gitignore"), "*.artifact\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into()]).unwrap();
        git::commit_staged(&repo, "ignore artifacts").unwrap();

        let mgr = WorktreeManager::new(&copies);
        let rec = mgr.create_copy(&repo, "demo", "T-5", None).unwrap();

        fs::write(Path::new(&rec.path).join("code.txt"), "done\n").unwrap();
        assert!(matches!(
            mgr.accept_copy(&repo, &rec, "code").unwrap(),
            AcceptOutcome::Merged { .. }
        ));

        // Worker also left a new ignored artifact not in carried_paths
        fs::write(Path::new(&rec.path).join("report.artifact"), "keep me\n").unwrap();

        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { blocking_paths, .. } => {
                assert!(blocking_paths.contains(&"report.artifact".to_owned()));
            }
            other => panic!("expected Kept, got {other:?}"),
        }
        assert!(Path::new(&rec.path).join("report.artifact").is_file());
    }

    /// What the worker's own git does in a copy: its own name on its commits.
    fn worker_git(copy: &Path, args: &[&str]) {
        let mut all = vec!["-c", "user.name=Worker", "-c", "user.email=worker@example.com"];
        all.extend(args);
        git::run_git(copy, &all).unwrap();
    }

    #[test]
    fn accept_merges_the_commit_it_checked_when_the_worker_left_the_tasks_branch() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-20", None).unwrap();
        let copy = Path::new(&rec.path);

        // The worker made a branch of its own and committed there. The task's branch has
        // nothing new on it.
        worker_git(copy, &["switch", "-q", "-c", "feature"]);
        fs::write(copy.join("work.txt"), "the work\n").unwrap();
        worker_git(copy, &["add", "work.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "the work"]);
        assert!(mgr.diff_worktree(&repo, &rec).unwrap().patch.contains("the work"));

        // What the diff showed is what is merged.
        assert!(matches!(
            mgr.accept_copy(&repo, &rec, "work").unwrap(),
            AcceptOutcome::Merged { .. }
        ));
        assert_eq!(
            git::run_git_text(&repo, &["show", "HEAD:work.txt"]).unwrap(),
            "the work"
        );
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
    }

    #[test]
    fn a_copy_whose_last_commit_no_branch_holds_is_never_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-21", None).unwrap();
        let copy = Path::new(&rec.path);

        // A detached head: the commit belongs to no branch at all.
        worker_git(copy, &["checkout", "-q", "--detach"]);
        fs::write(copy.join("work.txt"), "the work\n").unwrap();
        worker_git(copy, &["add", "work.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "the work"]);
        assert!(matches!(
            mgr.accept_copy(&repo, &rec, "work").unwrap(),
            AcceptOutcome::Merged { .. }
        ));
        assert_eq!(
            git::run_git_text(&repo, &["show", "HEAD:work.txt"]).unwrap(),
            "the work"
        );

        // The worker goes on after the merge. Only this copy holds that commit: removing the
        // copy would lose it.
        fs::write(copy.join("late.txt"), "after the merge\n").unwrap();
        worker_git(copy, &["add", "late.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "late work"]);
        let late = git::rev_parse_head(copy).unwrap();
        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { explanation, .. } => {
                assert!(explanation.contains("no branch is checked out there"), "{explanation}");
            }
            other => panic!("expected Kept, got {other:?}"),
        }
        assert!(copy.join("late.txt").is_file());

        // Given a branch, the commit is held: the copy goes, and the branch stays.
        worker_git(copy, &["switch", "-q", "-c", "late-work"]);
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
        still_held_by_a_branch(&repo, &late);
    }

    #[test]
    fn accept_refuses_a_carried_file_that_one_commit_added_and_a_later_one_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "!.env.local\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), ".env.local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "gitignore negation").unwrap();
        fs::write(repo.join(".env.local"), "SECRET_TOKEN=12345\n").unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-22", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("feature.txt"), "work\n").unwrap();
        worker_git(copy, &["add", "-A"]);
        worker_git(copy, &["commit", "-q", "-m", "everything, the secret too"]);
        // The worker notices and takes it out again. The last tree no longer has it; the
        // commit before still does, and a merge would bring that commit into the project.
        worker_git(copy, &["rm", "-q", "--cached", ".env.local"]);
        worker_git(copy, &["commit", "-q", "-m", "take the secret out"]);
        assert!(!git::is_tracked(copy, ".env.local"));

        // An accepted task lands as one commit that holds what the look showed: the commit
        // of the copy's that held the secret is not in the project's history, and the
        // secret is in no commit of the project's. (When an accept merged the copy's own
        // commits this was refused, rightly: the commit before would have come along.)
        let outcome = mgr.accept_copy(&repo, &rec, "feature").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        let ever = git::run_git_text(&repo, &["log", "--format=%H", "main", "--", ".env.local"]).unwrap();
        assert_eq!(ever, "", "the project's history has had the lent file");
        let reachable = git::run_git_text(&repo, &["rev-list", "--objects", "main"]).unwrap();
        assert!(!reachable.contains(".env.local"), "{reachable}");
        assert_eq!(fs::read_to_string(repo.join("feature.txt")).unwrap(), "work\n");
    }

    #[test]
    fn removal_keeps_a_copy_whose_lent_folder_holds_something_new_or_changed() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        // A harness folder of the person's own, in no commit: lent to the copy whole.
        fs::create_dir_all(repo.join(".pi")).unwrap();
        fs::write(repo.join(".pi/settings.json"), "{}\n").unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-23", None).unwrap();
        let copy = Path::new(&rec.path);
        assert!(copy.join(".pi/settings.json").is_file());
        fs::write(copy.join("code.txt"), "done\n").unwrap();
        assert!(matches!(
            mgr.accept_copy(&repo, &rec, "code").unwrap(),
            AcceptOutcome::Merged { .. }
        ));

        // Untouched, the lent folder goes with the copy.
        // Something new in it, or something changed, exists nowhere else.
        fs::write(copy.join(".pi/notes.md"), "what I learned\n").unwrap();
        fs::write(copy.join(".pi/settings.json"), "{\"changed\":true}\n").unwrap();
        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { blocking_paths, .. } => {
                assert_eq!(blocking_paths, [".pi/notes.md", ".pi/settings.json"]);
            }
            other => panic!("expected Kept, got {other:?}"),
        }
        assert!(copy.join(".pi/notes.md").is_file());

        // Put back as it was lent, it is removed.
        fs::remove_file(copy.join(".pi/notes.md")).unwrap();
        fs::write(copy.join(".pi/settings.json"), "{}\n").unwrap();
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
    }

    #[test]
    fn accept_refuses_a_file_that_would_take_the_place_of_an_ignored_folder_of_the_persons() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        // The project ignores a folder, and the person keeps something in it.
        fs::write(repo.join(".gitignore"), "artifact/\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into()]).unwrap();
        git::commit_staged(&repo, "ignore the artifact folder").unwrap();
        fs::create_dir_all(repo.join("artifact")).unwrap();
        fs::write(repo.join("artifact/local"), "the person's own\n").unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-30", None).unwrap();
        // The worker makes a file of that name. The names are not the same path, and the
        // merge would still put the file where the folder is.
        fs::write(Path::new(&rec.path).join("artifact"), "a file now\n").unwrap();
        let head = git::rev_parse_head(&repo).unwrap();

        match mgr.accept_copy(&repo, &rec, "artifact").unwrap() {
            AcceptOutcome::BlockedByMainFiles { .. } => {}
            other => panic!("expected BlockedByMainFiles, got {other:?}"),
        }
        assert_eq!(
            fs::read_to_string(repo.join("artifact/local")).unwrap(),
            "the person's own\n"
        );
        assert_eq!(git::rev_parse_head(&repo).unwrap(), head);
    }

    #[test]
    fn the_merge_itself_stops_for_a_file_of_the_persons_that_no_check_saw() {
        // A file made in the project after the checks is met only by the merge. The merge is
        // prepared as a commit beside the checkout and then stepped onto, and git does not
        // step onto a file that is in no commit, ignored or not.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "*.log\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into()]).unwrap();
        git::commit_staged(&repo, "ignore logs").unwrap();
        let ours = git::rev_parse_head(&repo).unwrap();

        worker_git(&repo, &["switch", "-q", "-c", "side"]);
        fs::write(repo.join("build.log"), "the branch's own\n").unwrap();
        worker_git(&repo, &["add", "-f", "build.log"]);
        worker_git(&repo, &["commit", "-q", "-m", "a log in a commit"]);
        let theirs = git::rev_parse_head(&repo).unwrap();
        worker_git(&repo, &["switch", "-q", "main"]);
        let tree = match git::merge_tree_dry_run(&repo, &ours, &theirs).unwrap() {
            MergeDryRun::Clean { tree_oid } => tree_oid,
            other => panic!("{other:?}"),
        };
        let merge = git::commit_merge(&repo, &tree, &ours, &theirs, "merge side").unwrap();

        // Now the person makes a file there.
        fs::write(repo.join("build.log"), "the person's own\n").unwrap();
        assert!(git::step_onto(&repo, "main", &merge).is_err());
        assert_eq!(
            fs::read_to_string(repo.join("build.log")).unwrap(),
            "the person's own\n"
        );
        assert_eq!(git::rev_parse_head(&repo).unwrap(), ours);

        // With the file out of the way, the same commit goes in: two parents, as a merge has.
        fs::remove_file(repo.join("build.log")).unwrap();
        git::step_onto(&repo, "main", &merge).unwrap();
        assert_eq!(git::rev_parse_head(&repo).unwrap(), merge);
        let parents = git::run_git_text(&repo, &["rev-list", "--parents", "-n", "1", "HEAD"]).unwrap();
        assert_eq!(parents.split_whitespace().count(), 3, "{parents}");
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_that_could_not_be_finished_leaves_nothing_in_the_way_of_the_next_try() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        // A file to lend that cannot be read: making the copy fails after its folder and its
        // branch exist.
        fs::write(repo.join(".mcp.json"), "{}\n").unwrap();
        fs::set_permissions(repo.join(".mcp.json"), fs::Permissions::from_mode(0o000)).unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        assert!(mgr.create_copy(&repo, "demo", "T-40", None).is_err());
        assert!(!tmp.path().join("copies/demo/T-40").exists());
        assert_eq!(git::run_git_text(&repo, &["branch", "--list", "cf4/T-40"]).unwrap(), "");

        // Put right, the same task gets its copy.
        fs::set_permissions(repo.join(".mcp.json"), fs::Permissions::from_mode(0o600)).unwrap();
        let rec = mgr.create_copy(&repo, "demo", "T-40", None).unwrap();
        assert!(Path::new(&rec.path).join(".mcp.json").is_file());
    }

    #[cfg(unix)]
    #[test]
    fn a_file_name_with_a_new_line_in_it_is_one_path_and_not_two() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let base = git::rev_parse_head(&repo).unwrap();
        // The second line of this name is the name of a file that could be a lent one.
        fs::write(repo.join("notes\n.env.local"), "x\n").unwrap();
        worker_git(&repo, &["add", "notes\n.env.local"]);
        worker_git(&repo, &["commit", "-q", "-m", "one"]);
        fs::write(repo.join("plain.txt"), "y\n").unwrap();
        worker_git(&repo, &["add", "plain.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "two"]);
        let head = git::rev_parse_head(&repo).unwrap();
        assert_eq!(
            git::paths_in_commits(&repo, &base, &head).unwrap(),
            ["notes\n.env.local", "plain.txt"]
        );
    }

    #[cfg(unix)]
    #[test]
    fn what_is_lent_is_written_down_before_it_is_copied() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let mut rec = mgr.create_copy(&repo, "demo", "T-51", None).unwrap();
        assert!(rec.carried_paths.is_empty());

        // Since then the project has two files to lend, and the second cannot be read.
        fs::write(repo.join(".mcp.json"), "{\"secret\":1}\n").unwrap();
        fs::write(repo.join("CLAUDE.md"), "rules\n").unwrap();
        fs::set_permissions(repo.join("CLAUDE.md"), fs::Permissions::from_mode(0o000)).unwrap();

        // Named first: this is what the board writes down.
        let more = mgr.to_lend(&repo, &rec).unwrap();
        assert_eq!(more, [".mcp.json", "CLAUDE.md"]);
        rec.carried_paths.extend(more);
        // Copied afterwards. It fails half way, and the first file is in the copy: lent, and
        // written down as lent.
        assert!(mgr.lend(&repo, &rec).is_err());
        assert!(Path::new(&rec.path).join(".mcp.json").is_file());
        assert!(mgr.to_lend(&repo, &rec).unwrap().is_empty());

        // Put right, the next lending brings the rest.
        fs::set_permissions(repo.join("CLAUDE.md"), fs::Permissions::from_mode(0o600)).unwrap();
        mgr.lend(&repo, &rec).unwrap();
        assert!(Path::new(&rec.path).join("CLAUDE.md").is_file());
    }

    #[test]
    fn a_file_the_worker_made_is_never_taken_for_a_lent_one() {
        // The worker made a file of its own. Later the project lends a file of the same
        // name, with other content. The worker's is still the worker's: it is not written
        // down as lent, and it does not go with the copy.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "/local-notes\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "local-notes\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-52", None).unwrap();
        let copy = Path::new(&rec.path);
        assert!(rec.carried_paths.is_empty());
        fs::write(copy.join("local-notes"), "the worker's own\n").unwrap();
        fs::write(repo.join("local-notes"), "the project's, made later\n").unwrap();

        assert!(mgr.to_lend(&repo, &rec).unwrap().is_empty());
        mgr.lend(&repo, &rec).unwrap();
        assert!(matches!(
            mgr.remove_copy(&repo, &rec).unwrap(),
            RemoveOutcome::Kept { .. }
        ));
        assert_eq!(
            fs::read_to_string(copy.join("local-notes")).unwrap(),
            "the worker's own\n"
        );
    }

    /// Whoever accepts is told "merged" only when the project's own branch holds the work.
    fn assert_merged_for_real(repo: &Path, copy: &Path, outcome: &AcceptOutcome) {
        let AcceptOutcome::Merged { merged_commit, .. } = outcome else {
            panic!("expected Merged, got {outcome:?}");
        };
        // The commit that is named is the one the work landed as, and it is in what the
        // project has checked out: at it, or under a commit a hook of the project's made
        // on top.
        assert!(git::is_ancestor(repo, merged_commit, "HEAD"), "the landing is not in the project");
        // The work is in the project: landed as one commit that names it, or (when the
        // copy had nothing of its own) as the commits the project already had.
        let work = git::rev_parse_head(copy).unwrap();
        let head = git::rev_parse_head(repo).unwrap();
        let merges_to_nothing = matches!(
            git::merge_tree_dry_run(repo, &head, &work),
            Ok(MergeDryRun::Clean { tree_oid }) if tree_oid == git::tree_of(repo, &head).unwrap()
        );
        assert!(git::is_ancestor(repo, &work, "HEAD") || merges_to_nothing, "the work is not in the project");
        assert_eq!(git::run_git_text(repo, &["status", "--porcelain"]).unwrap(), "");
    }

    #[test]
    fn the_persons_own_merge_options_for_the_branch_do_not_change_what_accept_does() {
        // Options the person has set for merges into their branch are for merges they make.
        // With `--squash` git ends well and moves nothing: "merged" would be untrue.
        for options in ["--squash", "--no-ff --no-commit", "-s ours", "--squash --no-commit"] {
            let tmp = tempfile::tempdir().unwrap();
            let repo = tmp.path().join("repo");
            fs::create_dir_all(&repo).unwrap();
            init_repo(&repo);
            let mgr = WorktreeManager::new(tmp.path().join("copies"));
            let rec = mgr.create_copy(&repo, "demo", "T-60", None).unwrap();
            let copy = Path::new(&rec.path);
            git::run_git(&repo, &["config", "branch.main.mergeOptions", options]).unwrap();
            // The project has moved on too, so that a real merge is needed.
            fs::write(repo.join("other.txt"), "theirs\n").unwrap();
            git::stage_individual_paths(&repo, &["other.txt".into()]).unwrap();
            git::commit_staged(&repo, "moved on").unwrap();
            fs::write(copy.join("feature.txt"), "new\n").unwrap();

            let outcome = mgr.accept_copy(&repo, &rec, "feature").unwrap();
            assert_merged_for_real(&repo, copy, &outcome);
            assert!(repo.join("feature.txt").is_file(), "{options}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_file_whose_name_begins_with_a_new_line_is_not_taken_for_a_lent_one() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let base = git::rev_parse_head(&repo).unwrap();
        fs::write(repo.join("\nlocal-only"), "ordinary work\n").unwrap();
        worker_git(&repo, &["add", "\nlocal-only"]);
        worker_git(&repo, &["commit", "-q", "-m", "one"]);
        fs::write(repo.join("second"), "y\n").unwrap();
        worker_git(&repo, &["add", "second"]);
        worker_git(&repo, &["commit", "-q", "-m", "two"]);
        let head = git::rev_parse_head(&repo).unwrap();
        assert_eq!(
            git::paths_in_commits(&repo, &base, &head).unwrap(),
            ["\nlocal-only", "second"]
        );
    }

    #[test]
    fn a_lent_file_changed_in_the_copy_keeps_the_copy_whether_git_ignores_it_or_not() {
        // What git ignores is what does not belong in commits. It is not what may be thrown
        // away: a note changed by hand in a lent, ignored folder exists nowhere else.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "/local-notes/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "local-notes\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();
        fs::create_dir_all(repo.join("local-notes")).unwrap();
        fs::write(repo.join("local-notes/note"), "before\n").unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-61", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("local-notes/note"), "an update made only here\n").unwrap();

        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { blocking_paths, .. } => {
                assert_eq!(blocking_paths, ["local-notes/note"]);
            }
            other => panic!("expected Kept, got {other:?}"),
        }
        assert_eq!(
            fs::read_to_string(copy.join("local-notes/note")).unwrap(),
            "an update made only here\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_git_could_not_finish_making_leaves_no_folder_and_no_branch() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        // A hook of the project's own that fails after git has made the folder and the branch.
        let hooks = repo.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("post-checkout");
        fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        assert!(mgr.create_copy(&repo, "demo", "T-62", None).is_err());
        assert!(!tmp.path().join("copies/demo/T-62").exists());
        assert_eq!(git::run_git_text(&repo, &["branch", "--list", "cf4/T-62"]).unwrap(), "");
        assert!(!git::run_git_text(&repo, &["worktree", "list"]).unwrap().contains("T-62"));

        // With the hook put right, the same task gets its copy.
        fs::remove_file(&hook).unwrap();
        mgr.create_copy(&repo, "demo", "T-62", None).unwrap();
    }

    #[test]
    fn a_branch_that_was_there_before_is_not_the_boards_to_take_away() {
        // A branch with the name a copy would get, holding work of its own: making the copy
        // is refused, and the branch is still there afterwards.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        worker_git(&repo, &["switch", "-q", "-c", "cf4/T-63"]);
        fs::write(repo.join("kept.txt"), "work from before\n").unwrap();
        worker_git(&repo, &["add", "kept.txt"]);
        worker_git(&repo, &["commit", "-q", "-m", "from before"]);
        let before = git::rev_parse_head(&repo).unwrap();
        worker_git(&repo, &["switch", "-q", "main"]);

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        assert!(mgr.create_copy(&repo, "demo", "T-63", None).is_err());
        assert_eq!(git::rev_parse_ref(&repo, "cf4/T-63").unwrap(), before);
    }

    #[cfg(unix)]
    #[test]
    fn a_hook_of_the_projects_that_commits_after_the_merge_does_not_make_accept_say_it_failed() {
        use std::os::unix::fs::PermissionsExt;
        // The project's own `post-merge` hook writes a file and commits it: the checkout ends
        // one commit past the merge. The work is in, and accept says so.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        git::run_git(&repo, &["config", "user.name", "Demo"]).unwrap();
        git::run_git(&repo, &["config", "user.email", "demo@example.com"]).unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-70", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(repo.join("other.txt"), "theirs\n").unwrap();
        git::stage_individual_paths(&repo, &["other.txt".into()]).unwrap();
        git::commit_staged(&repo, "moved on").unwrap();
        fs::write(copy.join("feature.txt"), "new\n").unwrap();
        let hooks = repo.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("post-merge");
        fs::write(
            &hook,
            "#!/bin/sh\necho updated > stamp\ngit add -- stamp && git commit --quiet -m 'refresh the stamp'\n",
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

        let outcome = mgr.accept_copy(&repo, &rec, "feature").unwrap();
        assert_merged_for_real(&repo, copy, &outcome);
        assert!(repo.join("stamp").is_file(), "the project's hook did not run");
    }

    #[cfg(unix)]
    #[test]
    fn a_lent_file_whose_mode_or_link_was_changed_keeps_the_copy_and_an_untouched_one_does_not() {
        use std::os::unix::fs::{symlink, PermissionsExt};
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "local/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();
        let local = repo.join("local");
        fs::create_dir_all(&local).unwrap();
        fs::write(local.join("build"), "#!/bin/sh\n").unwrap();
        fs::set_permissions(local.join("build"), fs::Permissions::from_mode(0o644)).unwrap();
        // A link whose own name is not as long as what it points to holds.
        fs::write(local.join("payload"), "more bytes than the link's own name has\n").unwrap();
        fs::write(local.join("other"), "x\n").unwrap();
        symlink("payload", local.join("latest")).unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        // Untouched, links and all: nothing in it exists nowhere else, and the copy goes.
        let rec = mgr.create_copy(&repo, "demo", "T-71", None).unwrap();
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));

        // Made executable in the copy: that is a change, and it is in the copy alone.
        let rec = mgr.create_copy(&repo, "demo", "T-72", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::set_permissions(copy.join("local/build"), fs::Permissions::from_mode(0o755)).unwrap();
        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { blocking_paths, .. } => assert_eq!(blocking_paths, ["local/build"]),
            other => panic!("expected Kept, got {other:?}"),
        }

        // A link pointed somewhere else in the copy.
        let rec = mgr.create_copy(&repo, "demo", "T-73", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::remove_file(copy.join("local/latest")).unwrap();
        symlink("other", copy.join("local/latest")).unwrap();
        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { blocking_paths, .. } => assert_eq!(blocking_paths, ["local/latest"]),
            other => panic!("expected Kept, got {other:?}"),
        }
    }

    #[test]
    fn a_path_the_workers_own_commits_touched_is_not_lent_to_the_copy_later() {
        // The worker committed a file named `sample` and later renamed it. The project now
        // lends a private file of that name. The worker's commits do not hold that private
        // file, and accept must not say they do.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".worktreeinclude"), "sample\n").unwrap();
        git::stage_individual_paths(&repo, &[".worktreeinclude".into()]).unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let mut rec = mgr.create_copy(&repo, "demo", "T-74", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("sample"), "the worker's own fixture\n").unwrap();
        worker_git(copy, &["add", "sample"]);
        worker_git(copy, &["commit", "-q", "-m", "a fixture"]);
        worker_git(copy, &["mv", "sample", "example"]);
        worker_git(copy, &["commit", "-q", "-m", "renamed"]);
        fs::write(repo.join("sample"), "the person's private bytes\n").unwrap();

        assert!(mgr.to_lend(&repo, &rec).unwrap().is_empty());
        rec.carried_paths.extend(mgr.to_lend(&repo, &rec).unwrap());
        mgr.lend(&repo, &rec).unwrap();
        assert!(!copy.join("sample").exists());
        // The work goes in: what it leaves is `example`, and the person's own `sample` is
        // not touched. Accept does not say the worker committed something private.
        let outcome = mgr.accept_copy(&repo, &rec, "feature").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(
            fs::read_to_string(repo.join("example")).unwrap(),
            "the worker's own fixture\n"
        );
        assert_eq!(
            fs::read_to_string(repo.join("sample")).unwrap(),
            "the person's private bytes\n"
        );
    }

    #[test]
    fn what_the_project_no_longer_lends_is_not_lent_to_a_copy_again() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "local-note\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "local-note\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();
        fs::write(repo.join("local-note"), "first\n").unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-75", None).unwrap();
        let copy = Path::new(&rec.path);
        assert_eq!(rec.carried_paths, ["local-note"]);
        // The worker deleted it; the person has since stopped lending it and changed it.
        fs::remove_file(copy.join("local-note")).unwrap();
        fs::write(repo.join(".worktreeinclude"), "").unwrap();
        fs::write(repo.join("local-note"), "not offered any more\n").unwrap();

        mgr.lend(&repo, &rec).unwrap();
        assert!(!copy.join("local-note").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_was_lent_half_way_gets_the_rest_on_the_next_try() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "inputs/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "inputs\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let mut rec = mgr.create_copy(&repo, "demo", "T-76", None).unwrap();
        let copy = Path::new(&rec.path);

        let inputs = repo.join("inputs");
        fs::create_dir_all(inputs.join("deep")).unwrap();
        fs::write(inputs.join("a"), "readable\n").unwrap();
        fs::write(inputs.join("deep/b"), "not yet readable\n").unwrap();
        fs::set_permissions(inputs.join("deep/b"), fs::Permissions::from_mode(0o000)).unwrap();
        rec.carried_paths.extend(mgr.to_lend(&repo, &rec).unwrap());
        assert!(mgr.lend(&repo, &rec).is_err());

        // The worker has made a file of its own there meanwhile; it is not written over.
        fs::create_dir_all(copy.join("inputs")).unwrap();
        fs::write(copy.join("inputs/mine"), "the worker's\n").unwrap();
        fs::set_permissions(inputs.join("deep/b"), fs::Permissions::from_mode(0o600)).unwrap();
        mgr.lend(&repo, &rec).unwrap();
        assert_eq!(fs::read_to_string(copy.join("inputs/a")).unwrap(), "readable\n");
        assert_eq!(
            fs::read_to_string(copy.join("inputs/deep/b")).unwrap(),
            "not yet readable\n"
        );
        assert_eq!(fs::read_to_string(copy.join("inputs/mine")).unwrap(), "the worker's\n");
    }

    #[test]
    fn a_checkout_git_has_registered_where_the_copy_would_go_is_left_as_it_is() {
        // A checkout was made at the place a copy would get, and its folder was then moved
        // by hand. Git still has it registered there, with what was staged in it. Making the
        // copy is refused, and the moved checkout still works afterwards.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let copies = tmp.path().join("copies");
        fs::create_dir_all(copies.join("demo")).unwrap();
        let old = copies.join("demo/T-77");
        let moved = tmp.path().join("saved-by-hand");
        git::run_git(&repo, &["worktree", "add", "--detach", &old.to_string_lossy(), "HEAD"]).unwrap();
        fs::write(old.join("app.txt"), "staged there\n").unwrap();
        git::run_git(&old, &["add", "app.txt"]).unwrap();
        fs::rename(&old, &moved).unwrap();
        assert_eq!(git::run_git_text(&moved, &["show", ":app.txt"]).unwrap(), "staged there");

        let mgr = WorktreeManager::new(&copies);
        assert!(mgr.create_copy(&repo, "demo", "T-77", None).is_err());
        assert_eq!(git::run_git_text(&moved, &["show", ":app.txt"]).unwrap(), "staged there");
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_that_a_program_is_working_in_is_not_removed_whoever_started_the_program() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-80", None).unwrap();
        let copy = Path::new(&rec.path);

        // Left running there by a shell with job control, in a group of its own: nothing but
        // the folder it works in ties it to the copy.
        let pid_file = tmp.path().join("pid");
        let started = cf_process::Program::new("/bin/sh")
            .args([
                "-c".to_owned(),
                format!(
                    "set -m; sh -c 'trap \"\" HUP; echo $$ > {}; exec sleep 30' </dev/null >/dev/null 2>&1 &",
                    pid_file.display()
                ),
            ])
            .cwd(copy)
            .output()
            .unwrap();
        assert!(started.success());
        let mut pid = String::new();
        for _ in 0..100 {
            pid = fs::read_to_string(&pid_file).unwrap_or_default().trim().to_owned();
            if !pid.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!pid.is_empty());

        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        let _ = cf_process::Program::new("kill").args(["-KILL", &pid]).output();
        match kept {
            RemoveOutcome::Kept { explanation, .. } => {
                assert_eq!(explanation, format!("a program is still working in it (process {pid})"));
            }
            other => panic!("expected Kept, got {other:?}"),
        }
        assert!(copy.is_dir());

        // With the program gone, the copy goes.
        for _ in 0..100 {
            if cf_process::tree::working_in(copy) == Some(Vec::new()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
    }

    #[cfg(unix)]
    #[test]
    fn while_a_program_works_in_a_copy_nothing_in_it_is_judged_yet() {
        // A program that works in the copy may be about to save. What the copy holds is
        // looked at only once nobody works in it: looked at before, a save that lands between
        // the look and the removal is thrown away with the copy. So a copy with somebody in
        // it is kept for that reason, whatever else is true of it.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "local/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();
        fs::create_dir_all(repo.join("local")).unwrap();
        fs::write(repo.join("local/note"), "as lent\n").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-81", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("local/note"), "saved a moment ago\n").unwrap();

        let pid_file = tmp.path().join("pid");
        let started = cf_process::Program::new("/bin/sh")
            .args([
                "-c".to_owned(),
                format!(
                    "set -m; sh -c 'trap \"\" HUP; echo $$ > {}; exec sleep 30' </dev/null >/dev/null 2>&1 &",
                    pid_file.display()
                ),
            ])
            .cwd(copy)
            .output()
            .unwrap();
        assert!(started.success());
        let mut pid = String::new();
        for _ in 0..100 {
            pid = fs::read_to_string(&pid_file).unwrap_or_default().trim().to_owned();
            if !pid.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(!pid.is_empty());
        let kept = mgr.remove_copy(&repo, &rec).unwrap();
        let _ = cf_process::Program::new("kill").args(["-KILL", &pid]).output();
        match kept {
            RemoveOutcome::Kept { explanation, .. } => {
                assert_eq!(explanation, format!("a program is still working in it (process {pid})"));
            }
            other => panic!("expected Kept, got {other:?}"),
        }
        // With the program gone, what it saved is seen, and keeps the copy.
        for _ in 0..100 {
            if cf_process::tree::working_in(copy) == Some(Vec::new()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { blocking_paths, .. } => assert_eq!(blocking_paths, ["local/note"]),
            other => panic!("expected Kept, got {other:?}"),
        }
    }

    #[test]
    fn a_checkout_registered_under_another_spelling_of_the_copys_place_is_left_as_it_is() {
        // As above, with the checkout registered under a name that differs from the copy's
        // only in upper and lower case. Where the two are one folder to the system (macOS),
        // git takes them for one and refuses; the checkout that was there, moved by hand
        // since, must still work afterwards. Where they are two, the copy is simply made.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let copies = tmp.path().join("copies");
        fs::create_dir_all(copies.join("demo")).unwrap();
        let old = copies.join("demo/t-78");
        let moved = tmp.path().join("saved-by-hand");
        git::run_git(&repo, &["worktree", "add", "--detach", &old.to_string_lossy(), "HEAD"]).unwrap();
        fs::write(old.join("app.txt"), "staged there\n").unwrap();
        git::run_git(&old, &["add", "app.txt"]).unwrap();
        fs::rename(&old, &moved).unwrap();
        assert_eq!(git::run_git_text(&moved, &["show", ":app.txt"]).unwrap(), "staged there");

        let mgr = WorktreeManager::new(&copies);
        let _ = mgr.create_copy(&repo, "demo", "T-78", None);
        assert_eq!(git::run_git_text(&moved, &["show", ":app.txt"]).unwrap(), "staged there");
    }

    #[test]
    fn a_name_the_work_used_is_not_lent_whatever_the_copy_has_checked_out_at_the_time() {
        // The worker committed a fixture named `sample` on the task's branch, and one named
        // `other` on a branch of its own. A terminal is started again while the copy stands
        // at the commit the task began from. The project now lends private files of both
        // names. Neither is lent: back on its branch, the worker's commits would look as if
        // they held the person's private file.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".worktreeinclude"), "sample\nother\n").unwrap();
        git::stage_individual_paths(&repo, &[".worktreeinclude".into()]).unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let mut rec = mgr.create_copy(&repo, "demo", "T-79", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("sample"), "the worker's own fixture\n").unwrap();
        worker_git(copy, &["add", "sample"]);
        worker_git(copy, &["commit", "-q", "-m", "a fixture"]);
        worker_git(copy, &["switch", "-q", "-c", "try-it", &rec.base_commit]);
        fs::write(copy.join("other"), "another fixture\n").unwrap();
        worker_git(copy, &["add", "other"]);
        worker_git(copy, &["commit", "-q", "-m", "tried"]);
        worker_git(copy, &["switch", "-q", "--detach", &rec.base_commit]);
        worker_git(copy, &["branch", "-q", "-D", "try-it"]);
        fs::write(repo.join("sample"), "the person's private bytes\n").unwrap();
        fs::write(repo.join("other"), "more private bytes\n").unwrap();

        assert!(mgr.to_lend(&repo, &rec).unwrap().is_empty());
        rec.carried_paths.extend(mgr.to_lend(&repo, &rec).unwrap());
        mgr.lend(&repo, &rec).unwrap();
        assert!(!copy.join("sample").exists());
        assert!(!copy.join("other").exists());

        // Back on the task's branch, the worker is not accused of having committed something
        // private. The work would put its `sample` where the person now has one of their
        // own, and that is what accept says; the person's file is as it was.
        worker_git(copy, &["switch", "-q", &rec.branch]);
        match mgr.accept_copy(&repo, &rec, "feature").unwrap() {
            AcceptOutcome::BlockedByMainFiles { paths, .. } => assert_eq!(paths, ["sample"]),
            other => panic!("expected the person's own file to be in the way, got {other:?}"),
        }
        assert_eq!(
            fs::read_to_string(repo.join("sample")).unwrap(),
            "the person's private bytes\n"
        );
        // With the person's file out of the way, the work goes in.
        fs::remove_file(repo.join("sample")).unwrap();
        let outcome = mgr.accept_copy(&repo, &rec, "feature").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
        assert_eq!(
            fs::read_to_string(repo.join("sample")).unwrap(),
            "the worker's own fixture\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_lent_folder_is_compared_as_a_folder_and_one_left_alone_does_not_keep_the_copy() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "local/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();
        // Folders and files that more people may write to than a new file's default allows:
        // lending must hand them over as they are, or every copy would look changed.
        let local = repo.join("local");
        fs::create_dir_all(local.join("shared")).unwrap();
        fs::write(local.join("shared/list"), "x\n").unwrap();
        fs::write(local.join("note"), "y\n").unwrap();
        fs::set_permissions(&local, fs::Permissions::from_mode(0o775)).unwrap();
        fs::set_permissions(local.join("shared"), fs::Permissions::from_mode(0o777)).unwrap();
        fs::set_permissions(local.join("shared/list"), fs::Permissions::from_mode(0o666)).unwrap();
        fs::set_permissions(local.join("note"), fs::Permissions::from_mode(0o664)).unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        // Left alone: the copy goes.
        let rec = mgr.create_copy(&repo, "demo", "T-82", None).unwrap();
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));

        // A lent folder closed to everyone else in the copy: that is a change.
        let rec = mgr.create_copy(&repo, "demo", "T-83", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::set_permissions(copy.join("local/shared"), fs::Permissions::from_mode(0o700)).unwrap();
        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { blocking_paths, .. } => assert_eq!(blocking_paths, ["local/shared"]),
            other => panic!("expected Kept, got {other:?}"),
        }

        // A bit beside the nine that say who may read, write and enter: only the owner of a
        // file in the folder may now remove it.
        let rec = mgr.create_copy(&repo, "demo", "T-90", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::set_permissions(copy.join("local/shared"), fs::Permissions::from_mode(0o1777)).unwrap();
        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { blocking_paths, .. } => assert_eq!(blocking_paths, ["local/shared"]),
            other => panic!("expected Kept, got {other:?}"),
        }

        // A lent file with an empty folder in its place: nothing inside to compare, and a
        // change all the same.
        let rec = mgr.create_copy(&repo, "demo", "T-84", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::remove_file(copy.join("local/note")).unwrap();
        fs::create_dir(copy.join("local/note")).unwrap();
        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Kept { blocking_paths, .. } => assert_eq!(blocking_paths, ["local/note"]),
            other => panic!("expected Kept, got {other:?}"),
        }
    }

    #[test]
    fn the_projects_branch_is_known_by_its_full_name_when_a_tag_is_named_the_same() {
        // With a tag of the branch's name git shortens the branch to `heads/v2`. The options
        // the person set for merges into `v2` are still set aside for accept's own step.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        git::run_git(&repo, &["switch", "-q", "-c", "v2"]).unwrap();
        git::run_git(&repo, &["tag", "v2"]).unwrap();
        git::run_git(&repo, &["config", "branch.v2.mergeOptions", "--verify-signatures"]).unwrap();
        assert_eq!(git::current_branch(&repo).unwrap(), "v2");

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-85", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("feature.txt"), "done\n").unwrap();
        // The project moved on too, so that there is a merge to make.
        fs::write(repo.join("meanwhile.txt"), "x\n").unwrap();
        git::stage_individual_paths(&repo, &["meanwhile.txt".into()]).unwrap();
        git::commit_staged(&repo, "meanwhile").unwrap();
        let outcome = mgr.accept_copy(&repo, &rec, "feature").unwrap();
        assert_merged_for_real(&repo, copy, &outcome);
    }

    #[test]
    fn when_git_stops_the_step_for_a_reason_of_its_own_accept_says_that_reason() {
        // The person has git verify signatures on every merge. The merge accept makes is not
        // signed, so git refuses it. Accept says what git said, and does not make it a file
        // of the person's that would be written over.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        git::run_git(&repo, &["config", "merge.verifySignatures", "true"]).unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-86", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("feature.txt"), "done\n").unwrap();
        fs::write(repo.join("meanwhile.txt"), "x\n").unwrap();
        git::stage_individual_paths(&repo, &["meanwhile.txt".into()]).unwrap();
        git::commit_staged(&repo, "meanwhile").unwrap();
        let head = git::rev_parse_head(&repo).unwrap();

        let said = match mgr.accept_copy(&repo, &rec, "feature") {
            Err(why) => why.to_string(),
            Ok(outcome) => panic!("expected git's refusal, got {outcome:?}"),
        };
        assert!(said.contains("signature"), "{said}");
        assert!(!said.contains("files of yours"), "{said}");
        assert_eq!(git::rev_parse_head(&repo).unwrap(), head);
        assert!(!repo.join("feature.txt").exists());
    }

    #[test]
    fn a_checkout_on_the_copys_branch_before_its_first_commit_is_left_as_it_is() {
        // Someone has a checkout elsewhere on a branch of the copy's name that has no commit
        // yet. To git such a branch is not there, and it is in use all the same: the copy is
        // refused. The checkout that was there is as it was, with what is staged in it and
        // what is not.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let other = tmp.path().join("someones-own");
        git::run_git(
            &repo,
            &["worktree", "add", "--orphan", "-b", "cf4/T-87", &other.to_string_lossy()],
        )
        .unwrap();
        fs::write(other.join("draft.txt"), "staged\n").unwrap();
        git::run_git(&other, &["add", "draft.txt"]).unwrap();
        fs::write(other.join("draft.txt"), "not yet staged\n").unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        assert!(mgr.create_copy(&repo, "demo", "T-87", None).is_err());
        assert_eq!(git::run_git_text(&other, &["show", ":draft.txt"]).unwrap(), "staged");
        assert_eq!(fs::read_to_string(other.join("draft.txt")).unwrap(), "not yet staged\n");
    }

    #[test]
    fn a_new_copy_that_is_discarded_takes_nothing_but_itself() {
        // A copy that was made and then not given to anyone goes again, and the next try
        // gets its place. A checkout of somebody's that happens to stand on a branch of the
        // same name is not the copy: only what is at the copy's own folder is taken.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-88", None).unwrap();
        mgr.discard_new_copy(&repo, &rec);
        assert!(!Path::new(&rec.path).exists());
        assert!(!git::branch_exists(&repo, "cf4/T-88"));
        mgr.create_copy(&repo, "demo", "T-88", None).unwrap();

        // A record that names a branch somebody's checkout stands on, at another folder.
        let other = tmp.path().join("someones-own");
        git::run_git(&repo, &["worktree", "add", "-b", "theirs", &other.to_string_lossy()]).unwrap();
        fs::write(other.join("draft.txt"), "theirs\n").unwrap();
        let not_ours = WorktreeRecord {
            task_id: "T-89".into(),
            path: tmp.path().join("copies/demo/T-89").to_string_lossy().into_owned(),
            branch: "theirs".into(),
            base_commit: rec.base_commit.clone(),
            carried_paths: Vec::new(),
            uncopied_main_changes: Vec::new(),
            git_name: None,
        };
        mgr.discard_new_copy(&repo, &not_ours);
        assert_eq!(fs::read_to_string(other.join("draft.txt")).unwrap(), "theirs\n");
        assert!(git::branch_exists(&repo, "theirs"));
    }

    #[cfg(unix)]
    #[test]
    fn a_lent_folder_nobody_may_write_to_goes_with_its_copy_when_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "vendor/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "vendor\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();
        let vendor = repo.join("vendor");
        fs::create_dir_all(vendor.join("pkg")).unwrap();
        fs::write(vendor.join("pkg/lib"), "x\n").unwrap();
        fs::set_permissions(vendor.join("pkg"), fs::Permissions::from_mode(0o550)).unwrap();
        fs::set_permissions(&vendor, fs::Permissions::from_mode(0o550)).unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-91", None).unwrap();
        let outcome = mgr.remove_copy(&repo, &rec);
        // So that the test's own folder can be cleared away afterwards.
        fs::set_permissions(&vendor, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(vendor.join("pkg"), fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(outcome, Ok(RemoveOutcome::Removed { .. })), "{outcome:?}");
        assert!(!Path::new(&rec.path).exists());
    }

    #[test]
    fn a_change_of_the_persons_that_git_will_not_write_over_is_named() {
        // The person has changed a file of the project's and not committed it, and the work
        // changes the same file. Git refuses the step. Accept names the file, and the
        // person's change is as it was.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-92", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("app.txt"), "line1\nline2\nthe work's line\n").unwrap();
        fs::write(repo.join("meanwhile.txt"), "x\n").unwrap();
        git::stage_individual_paths(&repo, &["meanwhile.txt".into()]).unwrap();
        git::commit_staged(&repo, "meanwhile").unwrap();
        fs::write(repo.join("app.txt"), "the person's line\nline1\nline2\n").unwrap();

        // Git's own words name the file; the board names none out of them.
        match mgr.accept_copy(&repo, &rec, "feature").unwrap() {
            AcceptOutcome::BlockedByMainFiles { paths, message } => {
                assert!(paths.is_empty() && message.contains("In git's own words: ") && message.contains("\tapp.txt\n"), "{message}");
            }
            other => panic!("expected the person's change to be in the way, got {other:?}"),
        }
        assert_eq!(
            fs::read_to_string(repo.join("app.txt")).unwrap(),
            "the person's line\nline1\nline2\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_lent_or_taken_away_through_a_link() {
        use std::os::unix::fs::symlink;
        // The project has a link, in its commits, to a folder of the person's elsewhere, and
        // lends a folder that lies beyond the link. In a copy the same link leads to the
        // same place: lending through it would write into the person's own folder, and
        // taking the copy away would delete it there.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let elsewhere = tmp.path().join("the-persons-inputs");
        fs::create_dir_all(elsewhere.join("readonly")).unwrap();
        fs::write(elsewhere.join("readonly/data"), "the only copy\n").unwrap();
        symlink(&elsewhere, repo.join("assets")).unwrap();
        fs::write(repo.join(".worktreeinclude"), "assets/readonly\n").unwrap();
        git::stage_individual_paths(&repo, &["assets".into(), ".worktreeinclude".into()]).unwrap();
        git::commit_staged(&repo, "a link to inputs").unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-96", None).unwrap();
        assert!(rec.carried_paths.is_empty(), "{:?}", rec.carried_paths);
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
        assert_eq!(
            fs::read_to_string(elsewhere.join("readonly/data")).unwrap(),
            "the only copy\n"
        );

        // A record that names such a path all the same (written down before this rule):
        // taking the copy away does not go through the link either.
        let rec = mgr.create_copy(&repo, "demo", "T-97", None).unwrap();
        let rec = WorktreeRecord {
            carried_paths: vec!["assets/readonly".into()],
            ..rec
        };
        let _ = mgr.remove_copy(&repo, &rec);
        assert_eq!(
            fs::read_to_string(elsewhere.join("readonly/data")).unwrap(),
            "the only copy\n"
        );
    }

    #[cfg(unix)]
    #[test]
    fn what_the_project_reaches_through_a_link_of_its_own_is_still_lent_into_a_real_folder() {
        use std::os::unix::fs::symlink;
        // The person keeps their harness settings elsewhere and has a link to them in the
        // project, in no commit. A copy has no such link: the file is lent into a folder of
        // the copy's own, and goes with the copy; the person's file is as it was.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let kept_elsewhere = tmp.path().join("dotfiles/claude");
        fs::create_dir_all(&kept_elsewhere).unwrap();
        fs::write(kept_elsewhere.join("settings.local.json"), "{}\n").unwrap();
        symlink(&kept_elsewhere, repo.join(".claude")).unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-98", None).unwrap();
        let copy = Path::new(&rec.path);
        assert_eq!(rec.carried_paths, [".claude/settings.local.json"]);
        assert!(fs::symlink_metadata(copy.join(".claude")).unwrap().is_dir());
        assert_eq!(
            fs::read_to_string(copy.join(".claude/settings.local.json")).unwrap(),
            "{}\n"
        );
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
        assert_eq!(
            fs::read_to_string(kept_elsewhere.join("settings.local.json")).unwrap(),
            "{}\n"
        );
    }

    #[test]
    fn a_file_git_will_not_write_over_is_named_as_it_is_named() {
        // A name that begins with a space: `date` pads a day of the month that way. The
        // person changed the file and did not commit it; the work changes it too.
        let dated = " 2 December report.txt";
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(dated), "one\n").unwrap();
        git::stage_individual_paths(&repo, &[dated.into()]).unwrap();
        git::commit_staged(&repo, "a report").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-99", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join(dated), "the work's\n").unwrap();
        fs::write(repo.join("meanwhile.txt"), "x\n").unwrap();
        git::stage_individual_paths(&repo, &["meanwhile.txt".into()]).unwrap();
        git::commit_staged(&repo, "meanwhile").unwrap();
        fs::write(repo.join(dated), "the person's\n").unwrap();

        match mgr.accept_copy(&repo, &rec, "a report").unwrap() {
            AcceptOutcome::BlockedByMainFiles { paths, message } => {
                assert!(paths.is_empty() && message.contains(&format!("\t{dated}\n")), "{message}");
            }
            other => panic!("expected the person's change to be in the way, got {other:?}"),
        }
    }

    #[test]
    fn only_what_git_itself_will_not_write_over_is_named() {
        // The work changes two files. The person has changed one of them and not committed
        // it; of the other they have already staged the very version the work brings. Git
        // stops for the first alone, and that is the one accept names.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join("draft.txt"), "one\n").unwrap();
        fs::write(repo.join("shared.txt"), "one\n").unwrap();
        git::stage_individual_paths(&repo, &["draft.txt".into(), "shared.txt".into()]).unwrap();
        git::commit_staged(&repo, "two files").unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-95", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("draft.txt"), "the work's\n").unwrap();
        fs::write(copy.join("shared.txt"), "the work's\n").unwrap();
        fs::write(repo.join("meanwhile.txt"), "x\n").unwrap();
        git::stage_individual_paths(&repo, &["meanwhile.txt".into()]).unwrap();
        git::commit_staged(&repo, "meanwhile").unwrap();
        fs::write(repo.join("draft.txt"), "the person's\n").unwrap();
        fs::write(repo.join("shared.txt"), "the work's\n").unwrap();
        git::run_git(&repo, &["add", "shared.txt"]).unwrap();

        match mgr.accept_copy(&repo, &rec, "feature").unwrap() {
            AcceptOutcome::BlockedByMainFiles { paths, message } => {
                assert!(paths.is_empty() && message.contains("\tdraft.txt\n") && !message.contains("shared.txt"), "{message}");
            }
            other => panic!("expected the person's change to be in the way, got {other:?}"),
        }
        assert_eq!(fs::read_to_string(repo.join("draft.txt")).unwrap(), "the person's\n");
        // With that one change put aside, the work goes in.
        fs::write(repo.join("draft.txt"), "one\n").unwrap();
        let outcome = mgr.accept_copy(&repo, &rec, "feature").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_is_taken_away_on_the_persons_word_but_never_from_under_a_program() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-100", None).unwrap();
        let copy = Path::new(&rec.path);
        // Work that is in no commit of the project's, and a file in no commit at all.
        fs::write(copy.join("feature.txt"), "done\n").unwrap();
        worker_git(copy, &["add", "feature.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "work"]);
        fs::write(copy.join("notes.txt"), "the worker's notes\n").unwrap();
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Kept { .. }));

        // A program works in it: not even the person's word takes the folder from under it.
        let pid_file = tmp.path().join("pid");
        let started = cf_process::Program::new("/bin/sh")
            .args([
                "-c".to_owned(),
                format!(
                    "set -m; sh -c 'trap \"\" HUP; echo $$ > {}; exec sleep 30' </dev/null >/dev/null 2>&1 &",
                    pid_file.display()
                ),
            ])
            .cwd(copy)
            .output()
            .unwrap();
        assert!(started.success());
        let mut pid = String::new();
        for _ in 0..100 {
            pid = fs::read_to_string(&pid_file).unwrap_or_default().trim().to_owned();
            if !pid.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        let kept = mgr.remove_copy_anyway(&repo, &rec).unwrap();
        let _ = cf_process::Program::new("kill").args(["-KILL", &pid]).output();
        match kept {
            RemoveOutcome::Kept { explanation, .. } => {
                assert_eq!(explanation, format!("a program is still working in it (process {pid})"));
            }
            other => panic!("expected Kept, got {other:?}"),
        }
        assert!(copy.join("notes.txt").exists());
        for _ in 0..100 {
            if cf_process::tree::working_in(copy) == Some(Vec::new()) {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }

        // With nobody in it, it goes on their word: the folder and the files beside it. The
        // task's branch is left, with the commit that is in no branch of the project's, and
        // the command for it is named.
        match mgr.remove_copy_anyway(&repo, &rec).unwrap() {
            RemoveOutcome::Removed {
                branch_left: Some(why),
            } => assert!(why.contains("git branch -D cf4/T-100") && why.contains("is not in main's history"), "{why}"),
            other => panic!("expected Removed with its branch left, got {other:?}"),
        }
        assert!(!copy.exists());
        git::run_git(&repo, &["cat-file", "-e", "refs/heads/cf4/T-100:feature.txt"]).unwrap();
        // Asked again, there is no copy, and that is what is said.
        assert!(matches!(
            mgr.remove_copy_anyway(&repo, &rec).unwrap(),
            RemoveOutcome::NotThere {
                branch_deleted: None,
                branch_left: Some(_)
            }
        ));
    }

    /// A project that ignores `*.tmp`, and a copy of it for T-100 that holds a commit of the
    /// worker's on the task's branch and a build file that is in no commit.
    fn a_copy_with_work_and_a_build_file(tmp: &Path) -> (PathBuf, WorktreeManager, WorktreeRecord) {
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "*.tmp\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into()]).unwrap();
        git::commit_staged(&repo, "ignore build files").unwrap();
        let mgr = WorktreeManager::new(tmp.join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-100", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("feature.txt"), "done\n").unwrap();
        worker_git(copy, &["add", "feature.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "work"]);
        fs::write(copy.join("kept.tmp"), "a build file\n").unwrap();
        (repo, mgr, rec)
    }

    fn merged(mgr: &WorktreeManager, repo: &Path, rec: &WorktreeRecord) {
        let outcome = mgr.accept_copy(repo, rec, "feature").unwrap();
        assert!(matches!(outcome, AcceptOutcome::Merged { .. }), "{outcome:?}");
    }

    /// [`kept`], for where a kept outcome is at hand under that name.
    fn kept_as(outcome: RemoveOutcome) -> (String, Vec<String>, bool) {
        kept(outcome)
    }

    /// Why a copy was kept, and whether the person's word would remove it.
    fn kept(outcome: RemoveOutcome) -> (String, Vec<String>, bool) {
        match outcome {
            RemoveOutcome::Kept {
                explanation,
                blocking_paths,
                anyway_removes,
            } => (explanation, blocking_paths, anyway_removes),
            other => panic!("expected Kept, got {other:?}"),
        }
    }

    #[test]
    fn a_copy_is_known_by_gits_own_name_for_it() {
        let tmp = tempfile::tempdir().unwrap();
        let (_repo, _mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        assert_eq!(rec.git_name.as_deref(), Some("T-100"));
    }

    #[test]
    fn a_copy_whose_worker_left_the_tasks_branch_goes_on_the_persons_word() {
        // The worker went on on a branch of its own, or on none. Accept merges what the copy
        // has checked out, and the copy is kept for a build file. Asked to remove it all the
        // same, the board removes it: the copy is what git has at the copy's folder, on
        // whatever branch.
        for leave in [&["switch", "-q", "-c", "topic"][..], &["switch", "-q", "--detach"][..]] {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
            let copy = Path::new(&rec.path);
            worker_git(copy, leave);
            merged(&mgr, &repo, &rec);

            let (_, files, anyway_removes) = kept(mgr.remove_copy(&repo, &rec).unwrap());
            assert_eq!(files, ["kept.tmp"]);
            assert!(anyway_removes, "the person's word removes a copy kept for a file");

            assert!(
                matches!(
                    mgr.remove_copy_anyway(&repo, &rec).unwrap(),
                    RemoveOutcome::Removed { branch_left: Some(_) }
                ),
                "after {leave:?}"
            );
            assert!(!copy.exists());
            assert!(!git::worktree_registered(&repo, copy));
            // The task's branch is not the board's to judge here: it stays.
            assert!(git::branch_exists(&repo, "cf4/T-100"));
            assert!(repo.join("feature.txt").exists(), "the work is in the project");
        }
    }

    #[test]
    fn the_tasks_branch_stays_when_it_holds_work_the_person_was_not_shown() {
        // The worker committed on the task's branch, then went on from where the task began,
        // on a branch of its own. Accept merges what is checked out; the commit on the
        // task's branch is in no branch of the project's. The copy is kept for a build file,
        // and that is all the person is shown: their word removes the copy, not that commit.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        let copy = Path::new(&rec.path);
        worker_git(copy, &["switch", "-q", "-c", "topic", &rec.base_commit]);
        fs::write(copy.join("other.txt"), "more\n").unwrap();
        worker_git(copy, &["add", "other.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "other work"]);
        merged(&mgr, &repo, &rec);
        let (_, files, _) = kept(mgr.remove_copy(&repo, &rec).unwrap());
        assert_eq!(files, ["kept.tmp"]);

        match mgr.remove_copy_anyway(&repo, &rec).unwrap() {
            RemoveOutcome::Removed {
                branch_left: Some(why),
            } => assert!(why.contains("cf4/T-100"), "{why}"),
            other => panic!("expected Removed with its branch left, got {other:?}"),
        }
        assert!(!copy.exists());
        assert!(git::branch_exists(&repo, "cf4/T-100"));
        git::run_git(&repo, &["cat-file", "-e", "cf4/T-100:feature.txt"]).unwrap();
    }

    #[test]
    fn a_copy_that_was_moved_is_not_said_to_be_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        let copy = Path::new(&rec.path);
        worker_git(copy, &["switch", "-q", "--detach"]);
        merged(&mgr, &repo, &rec);
        let elsewhere = tmp.path().join("elsewhere");
        git::run_git(&repo, &["worktree", "move", &rec.path, &elsewhere.to_string_lossy()]).unwrap();

        // Asked either way, nothing is removed, and the answer says where git has it now.
        for asked in [
            mgr.remove_copy(&repo, &rec).unwrap(),
            mgr.remove_copy_anyway(&repo, &rec).unwrap(),
        ] {
            let (why, _, anyway_removes) = kept(asked);
            assert!(why.contains("moved") && why.contains("elsewhere"), "{why}");
            assert!(!anyway_removes, "the person's word does not reach a copy that was moved");
        }
        assert!(elsewhere.join("kept.tmp").exists());
        assert!(git::worktree_registered(&repo, &elsewhere));

        // Removed there by the person, there is no copy any more, and that is what is said.
        git::run_git(&repo, &["worktree", "remove", "--force", &elsewhere.to_string_lossy()])
            .unwrap();
        assert!(matches!(
            mgr.remove_copy(&repo, &rec).unwrap(),
            RemoveOutcome::NotThere { .. }
        ));
    }

    #[test]
    fn a_copy_whose_folder_is_away_keeps_what_git_holds_for_it_until_the_person_says() {
        // The folder was moved with the file manager, not with git. Git still has the
        // checkout, and with it what was staged there. The board does not tell git to let
        // go of it: that would leave the moved folder with no index, and what was staged
        // only there would be gone.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        let copy = Path::new(&rec.path);
        merged(&mgr, &repo, &rec);
        fs::write(copy.join("draft"), "staged\n").unwrap();
        worker_git(copy, &["add", "draft"]);
        fs::write(copy.join("draft"), "in the folder\n").unwrap();
        let elsewhere = tmp.path().join("elsewhere");
        fs::rename(copy, &elsewhere).unwrap();

        for asked in [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)] {
            let (why, _, anyway_removes) = kept(asked.unwrap());
            assert!(why.contains("git still has"), "{why}");
            assert!(
                why.contains("git worktree repair") && why.contains("git worktree remove --force"),
                "{why}"
            );
            assert!(!anyway_removes);
        }
        assert!(git::worktree_registered(&repo, copy), "the board told git to let go of it");

        // Git is told where the folder is now: what was staged is still there.
        git::run_git(&repo, &["worktree", "repair", &elsewhere.to_string_lossy()]).unwrap();
        let staged = git::run_git_text(&elsewhere, &["show", ":draft"]).unwrap();
        assert_eq!(staged.trim_end(), "staged");
        let (why, _, _) = kept(mgr.remove_copy(&repo, &rec).unwrap());
        assert!(why.contains("it was moved"), "{why}");

        // Deleted by hand instead, and git told so by the person: then there is no copy.
        fs::remove_dir_all(&elsewhere).unwrap();
        git::run_git(&repo, &["worktree", "prune"]).unwrap();
        assert!(matches!(
            mgr.remove_copy(&repo, &rec).unwrap(),
            RemoveOutcome::NotThere { branch_deleted: None, branch_left: Some(_) }
        ));
        // The branch stays, with its commits: the board deletes none that git would not.
        assert!(git::branch_exists(&repo, "cf4/T-100"));
    }

    #[test]
    fn a_copy_with_no_name_on_record_that_is_not_at_its_folder_is_never_guessed_at() {
        // A copy made before the board kept git's name for copies, moved with git. Nothing
        // says which of git's checkouts it is: not even the task's branch, which the person
        // may have checked out in the project itself to look at it. The board says it
        // cannot tell; on the person's word it lets go of its own row, and of nothing else.
        for looked_at_in_the_project in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
            let copy = Path::new(&rec.path);
            if looked_at_in_the_project {
                worker_git(copy, &["switch", "-q", "--detach"]);
            }
            merged(&mgr, &repo, &rec);
            let rec = WorktreeRecord { git_name: None, ..rec };
            let elsewhere = tmp.path().join("elsewhere");
            git::run_git(&repo, &["worktree", "move", &rec.path, &elsewhere.to_string_lossy()])
                .unwrap();
            if looked_at_in_the_project {
                git::run_git(&repo, &["switch", "-q", "cf4/T-100"]).unwrap();
            }

            let (why, _, anyway_removes) = kept(mgr.remove_copy(&repo, &rec).unwrap());
            assert!(why.contains("cannot tell") && why.contains("elsewhere"), "{why}");
            assert!(!why.contains("it was moved"), "a guess was given for an answer: {why}");
            // Nothing would be removed on the person's word, so removing is not what is
            // offered: the answer itself names how to have the board let go of it.
            assert!(!anyway_removes);
            assert!(why.contains("cf4 copy remove T-100 --anyway"), "{why}");

            match mgr.remove_copy_anyway(&repo, &rec).unwrap() {
                RemoveOutcome::NotThere {
                    branch_deleted: None,
                    branch_left: Some(why),
                } => assert!(why.contains("cf4/T-100"), "{why}"),
                other => panic!("expected the row let go of and the branch left, got {other:?}"),
            }
            assert!(git::branch_exists(&repo, "cf4/T-100"));
            assert!(elsewhere.join("kept.tmp").exists());
            assert!(git::worktree_registered(&repo, &elsewhere));
        }
    }

    #[test]
    fn a_copy_whose_whole_folder_of_copies_is_away_is_not_called_moved() {
        // Git writes its links relative, and the folder all the copies are in is away (a
        // disk that is not there). Two spellings of one missing place are one place.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        git::run_git(&repo, &["config", "worktree.useRelativePaths", "true"]).unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-100", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("feature.txt"), "done\n").unwrap();
        merged(&mgr, &repo, &rec);
        fs::rename(tmp.path().join("copies"), tmp.path().join("copies-away")).unwrap();

        for asked in [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)] {
            let (why, _, _) = kept(asked.unwrap());
            assert!(why.contains("git still has"), "{why}");
            assert!(!why.contains("it was moved"), "{why}");
        }
    }

    /// As [`a_copy_with_work_and_a_build_file`], with the worker gone on from where the task
    /// began on a branch of its own, and that merged: the commit on the task's branch is in
    /// no branch of the project's.
    fn a_merged_copy_whose_tasks_branch_holds_work_of_its_own(
        tmp: &Path,
    ) -> (PathBuf, WorktreeManager, WorktreeRecord) {
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp);
        let copy = Path::new(&rec.path);
        worker_git(copy, &["switch", "-q", "-c", "topic", &rec.base_commit]);
        fs::write(copy.join("other.txt"), "more\n").unwrap();
        worker_git(copy, &["add", "other.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "other work"]);
        merged(&mgr, &repo, &rec);
        (repo, mgr, rec)
    }

    #[test]
    fn the_tasks_branch_is_judged_by_its_own_tip_against_the_projects_own_branch() {
        let left_with_its_work = |repo: &Path, outcome: RemoveOutcome| {
            match outcome {
                RemoveOutcome::Removed {
                    branch_left: Some(_),
                } => {}
                other => panic!("expected Removed with its branch left, got {other:?}"),
            }
            git::run_git(repo, &["cat-file", "-e", "refs/heads/cf4/T-100:feature.txt"]).unwrap();
        };

        // The look an accept takes, which is the one that may delete the branch. A tag of
        // the branch's name, on history that is merged: it is the branch that is asked
        // about, and the branch that would be deleted.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_merged_copy_whose_tasks_branch_holds_work_of_its_own(tmp.path());
        git::run_git(&repo, &["tag", "cf4/T-100", &rec.base_commit]).unwrap();
        fs::remove_file(Path::new(&rec.path).join("kept.tmp")).unwrap();
        left_with_its_work(&repo, mgr.remove_copy(&repo, &rec).unwrap());

        // The project's folder on no branch, at the task's own tip, as when the person looks
        // at it there: "is it in what the project has checked out" would say yes, and the
        // commit would be on no branch once they switch back.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_merged_copy_whose_tasks_branch_holds_work_of_its_own(tmp.path());
        git::run_git(&repo, &["switch", "-q", "--detach", "refs/heads/cf4/T-100"]).unwrap();
        // A copy is judged by what is in it, whatever the project has checked out (here it
        // is kept for its build file); and its branch is left, with nothing compared.
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Kept { .. }));
        left_with_its_work(&repo, mgr.remove_copy_anyway(&repo, &rec).unwrap());
    }

    #[test]
    fn a_copy_is_found_when_git_writes_its_way_back_relative() {
        // `worktree.useRelativePaths`: git writes the way from its own folder for the
        // checkout to the checkout, not the whole path. The copy is where it always was.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "*.tmp\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into()]).unwrap();
        git::commit_staged(&repo, "ignore build files").unwrap();
        git::run_git(&repo, &["config", "worktree.useRelativePaths", "true"]).unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-100", None).unwrap();
        let copy = Path::new(&rec.path);
        fs::write(copy.join("feature.txt"), "done\n").unwrap();
        fs::write(copy.join("kept.tmp"), "a build file\n").unwrap();
        merged(&mgr, &repo, &rec);

        let (why, files, anyway_removes) = kept(mgr.remove_copy(&repo, &rec).unwrap());
        assert_eq!(files, ["kept.tmp"], "{why}");
        assert!(anyway_removes);
        assert!(matches!(
            mgr.remove_copy_anyway(&repo, &rec).unwrap(),
            RemoveOutcome::Removed { .. }
        ));
        assert!(!copy.exists());
    }

    #[test]
    fn the_way_back_for_a_moved_copy_can_be_pasted_whatever_its_folder_is_called() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        merged(&mgr, &repo, &rec);
        let elsewhere = tmp.path().join("saved copy");
        git::run_git(&repo, &["worktree", "move", &rec.path, &elsewhere.to_string_lossy()]).unwrap();
        let (why, _, _) = kept(mgr.remove_copy(&repo, &rec).unwrap());
        assert!(why.contains("saved copy' "), "the folder's name is not kept whole: {why}");
        assert!(!why.contains(" saved copy "), "{why}");
    }

    #[test]
    fn a_checkout_the_person_removed_is_said_to_have_been_gone_and_its_branch_to_be_left() {
        // The way out the board itself names for a moved copy: remove it there with git,
        // then ask again. Asked again, the board deletes the task's branch, which nothing
        // would be lost with, and says so; it does not say that nothing was removed.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        merged(&mgr, &repo, &rec);
        git::run_git(&repo, &["worktree", "remove", "--force", &rec.path]).unwrap();
        assert!(matches!(
            mgr.remove_copy(&repo, &rec).unwrap(),
            RemoveOutcome::NotThere { branch_deleted: None, branch_left: Some(_) }
        ));
        // The branch stays, with its commits: the board deletes none that git would not.
        assert!(git::branch_exists(&repo, "cf4/T-100"));
    }

    #[test]
    fn the_tasks_branch_is_judged_by_the_projects_branch_and_not_by_one_it_follows() {
        // The task's branch was set to follow another branch that has its commit. Git's own
        // "merged" would then mean "merged into what it follows". After an accept the board
        // deletes the branch only when its commits are in the project's branch as well.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        let copy = Path::new(&rec.path);
        worker_git(copy, &["branch", "-q", "elsewhere-too"]);
        worker_git(copy, &["branch", "-q", "--set-upstream-to=elsewhere-too", "cf4/T-100"]);
        worker_git(copy, &["switch", "-q", "-c", "topic", &rec.base_commit]);
        fs::write(copy.join("other.txt"), "more\n").unwrap();
        worker_git(copy, &["add", "other.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "other work"]);
        merged(&mgr, &repo, &rec);
        fs::remove_file(copy.join("kept.tmp")).unwrap();

        // The look an accept takes: the copy goes, and the branch stays.
        match mgr.remove_copy(&repo, &rec).unwrap() {
            RemoveOutcome::Removed {
                branch_left: Some(why),
            } => assert!(why.contains("is not in main's history"), "{why}"),
            other => panic!("expected Removed with its branch left, got {other:?}"),
        }
        assert!(git::branch_exists(&repo, "cf4/T-100"));
    }

    #[test]
    fn a_copy_is_removed_though_its_branch_cannot_be_deleted() {
        // Somebody has the task's branch checked out in a checkout of their own. The copy
        // goes; the branch stays, and the answer says so.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        let copy = Path::new(&rec.path);
        worker_git(copy, &["switch", "-q", "-c", "topic"]);
        merged(&mgr, &repo, &rec);
        let own = tmp.path().join("own");
        git::run_git(&repo, &["worktree", "add", "-q", &own.to_string_lossy(), "cf4/T-100"]).unwrap();

        match mgr.remove_copy_anyway(&repo, &rec).unwrap() {
            RemoveOutcome::Removed {
                branch_left: Some(why),
            } => assert!(why.contains("cf4/T-100"), "{why}"),
            other => panic!("expected Removed with its branch left, got {other:?}"),
        }
        assert!(!copy.exists());
        assert!(own.join("feature.txt").exists());
        assert!(git::branch_exists(&repo, "cf4/T-100"));
    }

    #[test]
    fn a_copy_is_not_judged_when_git_cannot_be_asked() {
        // The project's folder is away (renamed, or on a disk that is not there). Git cannot
        // be asked what it has, and that is not the same as git having nothing: the copy is
        // neither called "not a checkout" nor forgotten.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        let copy = Path::new(&rec.path);
        merged(&mgr, &repo, &rec);
        let away = tmp.path().join("repo-away");
        fs::rename(&repo, &away).unwrap();

        for asked in [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)] {
            assert!(asked.is_err(), "judged without git: {asked:?}");
        }
        assert!(copy.join("kept.tmp").exists());

        // The same when the copy's folder is away as well: nothing is known, nothing is said
        // to be gone.
        let copy_away = tmp.path().join("copy-away");
        fs::rename(copy, &copy_away).unwrap();
        for asked in [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)] {
            assert!(asked.is_err(), "judged without git: {asked:?}");
        }

        // Both back where they were, the copy is judged as before.
        fs::rename(&copy_away, copy).unwrap();
        fs::rename(&away, &repo).unwrap();
        let (_, files, anyway_removes) = kept(mgr.remove_copy(&repo, &rec).unwrap());
        assert_eq!(files, ["kept.tmp"]);
        assert!(anyway_removes);
    }

    #[cfg(unix)]
    #[test]
    fn a_copy_that_cannot_be_looked_into_is_not_judged() {
        use std::os::unix::fs::PermissionsExt;
        // The project can be read; the copy cannot (permissions, an access list). "Cannot be
        // seen" is not "is not there", and "cannot be read" is not "is not a checkout".
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        let copy = Path::new(&rec.path);
        merged(&mgr, &repo, &rec);
        let closed = |path: &Path, mode: u32| {
            fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        };

        // The folder the copy is in may not be searched.
        let parent = copy.parent().unwrap();
        closed(parent, 0o000);
        let asked = [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)];
        closed(parent, 0o755);
        for asked in asked {
            assert!(asked.is_err(), "judged a copy that could not be seen: {asked:?}");
        }
        assert!(git::worktree_registered(&repo, copy), "git was told to let go of it");

        // The copy's own word on which checkout it is may not be read.
        closed(&copy.join(".git"), 0o000);
        let asked = [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)];
        closed(&copy.join(".git"), 0o644);
        for asked in asked {
            assert!(asked.is_err(), "judged a copy that could not be read: {asked:?}");
        }
        assert!(copy.join("kept.tmp").exists());

        // Readable again, it is judged as before.
        let (_, files, _) = kept(mgr.remove_copy(&repo, &rec).unwrap());
        assert_eq!(files, ["kept.tmp"]);
    }

    #[test]
    fn a_copy_is_not_judged_by_another_repository_that_answers_at_the_projects_folder() {
        // The project's folder sits inside another repository and has lost its own `.git`
        // (a submodule that was taken out of use). Git, asked there, answers for the outer
        // repository, which knows nothing of the copy.
        let tmp = tempfile::tempdir().unwrap();
        let outer = tmp.path().join("outer");
        fs::create_dir_all(&outer).unwrap();
        init_repo(&outer);
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(&outer);
        let copy = Path::new(&rec.path);
        merged(&mgr, &repo, &rec);
        fs::rename(repo.join(".git"), repo.join(".git-away")).unwrap();

        for asked in [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)] {
            assert!(asked.is_err(), "judged by a repository that is not the copy's: {asked:?}");
        }
        assert!(copy.join("kept.tmp").exists());

        // The same with the copy's folder away, so that the copy cannot say which repository
        // it belongs to: the outer one does not have the commit the copy was made from, and
        // is not asked. It has a branch of the task's name of its own, merged; that stays.
        git::run_git(&outer, &["branch", "cf4/T-100"]).unwrap();
        fs::rename(copy, tmp.path().join("copy-away")).unwrap();
        for asked in [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)] {
            assert!(asked.is_err(), "judged by a repository that is not the copy's: {asked:?}");
        }
        assert!(git::branch_exists(&outer, "cf4/T-100"));
    }

    #[test]
    fn a_copy_whose_record_in_git_is_incomplete_is_not_judged() {
        // Git's folder for the checkout is there, with its index; the file that says where
        // the checkout is has gone. That is not "git has no such checkout".
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        let copy = Path::new(&rec.path);
        merged(&mgr, &repo, &rec);
        fs::remove_file(repo.join(".git/worktrees/T-100/gitdir")).unwrap();

        for asked in [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)] {
            assert!(asked.is_err(), "judged from an incomplete record: {asked:?}");
        }
        let away = tmp.path().join("copy-away");
        fs::rename(copy, &away).unwrap();
        for asked in [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)] {
            assert!(asked.is_err(), "judged from an incomplete record: {asked:?}");
        }
        assert!(repo.join(".git/worktrees/T-100/index").exists());
    }

    #[test]
    fn asking_for_a_kept_copy_to_be_removed_never_deletes_the_tasks_branch() {
        // Whether a branch may go is a question the board got wrong three ways: by what the
        // branch follows, by a tag of its name, and by another spelling of its name on a
        // file system that takes the two for one. So removing a kept copy leaves the
        // task's branch and names the command. Only an accept, which has just merged the
        // branch, deletes it.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        let copy = Path::new(&rec.path);
        merged(&mgr, &repo, &rec);
        // The person looks at the task's branch in the project, spelled another way. Where
        // the file system takes the spellings for one, the project then has the task's
        // branch checked out and nothing in git's list says so. (Elsewhere git refuses.)
        let _ = git::run_git(&repo, &["switch", "-q", "cf4/t-100"]);

        let (_, files, _) = kept(mgr.remove_kept_copy(&repo, &rec).unwrap());
        assert_eq!(files, ["kept.tmp"]);
        match mgr.remove_copy_anyway(&repo, &rec).unwrap() {
            RemoveOutcome::Removed {
                branch_left: Some(why),
            } => assert!(why.contains("git branch -d cf4/T-100"), "{why}"),
            other => panic!("expected Removed with its branch left, got {other:?}"),
        }
        assert!(!copy.exists());
        assert!(git::branch_exists(&repo, "cf4/T-100"));
        git::rev_parse_head(&repo).expect("what the project has checked out is still there");

        // Asked again, there is no copy; the branch is still left, with the command.
        match mgr.remove_kept_copy(&repo, &rec).unwrap() {
            RemoveOutcome::NotThere {
                branch_deleted: None,
                branch_left: Some(why),
            } => assert!(why.contains("git branch -d cf4/T-100"), "{why}"),
            other => panic!("expected NotThere with its branch left, got {other:?}"),
        }
        assert!(git::branch_exists(&repo, "cf4/T-100"));
    }

    #[test]
    fn a_copy_in_which_git_holds_work_for_an_unfinished_merge_is_kept() {
        // The worker had a draft it had not committed, merged another branch with
        // `--autostash` (git sets the draft aside for the merge), settled the conflict for
        // its own side, and reported before finishing the merge. Nothing shows as changed:
        // the draft is in a commit that git holds for this copy alone, on no branch.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-100", None).unwrap();
        let copy = Path::new(&rec.path);
        worker_git(copy, &["branch", "-q", "other"]);
        fs::write(copy.join("README.md"), "# mine\n").unwrap();
        worker_git(copy, &["commit", "-q", "-am", "mine"]);
        worker_git(copy, &["switch", "-q", "other"]);
        fs::write(copy.join("README.md"), "# theirs\n").unwrap();
        worker_git(copy, &["commit", "-q", "-am", "theirs"]);
        worker_git(copy, &["switch", "-q", "cf4/T-100"]);
        fs::write(copy.join("app.txt"), "the worker's draft\n").unwrap();
        // The merge stops at the conflict, with the draft set aside.
        let _ = git::run_git(copy, &["merge", "--autostash", "other"]);
        worker_git(copy, &["checkout", "--ours", "README.md"]);
        worker_git(copy, &["add", "README.md"]);
        let draft = git::run_git_text(copy, &["rev-parse", "--verify", "MERGE_AUTOSTASH"]).unwrap();
        assert!(git::status_porcelain_z(copy, true).unwrap().is_empty(), "nothing shows as changed");
        // It is not accepted while the merge is half done: a commit there would finish it
        // for the worker. And its draft is safe from a removal either way.
        let refused = mgr.accept_copy(&repo, &rec, "feature");
        assert!(
            matches!(&refused, Err(WorktreeError::NotMerged(why)) if why.contains("unfinished work") && why.contains("a merge")),
            "{refused:?}"
        );

        // Both careful looks keep it, and say what git is in the middle of.
        for asked in [mgr.remove_copy(&repo, &rec), mgr.remove_kept_copy(&repo, &rec)] {
            let (why, _, anyway_removes) = kept(asked.unwrap());
            assert!(why.contains("a merge"), "{why}");
            assert!(anyway_removes, "the person's word removes it, having been shown that");
        }
        assert!(copy.exists());
        let still = git::run_git_text(copy, &["rev-parse", "--verify", "MERGE_AUTOSTASH"]).unwrap();
        assert_eq!(still, draft);

        // On the person's word it goes.
        assert!(matches!(
            mgr.remove_copy_anyway(&repo, &rec).unwrap(),
            RemoveOutcome::Removed { .. }
        ));
        assert!(!copy.exists());
    }

    #[test]
    fn a_copy_git_is_in_the_middle_of_something_in_is_kept_whatever_that_is() {
        // A cherry-pick and a rebase that stopped at a conflict, and a bisect under way.
        let middle_of: [(&[&[&str]], &str); 3] = [
            (&[&["cherry-pick", "other"]], "a cherry-pick"),
            (&[&["rebase", "other"]], "a rebase"),
            (
                &[&["bisect", "start"], &["bisect", "bad"], &["bisect", "good", "HEAD~1"]],
                "a bisect",
            ),
        ];
        for (commands, what) in middle_of {
            let tmp = tempfile::tempdir().unwrap();
            let repo = tmp.path().join("repo");
            fs::create_dir_all(&repo).unwrap();
            init_repo(&repo);
            let mgr = WorktreeManager::new(tmp.path().join("copies"));
            let rec = mgr.create_copy(&repo, "demo", "T-100", None).unwrap();
            let copy = Path::new(&rec.path);
            worker_git(copy, &["branch", "-q", "other"]);
            fs::write(copy.join("README.md"), "# mine\n").unwrap();
            worker_git(copy, &["commit", "-q", "-am", "mine"]);
            worker_git(copy, &["switch", "-q", "other"]);
            fs::write(copy.join("README.md"), "# theirs\n").unwrap();
            worker_git(copy, &["commit", "-q", "-am", "theirs"]);
            worker_git(copy, &["switch", "-q", "cf4/T-100"]);
            for command in commands {
                let mut with_a_name = vec!["-c", "user.name=Worker", "-c", "user.email=worker@example.com"];
                with_a_name.extend(*command);
                let _ = git::run_git(copy, &with_a_name);
            }
            let (why, _, anyway_removes) = kept(mgr.remove_kept_copy(&repo, &rec).unwrap());
            assert!(why.contains(what), "in the middle of {what}: {why}");
            assert!(anyway_removes);
            assert!(copy.exists());
        }
    }

    /// A copy whose task branch says "# mine" in README.md, with a branch `other` beside it
    /// that says "# theirs" there and then adds a file: anything brought over from `other`
    /// stops at README.md. Nothing when this git cannot make a repository in `format`.
    fn a_copy_with_two_sides(
        tmp: &Path,
        format: &str,
    ) -> Option<(PathBuf, WorktreeManager, WorktreeRecord)> {
        let repo = tmp.join("repo");
        fs::create_dir_all(&repo).unwrap();
        git::run_git(&repo, &["init", "-q", "-b", "main", &format!("--ref-format={format}")]).ok()?;
        fs::write(repo.join("README.md"), "# demo\n").unwrap();
        fs::write(repo.join("app.txt"), "line1\nline2\n").unwrap();
        git::stage_individual_paths(&repo, &["README.md".into(), "app.txt".into()]).unwrap();
        git::commit_staged(&repo, "initial").unwrap();
        let mgr = WorktreeManager::new(tmp.join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-100", None).unwrap();
        let copy = Path::new(&rec.path);
        worker_git(copy, &["branch", "-q", "other"]);
        fs::write(copy.join("README.md"), "# mine\n").unwrap();
        worker_git(copy, &["commit", "-q", "-am", "mine"]);
        worker_git(copy, &["switch", "-q", "other"]);
        fs::write(copy.join("README.md"), "# theirs\n").unwrap();
        worker_git(copy, &["commit", "-q", "-am", "theirs"]);
        fs::write(copy.join("more.txt"), "more\n").unwrap();
        worker_git(copy, &["add", "more.txt"]);
        worker_git(copy, &["commit", "-q", "-m", "more of theirs"]);
        worker_git(copy, &["switch", "-q", "cf4/T-100"]);
        Some((repo, mgr, rec))
    }

    /// Runs a git command of the worker's that may stop half way.
    fn worker_tries(copy: &Path, args: &[&str]) {
        let mut all = vec!["-c", "user.name=Worker", "-c", "user.email=worker@example.com"];
        all.extend(args);
        let _ = git::run_git(copy, &all);
    }

    /// The worker settles the stop at README.md for its own side.
    fn settled_for_its_own_side(copy: &Path) {
        worker_git(copy, &["checkout", "--ours", "README.md"]);
        worker_git(copy, &["add", "README.md"]);
    }

    #[test]
    fn whatever_git_keeps_for_a_copy_beyond_a_quiet_checkout_keeps_the_copy() {
        // The careful look does not go by a list of the things git can be in the middle of:
        // it keeps a copy when git's own folder for it, or git's refs for it, hold anything
        // a quiet checkout does not, and says what. Each of these was found by the reviewer
        // as something a list had missed.
        let kept_for = |mgr: &WorktreeManager, repo: &Path, rec: &WorktreeRecord, what: &str| {
            let (why, _, anyway_removes) = kept(mgr.remove_kept_copy(repo, rec).unwrap());
            assert!(why.contains(what), "expected {what:?} in: {why}");
            assert!(anyway_removes);
            assert!(Path::new(&rec.path).exists());
            why
        };

        // Patches being applied: git keeps them where it keeps one kind of rebase, and it
        // is not a rebase.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_two_sides(tmp.path(), "files").unwrap();
        let copy = Path::new(&rec.path);
        let patch = git::run_git(copy, &["format-patch", "-1", "other~1", "--stdout"]).unwrap();
        fs::write(tmp.path().join("theirs.patch"), patch).unwrap();
        worker_tries(copy, &["am", &tmp.path().join("theirs.patch").to_string_lossy()]);
        let why = kept_for(&mgr, &repo, &rec, "git am");
        assert!(!why.contains("a rebase"), "{why}");

        // Several commits picked without committing: the first stopped and was settled.
        // Nothing shows as changed; git still holds the list of what is to be picked.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_two_sides(tmp.path(), "files").unwrap();
        let copy = Path::new(&rec.path);
        worker_tries(copy, &["cherry-pick", "--no-commit", "other~1", "other"]);
        settled_for_its_own_side(copy);
        kept_for(&mgr, &repo, &rec, "cherry-pick");

        // Notes merged, stopped: git has the worker write the outcome in its own folder.
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_two_sides(tmp.path(), "files").unwrap();
        let copy = Path::new(&rec.path);
        worker_git(copy, &["notes", "add", "-m", "mine", "HEAD"]);
        worker_git(copy, &["notes", "--ref=theirs", "add", "-m", "theirs", "HEAD"]);
        worker_tries(copy, &["notes", "merge", "theirs"]);
        kept_for(&mgr, &repo, &rec, "notes");

        // A squash merge with a draft set aside, in a repository that keeps its refs in
        // tables: no file says a merge is under way, and the draft is a ref of git's.
        let tmp = tempfile::tempdir().unwrap();
        if let Some((repo, mgr, rec)) = a_copy_with_two_sides(tmp.path(), "reftable") {
            let copy = Path::new(&rec.path);
            fs::write(copy.join("app.txt"), "the worker's draft\n").unwrap();
            worker_tries(copy, &["merge", "--squash", "--autostash", "other"]);
            settled_for_its_own_side(copy);
            kept_for(&mgr, &repo, &rec, "set aside");
        }
    }

    #[test]
    fn what_finished_work_leaves_in_gits_folder_does_not_keep_a_copy() {
        // Git leaves things behind when nothing is under way: with `rerere` on, an ordinary
        // commit leaves an empty `MERGE_RR`; a rebase that went through leaves `AUTO_MERGE`;
        // one that stopped and was carried on leaves `REBASE_HEAD`. None of it is unfinished
        // work, and none of it keeps a copy or is called a merge or a rebase.
        let finished: [(&str, &[&[&str]]); 3] = [
            ("with rerere on, a commit", &[]),
            ("a rebase that went through", &[&["rebase", "aside"]]),
            (
                "a rebase that stopped and was carried on",
                &[&["rebase", "other"], &["checkout", "--theirs", "README.md"], &["add", "README.md"], &["-c", "core.editor=true", "rebase", "--continue"]],
            ),
        ];
        for (what, commands) in finished {
            let tmp = tempfile::tempdir().unwrap();
            let (repo, mgr, rec) = a_copy_with_two_sides(tmp.path(), "files").unwrap();
            let copy = Path::new(&rec.path);
            if commands.is_empty() {
                git::run_git(&repo, &["config", "rerere.enabled", "true"]).unwrap();
                fs::write(copy.join("work.txt"), "work\n").unwrap();
                worker_git(copy, &["add", "work.txt"]);
                worker_git(copy, &["commit", "-q", "-m", "work"]);
            } else {
                // A branch beside the task's that touches another file: nothing to settle.
                worker_git(copy, &["branch", "-q", "aside", &rec.base_commit]);
                worker_git(copy, &["switch", "-q", "aside"]);
                fs::write(copy.join("aside.txt"), "aside\n").unwrap();
                worker_git(copy, &["add", "aside.txt"]);
                worker_git(copy, &["commit", "-q", "-m", "aside"]);
                worker_git(copy, &["switch", "-q", "cf4/T-100"]);
                for command in commands {
                    worker_tries(copy, command);
                }
            }
            assert!(git::status_porcelain_z(copy, true).unwrap().is_empty(), "{what}");
            assert_eq!(git::unfinished_work(copy).unwrap(), Vec::<String>::new(), "{what}");
            merged(&mgr, &repo, &rec);
            assert!(
                matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }),
                "{what}: the copy was kept"
            );
        }

        // What git leaves when a tag could not be made is different: the message the worker
        // wrote for it, which is in no tag. Git takes that file away when the tag is made.
        let tmp = tempfile::tempdir().unwrap();
        let (_repo, _mgr, rec) = a_copy_with_two_sides(tmp.path(), "files").unwrap();
        let copy = Path::new(&rec.path);
        let own = git::run_git_text(copy, &["rev-parse", "--absolute-git-dir"]).unwrap();
        fs::write(Path::new(own.trim()).join("TAG_EDITMSG"), "release notes\n").unwrap();
        let held = git::unfinished_work(copy).unwrap();
        assert!(held.iter().any(|what| what.contains("tag")), "{held:?}");
    }

    #[test]
    fn a_folder_put_where_the_copy_was_is_not_taken_for_the_copy() {
        let tmp = tempfile::tempdir().unwrap();
        let (repo, mgr, rec) = a_copy_with_work_and_a_build_file(tmp.path());
        let copy = Path::new(&rec.path);
        merged(&mgr, &repo, &rec);
        fs::remove_dir_all(copy).unwrap();
        fs::create_dir_all(copy).unwrap();
        fs::write(copy.join("mine.txt"), "somebody's own\n").unwrap();

        for asked in [mgr.remove_copy(&repo, &rec), mgr.remove_copy_anyway(&repo, &rec)] {
            let (why, _, anyway_removes) = kept(asked.unwrap());
            assert!(why.contains("not a checkout"), "{why}");
            assert!(!anyway_removes);
        }
        assert!(copy.join("mine.txt").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_checkout_somebody_makes_while_a_copy_is_made_is_not_the_copys_to_take() {
        use std::os::unix::fs::PermissionsExt;
        // While git makes the copy, a hook of the project's makes a checkout of its own
        // elsewhere, and then fails. The copy goes again. The other checkout is new since
        // the copy was begun, and is not the copy: it stays, with what is in it.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        let other = tmp.path().join("somebodys-own");
        let hooks = repo.join(".git/hooks");
        fs::create_dir_all(&hooks).unwrap();
        let hook = hooks.join("post-checkout");
        fs::write(
            &hook,
            format!(
                "#!/bin/sh\n[ -n \"$IN_HOOK\" ] && exit 0\nexport IN_HOOK=1\n\
                 unset GIT_DIR GIT_WORK_TREE GIT_INDEX_FILE\n\
                 git -C '{repo}' worktree add -q -b theirs '{other}' HEAD || exit 0\n\
                 echo theirs > '{other}/draft.txt'\nexit 1\n",
                repo = repo.display(),
                other = other.display()
            ),
        )
        .unwrap();
        fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();

        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        assert!(mgr.create_copy(&repo, "demo", "T-93", None).is_err());
        assert!(!tmp.path().join("copies/demo/T-93").exists());
        assert!(!git::branch_exists(&repo, "cf4/T-93"));
        assert_eq!(fs::read_to_string(other.join("draft.txt")).unwrap(), "theirs\n");
        assert!(git::branch_exists(&repo, "theirs"));
    }

    #[cfg(unix)]
    #[test]
    fn a_lent_folder_with_only_the_owner_removes_set_goes_with_its_copy_when_left_alone() {
        use std::os::unix::fs::PermissionsExt;
        // The bit beside the nine is handed over with the folder, so an untouched copy does
        // not look changed for it.
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        fs::create_dir_all(&repo).unwrap();
        init_repo(&repo);
        fs::write(repo.join(".gitignore"), "local/\n").unwrap();
        fs::write(repo.join(".worktreeinclude"), "local\n").unwrap();
        git::stage_individual_paths(&repo, &[".gitignore".into(), ".worktreeinclude".into()])
            .unwrap();
        git::commit_staged(&repo, "what to lend").unwrap();
        fs::create_dir_all(repo.join("local/shared")).unwrap();
        fs::write(repo.join("local/shared/list"), "x\n").unwrap();
        fs::set_permissions(repo.join("local/shared"), fs::Permissions::from_mode(0o1777)).unwrap();
        let mgr = WorktreeManager::new(tmp.path().join("copies"));
        let rec = mgr.create_copy(&repo, "demo", "T-94", None).unwrap();
        assert!(matches!(mgr.remove_copy(&repo, &rec).unwrap(), RemoveOutcome::Removed { .. }));
    }
}
