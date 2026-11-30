use std::collections::HashMap;
use std::ffi::OsString;
use std::fmt::Write as _;
use std::path::Path;

use cf_process::{Finished, Program};
use cf_proto::{FileChange, FileChangeKind};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum WorktreeError {
    #[error("git command failed ({cmd}): {stderr}")]
    Git { cmd: String, stderr: String },
    #[error("project folder is not on a named git branch (detached HEAD)")]
    DetachedHead,
    #[error("invalid path or identifier: {0}")]
    InvalidPath(String),
    #[error("worktree carry limit exceeded: {0}")]
    CarryLimit(String),
    #[error("{0}")]
    NotMerged(String),
    /// The work in the copy is not what was shown to whoever accepts it.
    #[error("its work has changed since it was shown")]
    ChangedSinceShown,
    /// The work holds a git repository of its own that the project does not declare as a
    /// submodule: git would record a link to it, and none of its files.
    #[error("its work holds a git repository of its own ({}): git would record only a link to it, and none of its files", .0.join(", "))]
    EmbeddedRepository(Vec<String>),
    /// The work moves a submodule. A submodule is a repository of its own, which the board
    /// does not look into: it cannot tell that the commit it now points at can be had by
    /// anyone else.
    #[error("its work moves a submodule ({}): a submodule is a repository of its own, which the board does not look into, so it cannot tell that the commit it now points at can be had by anyone else. The board does not merge work that moves a submodule yet", .0.join(", "))]
    SubmoduleMoved(Vec<String>),
    /// The project's folder is inside its git repository and is not the top of it. A copy
    /// is all of the repository: what is lent, shown and merged is named from its top.
    #[error("its folder is inside a git repository whose top folder is {0}; a project is the top folder of its git repository")]
    NotTheTop(String),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusEntry {
    pub x: char,
    pub y: char,
    pub path: String,
}

impl StatusEntry {
    pub fn is_untracked(&self) -> bool {
        self.x == '?' && self.y == '?'
    }

    pub fn is_ignored(&self) -> bool {
        self.x == '!' && self.y == '!'
    }

    pub fn change_kind(&self) -> FileChangeKind {
        if self.is_untracked() {
            FileChangeKind::Untracked
        } else if self.x == 'D' || self.y == 'D' {
            FileChangeKind::Deleted
        } else if self.x == 'A' || self.y == 'A' {
            FileChangeKind::Added
        } else if self.x == 'R' || self.y == 'R' {
            FileChangeKind::Renamed
        } else {
            FileChangeKind::Modified
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MergeDryRun {
    Clean { tree_oid: String },
    Conflict { paths: Vec<String>, details: String },
}

/// Runs git in `dir` to its end. Every git this crate starts goes through here, and so
/// through cf-process; git is never left waiting for someone to type.
fn git(dir: &Path, args: &[&str]) -> std::io::Result<Finished> {
    Program::new("git")
        .args(args.iter().copied())
        .cwd(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
}

/// As [`git`], with an index of its own: what it stages touches nothing of the checkout's.
fn git_with_index(dir: &Path, index: &Path, args: &[&str]) -> std::io::Result<Finished> {
    Program::new("git")
        // Written whole: a checkout that splits its index would get another shared file
        // beside its own for every look.
        .args(["-c", "core.splitIndex=false"])
        .args(args.iter().copied())
        .cwd(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_INDEX_FILE", index)
        .output()
}

/// As [`run_git`], for a command that only looks: git is told to take none of the locks
/// it takes when it can (a status refreshes the checkout's index that way).
pub fn look_git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, WorktreeError> {
    let out = Program::new("git")
        .args(args.iter().copied())
        .cwd(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .output()?;
    if out.success() {
        Ok(out.stdout)
    } else {
        Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: said(&out.stderr),
        })
    }
}

/// The newest commit two commits both come from: what a merge of one into the other goes
/// by. An error when they share no history.
pub fn merge_base(repo_dir: &Path, one: &str, other: &str) -> Result<String, WorktreeError> {
    run_git_text(repo_dir, &["merge-base", one, other])
}

/// One object for a look at a task's work: a commit that holds a tree, with one commit for
/// its parent, and the task and the branch it would go into in its message. Nothing points
/// at it, and it changes nothing. Its id is the look's name: the same tree, on the same
/// commit, for the same task and branch, gives the same id whenever and wherever it is
/// made, and anything else gives another.
pub fn snapshot(
    dir: &Path,
    tree: &str,
    base: &str,
    task: &str,
    into_branch: &str,
) -> Result<String, WorktreeError> {
    object_of(
        dir,
        tree,
        base,
        &format!("ConsensFlow 4: {task} as it was shown, to go into {into_branch}"),
    )
}

/// The work of a copy as a commit: its tree, on the copy's last commit, as the commit an
/// accept makes of it will be. Nothing points at it. It is what a look merges to see what
/// an accept would do: the same tree with the same history merges the same way.
pub fn work_commit(dir: &Path, tree: &str, on: &str) -> Result<String, WorktreeError> {
    object_of(dir, tree, on, "ConsensFlow 4: the work as it stands")
}

fn object_of(dir: &Path, tree: &str, base: &str, message: &str) -> Result<String, WorktreeError> {
    let args = [
        // Never signed, by whatever the person's git is set to sign: a signature differs
        // each time it is made. And written the same whatever encoding their commits take.
        "-c",
        "commit.gpgsign=false",
        "-c",
        "i18n.commitEncoding=UTF-8",
        "commit-tree",
        tree,
        "-p",
        base,
        "-m",
        message,
    ];
    let mut program = Program::new("git")
        .args(args)
        .cwd(dir)
        .env("GIT_TERMINAL_PROMPT", "0");
    // The same author and the same moment every time: the id is of the work alone.
    for who in ["AUTHOR", "COMMITTER"] {
        program = program
            .env(format!("GIT_{who}_NAME"), "ConsensFlow 4")
            .env(format!("GIT_{who}_EMAIL"), "consensflow4@local")
            .env(format!("GIT_{who}_DATE"), "1700000000 +0000");
    }
    let out = program.output()?;
    if out.success() {
        Ok(said(&out.stdout))
    } else {
        Err(WorktreeError::Git {
            cmd: "git commit-tree".to_owned(),
            stderr: said(&out.stderr),
        })
    }
}

/// One path that differs between two trees, as git's raw listing gives it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeChange {
    /// Git's letter: `A` added, `D` deleted, `M` changed, `R` renamed, `C` copied, `T` its
    /// kind changed.
    pub status: char,
    /// What kind of thing it is in the second tree: `160000` is a link to a commit of
    /// another repository.
    pub new_mode: String,
    pub path: String,
    /// For a rename or a copy, the name it had in the first tree.
    pub from: Option<String>,
}

/// Every path that differs between two trees, with a rename seen as one. Read from the
/// two objects: the folder is not looked at.
pub fn changes_between(dir: &Path, base: &str, tree: &str) -> Result<Vec<TreeChange>, WorktreeError> {
    // Whatever the project's settings say of its submodules (`ignore = all` in its
    // `.gitmodules`, `diff.ignoreSubmodules`), a link that moved is a change, and is listed.
    let raw = run_git(
        dir,
        // And all of the repository, named from its top, wherever the project's folder
        // is in it and whatever `diff.relative` says: the merge is of all of it.
        // Asked of git's own tree-comparing command, which is made to be read by programs
        // and goes by none of the person's settings for how changes are shown to them.
        &[
            "diff-tree",
            "-r",
            "--raw",
            "-z",
            "-M",
            "--no-ext-diff",
            "--no-relative",
            "--ignore-submodules=none",
            base,
            tree,
        ],
    )?;
    let mut parts = raw.split(|&b| b == 0).filter(|part| !part.is_empty());
    let mut out = Vec::new();
    while let Some(head) = parts.next() {
        // ":100644 100644 <id> <id> M" or "... R100".
        let head = String::from_utf8_lossy(head);
        let mut words = head.trim_start_matches(':').split(' ');
        let (_old_mode, new_mode) = (words.next(), words.next().unwrap_or_default().to_owned());
        let status = words.nth(2).and_then(|word| word.chars().next()).unwrap_or('M');
        let first = parts.next().map(|name| String::from_utf8_lossy(name).into_owned());
        let (path, from) = if matches!(status, 'R' | 'C') {
            (parts.next().map(|name| String::from_utf8_lossy(name).into_owned()), first)
        } else {
            (first, None)
        };
        if let Some(path) = path {
            out.push(TreeChange { status, new_mode, path, from });
        }
    }
    Ok(out)
}

/// The patch from one tree to another, with a rename as one, and without `left_out`. Read
/// from the two objects: the folder is not looked at. How each file is shown (as text, or
/// as "binary files differ") goes by the second tree's own `.gitattributes`: as the files
/// will be shown once they are merged, not as an older checkout has it.
pub fn patch_between(
    dir: &Path,
    base: &str,
    tree: &str,
    left_out: &[String],
) -> Result<String, WorktreeError> {
    let excluded: Vec<String> = left_out
        .iter()
        .map(|path| format!(":(exclude,top,literal){path}"))
        .collect();
    let attributes = format!("--attr-source={tree}");
    // Git's own tree-comparing command again, for the same reason: the patch is the same
    // whatever the person has set for how changes are shown to them.
    let mut args = vec![
        attributes.as_str(),
        "diff-tree",
        "-r",
        "-p",
        "--no-color",
        "--no-ext-diff",
        "--no-textconv",
        "--no-relative",
        "--ignore-submodules=none",
        "-M",
        base,
        tree,
        "--",
        ":(top)",
    ];
    args.extend(excluded.iter().map(String::as_str));
    // A git that does not know `--attr-source` (before 2.40) goes by the checkout's.
    let bytes = match run_git(dir, &args) {
        Ok(bytes) => bytes,
        Err(_) => run_git(dir, &args[1..])?,
    };
    Ok(patch_shown(&bytes))
}

/// A patch as text for whoever reads it, file by file. A file whose lines are UTF-8 is
/// shown as it is. In one that holds a byte that is not (a file in another encoding), such
/// a byte is shown by its number, `\xE9`, and a backslash that is in the file is doubled,
/// with a line that says so: a byte and the four characters that spell it are then two
/// different things on the page, as they are in the file.
pub fn patch_shown(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    // Each file's part begins at a line that begins "diff --git ".
    let mut starts: Vec<usize> = vec![0];
    let mut at = 0;
    while let Some(found) = find(&bytes[at..], b"\ndiff --git ") {
        starts.push(at + found + 1);
        at += found + 1;
    }
    starts.push(bytes.len());
    for part in starts.windows(2).map(|pair| &bytes[pair[0]..pair[1]]) {
        match std::str::from_utf8(part) {
            Ok(text) => out.push_str(text),
            Err(_) => {
                let (first, rest) = match find(part, b"\n") {
                    Some(end) => part.split_at(end + 1),
                    None => (part, &part[part.len()..]),
                };
                out.push_str(&text_shown(first));
                out.push_str(
                    "# not UTF-8: a byte that is no text is shown as \\xNN, and a backslash as \\\\\n",
                );
                out.push_str(&text_shown(rest));
            }
        }
    }
    out
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|window| window == needle)
}

/// Bytes that are not all UTF-8, as text: a byte that is none by its number, a backslash
/// doubled, so that nothing in what is shown can be read two ways.
pub fn text_shown(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len());
    let mut rest = bytes;
    loop {
        let (good, bad): (&str, &[u8]) = match std::str::from_utf8(rest) {
            Ok(text) => (text, &[]),
            Err(error) => {
                let (good, bad) = rest.split_at(error.valid_up_to());
                // Checked just above: the bytes up to the error are UTF-8.
                (std::str::from_utf8(good).unwrap_or_default(), bad)
            }
        };
        out.push_str(&good.replace('\\', "\\\\"));
        if bad.is_empty() {
            return out;
        }
        let wrong = std::str::from_utf8(bad)
            .err()
            .and_then(|error| error.error_len())
            .unwrap_or(bad.len())
            .clamp(1, bad.len());
        for byte in &bad[..wrong] {
            let _ = write!(out, "\\x{byte:02X}");
        }
        rest = &bad[wrong..];
    }
}

/// The operations of git's that are under way in a checkout, in words; `None` when there
/// is none. A commit made then would finish one for whoever began it, or hold a
/// conflict's marks, and what is still to do of it would be left out of the work.
///
/// Three looks in a row found one that a short list of names had missed (a merge left
/// pending, a series of picks with one settled, a list of what is to do that could not be
/// read as text). So it is found by the look that goes by no list of names
/// ([`unfinished_work`]: whatever git keeps for the checkout beyond what a quiet one has),
/// and of what that finds, only what is an operation the worker can finish or give up
/// stops an accept ([`is_an_operation`]); and so do files left in conflict.
pub fn half_done(checkout_dir: &Path) -> Result<Option<String>, WorktreeError> {
    let mut what = kept_beyond_a_quiet_checkout(checkout_dir, true)?;
    if !run_git(checkout_dir, &["ls-files", "--unmerged"])?.is_empty() {
        what.push("files left in conflict".to_owned());
    }
    Ok((!what.is_empty()).then(|| what.join(", ")))
}

/// Whether `dir` is a folder with a checkout in it: not git's own folder, and not a
/// repository that has no checked-out files.
pub fn is_checkout(dir: &Path) -> bool {
    run_git_text(dir, &["rev-parse", "--is-inside-work-tree"]).is_ok_and(|said| said.trim() == "true")
}

/// Where the top of the repository is, when `dir` is inside one and is not its top;
/// `None` when it is the top.
pub fn below_the_top(dir: &Path) -> Result<Option<String>, WorktreeError> {
    // Git's own word of where `dir` is in its repository: nothing, at the top.
    if run_git_text(dir, &["rev-parse", "--show-prefix"])?.trim().is_empty() {
        return Ok(None);
    }
    Ok(Some(run_git_text(dir, &["rev-parse", "--show-toplevel"])?.trim().to_owned()))
}

/// The paths under `names` (files, or folders with what is under them) that differ between
/// two trees: there in one and not in the other, or other in each.
pub fn differing_under(
    dir: &Path,
    from: &str,
    to: &str,
    names: &[String],
) -> Result<Vec<String>, WorktreeError> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    let named: Vec<String> = names
        .iter()
        .map(|name| format!(":(top,literal){}", name.trim_end_matches('/')))
        .collect();
    let mut args = vec![
        "diff-tree",
        "-r",
        "--name-only",
        "-z",
        "--no-renames",
        "--no-relative",
        "--ignore-submodules=none",
        from,
        to,
        "--",
    ];
    args.extend(named.iter().map(String::as_str));
    let raw = run_git(dir, &args)?;
    Ok(raw
        .split(|&b| b == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}

/// Of `names` (files, or folders with what is under them), the files a tree holds.
pub fn files_in(dir: &Path, tree: &str, names: &[String]) -> Result<Vec<String>, WorktreeError> {
    if names.is_empty() {
        return Ok(Vec::new());
    }
    // Each as the name it is: one that begins with a colon is no instruction to git.
    let named: Vec<String> = names
        .iter()
        .map(|name| format!(":(top,literal){}", name.trim_end_matches('/')))
        .collect();
    let mut args = vec!["ls-tree", "-r", "--name-only", "-z", "--full-tree", tree, "--"];
    args.extend(named.iter().map(String::as_str));
    let raw = run_git(dir, &args)?;
    Ok(raw
        .split(|&b| b == 0)
        .filter(|name| !name.is_empty())
        .map(|name| String::from_utf8_lossy(name).into_owned())
        .collect())
}

/// The id of every blob a commit's tree holds.
pub fn blob_ids_in(dir: &Path, commit: &str) -> Result<Vec<String>, WorktreeError> {
    let raw = run_git(dir, &["ls-tree", "-r", "-z", "--full-tree", commit])?;
    // "<mode> <type> <id>\t<path>", each ended by a NUL.
    Ok(raw
        .split(|&b| b == 0)
        .filter_map(|entry| {
            let head = entry.split(|&b| b == b'\t').next()?;
            let mut words = head.split(|&b| b == b' ');
            let (_, kind, id) = (words.next()?, words.next()?, words.next()?);
            (kind == b"blob").then(|| String::from_utf8_lossy(id).into_owned())
        })
        .collect())
}

/// Each of `paths` that is a file or a link in a tree: its path, its mode (`120000` for a
/// link), how long it is, and its blob's id.
pub fn blobs_in(
    dir: &Path,
    tree: &str,
    paths: &[&str],
) -> Result<Vec<(String, String, u64, String)>, WorktreeError> {
    let mut blobs = Vec::new();
    // Asked for in turns: there may be more paths than one command takes.
    for some in paths.chunks(200) {
        let mut args = vec!["ls-tree", "-r", "-l", "-z", "--full-tree", tree, "--"];
        let named: Vec<String> = some.iter().map(|path| format!(":(top,literal){path}")).collect();
        args.extend(named.iter().map(String::as_str));
        let raw = run_git(dir, &args)?;
        // "<mode> blob <id> <size>\t<path>", each ended by a NUL.
        for entry in raw.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
            let entry = String::from_utf8_lossy(entry);
            let Some((head, path)) = entry.split_once('\t') else {
                continue;
            };
            let mut words = head.split_whitespace();
            if let (Some(mode), Some("blob"), Some(id), Some(size)) =
                (words.next(), words.next(), words.next(), words.next())
            {
                if let Ok(size) = size.parse() {
                    blobs.push((path.to_owned(), mode.to_owned(), size, id.to_owned()));
                }
            }
        }
    }
    Ok(blobs)
}

/// How large each of `paths` is in a tree, for those that are files there.
pub fn sizes_in(
    dir: &Path,
    tree: &str,
    paths: &[&str],
) -> Result<std::collections::HashMap<String, u64>, WorktreeError> {
    let mut sizes = std::collections::HashMap::new();
    if paths.is_empty() {
        return Ok(sizes);
    }
    let named: Vec<String> = paths.iter().map(|path| format!(":(top,literal){path}")).collect();
    let mut args = vec!["ls-tree", "-r", "-l", "-z", "--full-tree", tree, "--"];
    args.extend(named.iter().map(String::as_str));
    let raw = run_git(dir, &args)?;
    // "<mode> blob <id> <size>\t<path>", each ended by a NUL.
    for entry in raw.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        let entry = String::from_utf8_lossy(entry);
        let Some((head, path)) = entry.split_once('\t') else {
            continue;
        };
        if let Some(size) = head.split_whitespace().nth(3).and_then(|size| size.parse().ok()) {
            sizes.insert(path.to_owned(), size);
        }
    }
    Ok(sizes)
}

/// The folders a tree declares as submodules, in its `.gitmodules`. None when it has no
/// such file.
pub fn declared_submodules(dir: &Path, tree: &str) -> Vec<String> {
    let listed = run_git_text(
        dir,
        &[
            "config",
            "--blob",
            &format!("{tree}:.gitmodules"),
            "--get-regexp",
            r"^submodule\..*\.path$",
        ],
    )
    .unwrap_or_default();
    listed
        .lines()
        .filter_map(|line| line.split_once(' ').map(|(_, path)| path.trim().to_owned()))
        .collect()
}

/// Every path that is staged otherwise than the last commit has it.
pub fn staged_paths(dir: &Path) -> Result<Vec<String>, WorktreeError> {
    let raw = run_git(
        dir,
        &["diff", "--cached", "--name-only", "-z", "--no-renames", "--ignore-submodules=none"],
    )?;
    Ok(raw
        .split(|&b| b == 0)
        .filter(|path| !path.is_empty())
        .map(|path| String::from_utf8_lossy(path).into_owned())
        .collect())
}

/// Whether anything is staged that the last commit does not hold.
pub fn anything_staged(dir: &Path) -> Result<bool, WorktreeError> {
    // A submodule's link that is staged at another commit is something staged, whatever
    // the project tells git to hide of its submodules.
    let args = ["diff", "--cached", "--quiet", "--ignore-submodules=none"];
    let out = git(dir, &args)?;
    match out.code {
        Some(0) => Ok(false),
        Some(1) => Ok(true),
        _ => Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: said(&out.stderr),
        }),
    }
}

/// The tree of a commit.
pub fn tree_of(dir: &Path, commit: &str) -> Result<String, WorktreeError> {
    run_git_text(dir, &["rev-parse", "--verify", &format!("{commit}^{{tree}}")])
}

/// The tree the work in a checkout makes now: what is staged there, with each of `paths`
/// laid on it as it is in the folder, exactly as `git add` of each and a commit would make
/// it. Nothing of the checkout is changed: its own index, its files and its last commit
/// stay as they are. The tree is made in a copy of the index, which is removed again.
///
/// Two looks at a checkout give the same tree when, and only when, a commit of each would
/// hold the same files: that is what lets "what was shown" be compared with "what is
/// merged".
pub fn tree_with(dir: &Path, paths: &[String]) -> Result<String, WorktreeError> {
    let own_index = run_git_text(dir, &["rev-parse", "--path-format=absolute", "--git-path", "index"])?;
    let beside = Path::new(&own_index).with_file_name(format!(
        "cf4-shown-index-{}-{}",
        std::process::id(),
        NEXT_INDEX.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    ));
    // The staged state as it is, when there is one; a checkout with no index yet has its
    // last commit's.
    let made = if Path::new(&own_index).is_file() {
        std::fs::copy(&own_index, &beside).map(|_| ())
    } else {
        git_with_index(dir, &beside, &["read-tree", "HEAD"]).map(|_| ())
    };
    let tree = made.map_err(WorktreeError::from).and_then(|()| {
        if !paths.is_empty() {
            // One path at a time is named, as accept names them: never everything.
            // Each as the name it is: a file called `[ab].txt`, `*.log` or `:notes` is that
            // file, and not a pattern that takes others with it.
            let mut args: Vec<&str> = vec!["--literal-pathspecs", "add", "--"];
            args.extend(paths.iter().map(String::as_str));
            let out = git_with_index(dir, &beside, &args)?;
            if !out.success() {
                return Err(WorktreeError::Git {
                    cmd: "git add -- <paths> (into an index of its own)".to_owned(),
                    stderr: said(&out.stderr),
                });
            }
        }
        let out = git_with_index(dir, &beside, &["write-tree"])?;
        if out.success() {
            Ok(said(&out.stdout))
        } else {
            Err(WorktreeError::Git {
                cmd: "git write-tree".to_owned(),
                stderr: said(&out.stderr),
            })
        }
    });
    let _ = std::fs::remove_file(&beside);
    // Git may leave a lock beside an index it was stopped over.
    let _ = std::fs::remove_file(beside.with_extension("lock"));
    tree
}

static NEXT_INDEX: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn said(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).trim().to_owned()
}

pub fn run_git(dir: &Path, args: &[&str]) -> Result<Vec<u8>, WorktreeError> {
    let out = git(dir, args)?;
    if out.success() {
        Ok(out.stdout)
    } else {
        Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: said(&out.stderr),
        })
    }
}

/// The largest new file whose content is shown in a diff.
pub const MAX_NEW_FILE_SHOWN: u64 = 256 * 1024;

/// A file that is new and in no commit, as a patch that adds it. A file too large to read
/// through is named with its size instead.
pub fn new_file_patch(dir: &Path, rel_path: &str) -> Result<String, WorktreeError> {
    let size = std::fs::metadata(dir.join(rel_path)).map(|meta| meta.len()).unwrap_or(0);
    if size > MAX_NEW_FILE_SHOWN {
        return Ok(format!(
            "new file {rel_path}: {size} bytes, too large to show here\n"
        ));
    }
    // Comparing with nothing, git ends with 1 when there is a difference: that is the answer,
    // not a failure.
    let args = ["diff", "--no-index", "--no-color", "--", "/dev/null", rel_path];
    let out = git(dir, &args)?;
    if out.code == Some(0) || out.code == Some(1) {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: said(&out.stderr),
        })
    }
}

pub fn run_git_text(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let bytes = run_git(dir, args)?;
    Ok(said(&bytes))
}

pub fn rev_parse_head(dir: &Path) -> Result<String, WorktreeError> {
    run_git_text(dir, &["rev-parse", "HEAD"])
}

pub fn rev_parse_ref(dir: &Path, reference: &str) -> Result<String, WorktreeError> {
    run_git_text(dir, &["rev-parse", "--verify", reference])
}

/// The branch `dir` has checked out, by its own name. Git is asked for the full name: its
/// short one is for reading, and with a tag of the same name it shortens the branch `v2` to
/// `heads/v2`, which is no branch's name and no setting's.
pub fn current_branch(dir: &Path) -> Result<String, WorktreeError> {
    let full = run_git_text(dir, &["symbolic-ref", "HEAD"])
        .map_err(|_| WorktreeError::DetachedHead)?;
    match full.trim().strip_prefix("refs/heads/") {
        Some(name) if !name.is_empty() => Ok(name.to_owned()),
        _ => Err(WorktreeError::DetachedHead),
    }
}

pub fn is_tracked(dir: &Path, rel_path: &str) -> bool {
    matches!(
        git(dir, &["--literal-pathspecs", "ls-files", "--error-unmatch", "--", rel_path]),
        Ok(out) if out.success()
    )
}

pub fn status_porcelain_z(
    dir: &Path,
    include_ignored: bool,
) -> Result<Vec<StatusEntry>, WorktreeError> {
    let mut args = vec!["status", "--porcelain=v1", "-z", "-uall", "--ignore-submodules=none"];
    if include_ignored {
        args.push("--ignored");
    }
    Ok(status_entries(&run_git(dir, &args)?))
}

/// As [`status_porcelain_z`] for a look: nothing of the checkout is written, not even the
/// refreshing of its index that a status does when it can.
pub fn status_for_a_look(dir: &Path) -> Result<Vec<StatusEntry>, WorktreeError> {
    Ok(status_entries(&look_git(
        dir,
        &["status", "--porcelain=v1", "-z", "-uall", "--ignore-submodules=none"],
    )?))
}

fn status_entries(raw: &[u8]) -> Vec<StatusEntry> {
    let mut entries = Vec::new();
    let mut iter = raw.split(|&b| b == 0);
    while let Some(rec) = iter.next() {
        if rec.len() < 4 {
            continue;
        }
        let x = rec[0] as char;
        let y = rec[1] as char;
        let path = String::from_utf8_lossy(&rec[3..]).to_string();
        if matches!(x, 'R' | 'C') || matches!(y, 'R' | 'C') {
            let _ = iter.next();
        }
        entries.push(StatusEntry { x, y, path });
    }
    entries
}

/// The project's merge drivers, each as a setting for one command that runs it with
/// whatever it writes sent to the error stream: the setting's name, and its value.
///
/// A merge driver runs inside git's own merge and writes where git writes. Three looks in
/// a row found a way for what one writes to be taken for git's answer: before it, with a
/// NUL, and after it from a helper left running. So nothing a driver writes is where the
/// answer is read: for this one command, a line is put **before** the person's own
/// command that sends the shell's output to the error stream, and nothing after it.
///
/// What the driver does to the files it merges is unchanged, and a fourth look checked
/// that against git's own merge: nothing follows the person's command (a here-document
/// that ends with the command still ends there); the command is handed on as the bytes it
/// is (one in another encoding than UTF-8 is not read as text and written again); and no
/// driver is left out for its name (the settings are given in the environment, which
/// takes any name, and not as `-c name=value`, which cannot take a name with `=` in it).
fn drivers_kept_out_of_the_answer(repo_dir: &Path) -> Vec<(OsString, OsString)> {
    let Ok(raw) = run_git(repo_dir, &["config", "-z", "--get-regexp", r"^merge\..*\.driver$"]) else {
        // None is set: git ends badly when nothing matches.
        return Vec::new();
    };
    let mut settings = Vec::new();
    // Each is "<name>\n<value>" and ended by a NUL.
    for entry in raw.split(|&b| b == 0).filter(|entry| !entry.is_empty()) {
        let Some(at) = entry.iter().position(|&b| b == b'\n') else {
            continue;
        };
        let (name, command) = (&entry[..at], &entry[at + 1..]);
        if command.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let mut kept_out = b"exec 1>&2\n".to_vec();
        kept_out.extend_from_slice(command);
        settings.push((as_given(name), as_given(&kept_out)));
    }
    settings
}

/// Bytes as a word for a program, unchanged.
#[cfg(unix)]
fn as_given(bytes: &[u8]) -> OsString {
    use std::os::unix::ffi::OsStringExt;
    OsString::from_vec(bytes.to_vec())
}

#[cfg(not(unix))]
fn as_given(bytes: &[u8]) -> OsString {
    OsString::from(String::from_utf8_lossy(bytes).into_owned())
}

pub fn merge_tree_dry_run(
    repo_dir: &Path,
    base_oid: &str,
    branch_oid: &str,
) -> Result<MergeDryRun, WorktreeError> {
    let mut merge = Program::new("git")
        .args(["merge-tree", "--write-tree", "--name-only", "-z", base_oid, branch_oid])
        .cwd(repo_dir)
        .env("GIT_TERMINAL_PROMPT", "0");
    let drivers = drivers_kept_out_of_the_answer(repo_dir);
    if !drivers.is_empty() {
        merge = merge.env("GIT_CONFIG_COUNT", drivers.len().to_string());
        for (at, (name, value)) in drivers.into_iter().enumerate() {
            merge = merge
                .env(format!("GIT_CONFIG_KEY_{at}"), name)
                .env(format!("GIT_CONFIG_VALUE_{at}"), value);
        }
    }
    let out = merge.output()?;
    // With `-z`, a merge that is clean answers with the merged tree's id and one NUL, and
    // nothing else. One that conflicts goes on: the names where it conflicts, each
    // NUL-ended, an empty one, and git's own words. The answer is taken only when it is
    // exactly that: anything else there was written by something that is not git, and
    // which of it is the answer cannot be told.
    let is_a_tree = |id: &[u8]| -> Option<String> {
        let id = std::str::from_utf8(id).ok()?;
        (id.len() == base_oid.len()
            && id.bytes().all(|b| b.is_ascii_hexdigit())
            && run_git_text(repo_dir, &["cat-file", "-t", id]).is_ok_and(|kind| kind == "tree"))
        .then(|| id.to_owned())
    };
    let cmd = format!("git merge-tree --write-tree {base_oid} {branch_oid}");
    let not_gits_alone = || WorktreeError::Git {
        cmd: cmd.clone(),
        stderr: "something beside git wrote into git's answer, so the merge could not be read; nothing was merged".to_owned(),
    };
    match out.code {
        Some(0) => out
            .stdout
            .strip_suffix(b"\0")
            .and_then(is_a_tree)
            .map(|tree_oid| MergeDryRun::Clean { tree_oid })
            .ok_or_else(not_gits_alone),
        Some(1) => {
            let mut fields = out.stdout.split(|&b| b == 0);
            // Git's answer begins with the tree's id; the names where it conflicts follow.
            if fields.next().and_then(is_a_tree).is_none() {
                return Err(not_gits_alone());
            }
            let mut paths: Vec<String> = fields
                .take_while(|name| !name.is_empty())
                .map(|name| String::from_utf8_lossy(name).into_owned())
                .collect();
            // A conflict is one whatever could be read of where: it is never shown as none.
            if paths.is_empty() {
                paths.push("(git did not say in which files)".to_owned());
            }
            Ok(MergeDryRun::Conflict {
                paths,
                details: String::from_utf8_lossy(&out.stdout).replace('\0', "\n").trim().to_owned(),
            })
        }
        _ => Err(WorktreeError::Git {
            cmd,
            stderr: said(&out.stderr),
        }),
    }
}

pub fn diff_tree_paths(
    repo_dir: &Path,
    from_oid: &str,
    to_oid: &str,
) -> Result<Vec<String>, WorktreeError> {
    let raw = run_git(
        repo_dir,
        &["diff-tree", "-r", "--no-commit-id", "--name-only", "-z", from_oid, to_oid],
    )?;
    Ok(raw
        .split(|&b| b == 0)
        .filter(|s| !s.is_empty())
        .map(|s| String::from_utf8_lossy(s).to_string())
        .collect())
}

pub fn diff_name_status(
    dir: &Path,
    base_commit: &str,
) -> Result<Vec<FileChange>, WorktreeError> {
    let raw = run_git(dir, &["diff", "--name-status", "-z", base_commit])?;
    let mut parts = raw.split(|&b| b == 0).filter(|s| !s.is_empty());
    let mut out = Vec::new();
    while let Some(status_bytes) = parts.next() {
        let status = String::from_utf8_lossy(status_bytes);
        let first = status.chars().next().unwrap_or('M');
        let kind = match first {
            'A' => FileChangeKind::Added,
            'D' => FileChangeKind::Deleted,
            'R' | 'C' => FileChangeKind::Renamed,
            _ => FileChangeKind::Modified,
        };
        let path = if matches!(first, 'R' | 'C') {
            let _old = parts.next();
            parts.next()
        } else {
            parts.next()
        };
        if let Some(p) = path {
            out.push(FileChange {
                path: String::from_utf8_lossy(p).to_string(),
                kind,
            });
        }
    }
    Ok(out)
}

pub fn is_ancestor(repo_dir: &Path, ancestor_ref: &str, descendant_ref: &str) -> bool {
    matches!(
        git(
            repo_dir,
            &["merge-base", "--is-ancestor", ancestor_ref, descendant_ref],
        ),
        Ok(out) if out.success()
    )
}

/// Whether `commit` is in the history of `of`: yes, no, or git could not say (a name it
/// does not know, a folder that is no repository). "Could not say" is never "no".
pub fn ancestry(repo_dir: &Path, commit: &str, of: &str) -> Result<bool, WorktreeError> {
    let args = ["merge-base", "--is-ancestor", commit, of];
    let out = git(repo_dir, &args)?;
    match out.code {
        Some(0) => Ok(true),
        Some(1) => Ok(false),
        _ => Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: said(&out.stderr),
        }),
    }
}

pub fn stage_individual_paths(dir: &Path, paths: &[String]) -> Result<(), WorktreeError> {
    if paths.is_empty() {
        return Ok(());
    }
    // Never invoke `git add -A`: tracked `.gitignore` negations can leak carried secrets.
    // And each path as the name it is, never as a pattern.
    let mut args: Vec<&str> = vec!["--literal-pathspecs", "add", "--"];
    args.extend(paths.iter().map(String::as_str));
    let out = git(dir, &args)?;
    if out.success() {
        Ok(())
    } else {
        Err(WorktreeError::Git {
            cmd: "git add -- <paths>".to_owned(),
            stderr: said(&out.stderr),
        })
    }
}

/// The name a commit is made under when the person's git has none set.
const FALLBACK_IDENTITY: [&str; 4] = [
    "-c",
    "user.name=ConsensFlow 4",
    "-c",
    "user.email=consensflow4@local",
];

pub fn commit_staged(dir: &Path, message: &str) -> Result<(), WorktreeError> {
    if git(dir, &["commit", "-m", message])?.success() {
        return Ok(());
    }
    let mut args: Vec<&str> = FALLBACK_IDENTITY.to_vec();
    args.extend(["commit", "-m", message]);
    let retry = git(dir, &args)?;
    if retry.success() {
        Ok(())
    } else {
        Err(WorktreeError::Git {
            cmd: "git commit".to_owned(),
            stderr: said(&retry.stderr),
        })
    }
}

/// Every path that any commit after `base`, up to `head`, added, changed or removed. A file
/// that one commit added and a later one removed is in no tree at either end, and is named
/// here: the commit that added it is still part of the history.
pub fn paths_in_commits(
    repo_dir: &Path,
    base: &str,
    head: &str,
) -> Result<Vec<String>, WorktreeError> {
    paths_in_commits_of(repo_dir, base, &[head.to_owned()])
}

/// As [`paths_in_commits`], for the commits after `base` up to any of `tips`. A tip git no
/// longer has is left out.
pub fn paths_in_commits_of(
    repo_dir: &Path,
    base: &str,
    tips: &[String],
) -> Result<Vec<String>, WorktreeError> {
    let mut asked = vec!["rev-list", "--ignore-missing"];
    asked.extend(tips.iter().map(String::as_str));
    let not_base = format!("^{base}");
    asked.push(&not_base);
    let commits = run_git_text(repo_dir, &asked)?;
    let mut paths = Vec::new();
    // Each commit is asked by itself: its names come back ended by a NUL each and nothing
    // else, so a name is whatever stands between two of them, new lines and all.
    for commit in commits.lines().filter(|line| !line.is_empty()) {
        let raw = run_git(
            repo_dir,
            &["diff-tree", "-r", "-m", "--root", "--no-commit-id", "--name-only", "-z", commit],
        )?;
        paths.extend(
            raw.split(|&b| b == 0)
                .filter(|name| !name.is_empty())
                .map(|name| String::from_utf8_lossy(name).to_string()),
        );
    }
    paths.sort();
    paths.dedup();
    Ok(paths)
}

/// Every commit the checkout at `dir` has had checked out, as far back as git remembers for
/// it: on the task's branch, on a branch of the worker's own, on none.
pub fn checked_out_before(dir: &Path) -> Vec<String> {
    let mut seen: Vec<String> = run_git_text(dir, &["reflog", "show", "-n", "1000", "--format=%H", "HEAD"])
        .map(|log| log.lines().map(|line| line.trim().to_owned()).collect())
        .unwrap_or_default();
    seen.retain(|id| !id.is_empty());
    seen.sort();
    seen.dedup();
    seen
}

/// A checkout git has registered: where, as git names the place, and on which branch, when
/// it is on one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Checkout {
    pub at: String,
    pub branch: Option<String>,
}

/// The checkouts git has registered, the folder of each being there or not.
pub fn worktrees_registered(repo_dir: &Path) -> Result<Vec<Checkout>, WorktreeError> {
    let listed = run_git(repo_dir, &["worktree", "list", "--porcelain", "-z"])?;
    let mut found: Vec<Checkout> = Vec::new();
    // Each checkout is a run of lines: where it is, then what it has checked out.
    for line in listed.split(|&b| b == 0) {
        if let Some(path) = line.strip_prefix(b"worktree ") {
            found.push(Checkout {
                at: String::from_utf8_lossy(path).into_owned(),
                branch: None,
            });
        } else if let (Some(name), Some(last)) =
            (line.strip_prefix(b"branch refs/heads/"), found.last_mut())
        {
            last.branch = Some(String::from_utf8_lossy(name).into_owned());
        }
    }
    Ok(found)
}

/// Whether two names are one folder: the folder itself when it is there, else the folder it
/// would be in and its own name. Git writes the resolved name down.
pub fn same_place(a: &Path, b: &Path) -> bool {
    a == b || resolved(a) == resolved(b)
}

/// A name for a folder that two spellings of it share, the folder being there or not. The
/// system is asked first: it alone knows what a link in the path leads to. For a path that
/// is not all there, it is taken piece by piece: each piece that is there is resolved, so
/// that a `..` after it leaves the real folder; a link whose end is away (a disk that is not
/// there) is followed as written; and what is beyond is taken as written. Git writes a way
/// back to a checkout as a whole path or as the way from its own folder.
fn resolved(path: &Path) -> std::path::PathBuf {
    use std::path::Component;
    if let Ok(there) = std::fs::canonicalize(path) {
        return there;
    }
    let mut at = std::path::PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                if !at.pop() {
                    at.push("..");
                }
            }
            piece => {
                at.push(piece);
                if let Ok(there) = std::fs::canonicalize(&at) {
                    at = there;
                } else if let Ok(leads_to) = std::fs::read_link(&at) {
                    at.pop();
                    at.push(leads_to);
                }
            }
        }
    }
    at
}

/// What a linked checkout's folder says of itself: git's own name for the checkout (the name
/// of git's folder for it under the repository's `worktrees`, given when the checkout is
/// made and kept when it is moved), and the repository it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Linked {
    pub name: String,
    pub common_dir: std::path::PathBuf,
}

/// Reads what a folder says of itself, from its own `.git` file. Nothing when the folder is
/// no linked checkout: it has no `.git`, or is a repository of its own. An error when that
/// cannot be read: "cannot be read" is not "is not a checkout".
pub fn linked_checkout(checkout_dir: &Path) -> Result<Option<Linked>, WorktreeError> {
    let dot_git = checkout_dir.join(".git");
    let kind = match std::fs::symlink_metadata(&dot_git) {
        Ok(kind) => kind,
        Err(none) if none.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(why) => return Err(why.into()),
    };
    if !kind.is_file() {
        return Ok(None);
    }
    let said = std::fs::read_to_string(&dot_git)?;
    let Some(way) = said.trim().strip_prefix("gitdir:") else {
        return Ok(None);
    };
    let own = Path::new(way.trim());
    let own = if own.is_absolute() {
        own.to_path_buf()
    } else {
        checkout_dir.join(own)
    };
    let name = own.file_name().and_then(|name| name.to_str());
    let worktrees = own.parent();
    let common = worktrees.and_then(Path::parent);
    Ok(match (name, worktrees.and_then(Path::file_name), common) {
        (Some(name), Some(under), Some(common)) if under == "worktrees" => Some(Linked {
            name: name.to_owned(),
            common_dir: common.to_path_buf(),
        }),
        _ => None,
    })
}

/// Git's own name for a checkout that was just made; nothing when it cannot be told.
pub fn worktree_name(checkout_dir: &Path) -> Option<String> {
    linked_checkout(checkout_dir)
        .ok()
        .flatten()
        .map(|linked| linked.name)
}

/// The repository that answers at a folder: where git keeps what all its checkouts share.
pub fn common_dir(repo_dir: &Path) -> Result<std::path::PathBuf, WorktreeError> {
    let said = run_git_text(
        repo_dir,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    Ok(std::path::PathBuf::from(said.trim()))
}

/// Where the checkout git knows by this name is now, its folder being there or not; nothing
/// when git has no checkout of that name. Read from what git keeps for each checkout: the
/// way back to the checkout's own `.git` (gitrepository-layout, `worktrees/<id>/gitdir`).
///
/// An error when git could not be asked (the repository's folder is away, or cannot be
/// read), or when git's folder for the checkout is there and does not say where the
/// checkout is: neither is the same as git having no such checkout, and nothing may be
/// concluded from them.
pub fn worktree_named(
    repo_dir: &Path,
    name: &str,
) -> Result<Option<std::path::PathBuf>, WorktreeError> {
    if name.is_empty() || name.contains(['/', '\\']) || name == "." || name == ".." {
        return Err(WorktreeError::InvalidPath(format!(
            "{name:?} is not a name git gives a checkout"
        )));
    }
    let own = common_dir(repo_dir)?.join("worktrees").join(name);
    let kept = own.join("gitdir");
    let incomplete = || WorktreeError::Git {
        cmd: format!("reading {}", kept.display()),
        stderr: "git's record of the checkout is there and does not say where the checkout is"
            .to_owned(),
    };
    let back = match std::fs::read_to_string(&kept) {
        Ok(back) => back,
        Err(none) if none.kind() == std::io::ErrorKind::NotFound => {
            // No such name at all, or a record with its way back missing.
            return if own.try_exists()? {
                Err(incomplete())
            } else {
                Ok(None)
            };
        }
        Err(why) => return Err(why.into()),
    };
    // The whole path, or (`worktree.useRelativePaths`) the way from git's own folder for the
    // checkout.
    let back = Path::new(back.trim());
    if back.as_os_str().is_empty() {
        return Err(incomplete());
    }
    let back = if back.is_absolute() {
        back.to_path_buf()
    } else {
        own.join(back)
    };
    Ok(back.parent().map(Path::to_path_buf))
}

/// What git's own folder for a quiet checkout holds: one where nothing is under way. Seen
/// after commits, a stash and its pop, an amend, a reset, a switch, a merge that went through
/// and a fetch, with refs kept as files and as tables (git 2.56).
///
/// Three of these are what finished work leaves behind, and none says anything is under way
/// (a merge or a rebase that is has `MERGE_HEAD`, `rebase-merge` or `rebase-apply` beside
/// it): `MERGE_RR`, which every commit leaves, empty, where `rerere` is on; `AUTO_MERGE`,
/// left by a rebase that went through; `REBASE_HEAD`, left by one that stopped and was
/// carried on.
///
/// Not here, though they look alike: `TAG_EDITMSG`, which git takes away when the tag is
/// made, so that what is left is the message of a tag that was not.
const QUIET: &[&str] = &[
    "HEAD",
    "ORIG_HEAD",
    "FETCH_HEAD",
    "COMMIT_EDITMSG",
    "MERGE_RR",
    "AUTO_MERGE",
    "REBASE_HEAD",
    // Left by `git branch --edit-description` once the description is saved.
    "EDIT_DESCRIPTION",
    "index",
    "gitdir",
    "commondir",
    "logs",
    "refs",
    "reftable",
    "locked",
    "config.worktree",
    "info",
    ".DS_Store",
];

/// What git keeps for a checkout beyond what a quiet one has, in words: what git itself is
/// in the middle of there. Git holds that in its own folder for the checkout and in refs
/// that are the checkout's alone, with whatever it set aside (the changes `--autostash` put
/// by, the commits a rebase has yet to replay, a list of commits still to be picked, notes
/// being merged), and none of it shows as a changed file. Empty when there is nothing.
///
/// It does not go by a list of the things git can be in the middle of: such a list misses
/// some. Whatever is there and is not what a quiet checkout has counts, and what is not
/// known by name is named as it is.
pub fn unfinished_work(checkout_dir: &Path) -> Result<Vec<String>, WorktreeError> {
    kept_beyond_a_quiet_checkout(checkout_dir, false)
}

/// What [`unfinished_work`] finds; with `only_operations`, only what is an operation of
/// git's that is under way and can be finished or given up there ([`is_an_operation`]).
fn kept_beyond_a_quiet_checkout(
    checkout_dir: &Path,
    only_operations: bool,
) -> Result<Vec<String>, WorktreeError> {
    let own = run_git_text(checkout_dir, &["rev-parse", "--absolute-git-dir"])?;
    let own = Path::new(own.trim());
    let mut found: Vec<String> = Vec::new();
    let mut note = |name: &str| {
        if only_operations && !is_an_operation(name, own) {
            return;
        }
        let what = in_words(name, own);
        if !found.contains(&what) {
            found.push(what);
        }
    };

    // What is in git's folder for the checkout.
    let mut names: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(own)? {
        names.push(entry?.file_name().to_string_lossy().into_owned());
    }
    names.sort();
    for name in names {
        let quiet = QUIET.contains(&name.as_str())
            || name.starts_with("fsmonitor")
            || name.starts_with("sharedindex.")
            // The index of its own that a look at the copy makes its tree in, for a moment.
            || name.starts_with("cf4-shown-index-")
            // What git leaves when it has finished, with nothing in it: the folder of a
            // series of picks, and the folder a merge of notes worked in.
            || (name == "sequencer" && !has_something(&own.join("sequencer").join("todo")))
            || (name == "NOTES_MERGE_WORKTREE" && !has_something(&own.join(&name)));
        if !quiet {
            note(&name);
        }
    }

    // Git's refs for the checkout, wherever git keeps them: its own refs outside `refs/`
    // (what a merge set aside is one, and with refs kept in tables it is no file), and the
    // refs under the three names that are a checkout's alone.
    let alone = |name: &str| {
        ["refs/bisect/", "refs/worktree/", "refs/rewritten/"]
            .iter()
            .any(|under| name.starts_with(under))
    };
    match run_git_text(
        checkout_dir,
        &["for-each-ref", "--include-root-refs", "--format=%(refname)"],
    ) {
        Ok(listed) => {
            for name in listed.lines().map(str::trim) {
                let its_own = !name.is_empty() && !name.starts_with("refs/");
                if (its_own && !QUIET.contains(&name)) || alone(name) {
                    note(name);
                }
            }
        }
        // A git from before it could list those: they are asked for one by one.
        Err(_) => {
            for name in [
                "MERGE_HEAD",
                "MERGE_AUTOSTASH",
                "CHERRY_PICK_HEAD",
                "REVERT_HEAD",
                "BISECT_HEAD",
                "BISECT_EXPECTED_REV",
            ] {
                if run_git_text(checkout_dir, &["rev-parse", "--verify", "--quiet", name]).is_ok() {
                    note(name);
                }
            }
            let listed = run_git_text(
                checkout_dir,
                &[
                    "for-each-ref",
                    "--format=%(refname)",
                    "refs/bisect",
                    "refs/worktree",
                    "refs/rewritten",
                ],
            )?;
            for name in listed.lines().map(str::trim).filter(|name| !name.is_empty()) {
                note(name);
            }
        }
    }
    Ok(found)
}

/// Whether something git keeps for a checkout is an operation under way there, which
/// whoever began it can finish or give up: a merge (and changes set aside for one), a
/// rebase or patches being applied, a pick, a revert, a series of either with something
/// still to do, a bisect, a merge of notes. As git's own `status` has them, with the two
/// it does not show.
///
/// Not these, which a quiet checkout does not have and which are no operation: the folder
/// of a submodule that was set up in the checkout, a tool's own folder, an editor's
/// leftover, a message kept for the next commit (`MERGE_MSG` after a pick with
/// `--no-commit`, `SQUASH_MSG`), an empty folder a series left. An accept that refused for
/// those could never be made, for a reason nobody can act on.
fn is_an_operation(name: &str, own: &Path) -> bool {
    match name {
        "MERGE_HEAD" | "MERGE_AUTOSTASH" | "rebase-merge" | "rebase-apply" | "CHERRY_PICK_HEAD"
        | "REVERT_HEAD" => true,
        // Only while its list of what is still to do has something in it. Its size is
        // asked, and it is not read: a subject in another encoding than UTF-8 is in it.
        "sequencer" => has_something(&own.join("sequencer").join("todo")),
        // What git itself goes by for a merge of notes that is under way.
        "NOTES_MERGE_PARTIAL" | "NOTES_MERGE_REF" => true,
        other => other.starts_with("BISECT_") || other.starts_with("refs/bisect/"),
    }
}

/// One thing git keeps for a checkout, said as what git is in the middle of; by its own name
/// when it is not one of these.
fn in_words(name: &str, own: &Path) -> String {
    // Each says what was found. It says what git is in the middle of only where the thing
    // is there for no other reason: git takes it away when the operation ends.
    let words = match name {
        "MERGE_AUTOSTASH" => "changes set aside for a merge",
        "MERGE_HEAD" => "a merge",
        "MERGE_MSG" | "MERGE_MODE" => "a message kept for the next commit",
        "SQUASH_MSG" => "a squashed merge that is not committed yet",
        "rebase-merge" => "a rebase",
        "TAG_EDITMSG" => "the message of a tag that was not made",
        // Git keeps patches being applied where it keeps one kind of rebase.
        "rebase-apply" if own.join("rebase-apply").join("applying").exists() => {
            "patches being applied (git am)"
        }
        "rebase-apply" => "a rebase",
        "CHERRY_PICK_HEAD" => "a cherry-pick",
        "REVERT_HEAD" => "a revert",
        "sequencer" => "commits still to be cherry-picked or reverted",
        "BISECT_LOG" | "BISECT_HEAD" | "BISECT_EXPECTED_REV" | "BISECT_START" | "BISECT_TERMS"
        | "BISECT_NAMES" | "BISECT_ANCESTORS_OK" | "BISECT_FIRST_PARENT" | "BISECT_RUN" => {
            "a bisect"
        }
        bisect if bisect.starts_with("refs/bisect/") => "a bisect",
        "NOTES_MERGE_PARTIAL" | "NOTES_MERGE_REF" => "a merge of notes",
        "NOTES_MERGE_WORKTREE" => "files of a merge of notes",
        alone if alone.starts_with("refs/worktree/") || alone.starts_with("refs/rewritten/") => {
            "refs that are this copy's alone"
        }
        other => return format!("`{other}`, in git's own folder for this copy"),
    };
    words.to_owned()
}

/// Whether there is a file with something in it, or a folder with something in it, here.
fn has_something(at: &Path) -> bool {
    match std::fs::metadata(at) {
        Ok(found) if found.is_dir() => std::fs::read_dir(at).is_ok_and(|mut inside| inside.next().is_some()),
        Ok(found) => found.len() > 0,
        Err(_) => false,
    }
}

/// Whether the repository that answers at this folder has this commit.
pub fn has_commit(repo_dir: &Path, commit: &str) -> bool {
    matches!(
        git(repo_dir, &["cat-file", "-e", &format!("{commit}^{{commit}}")]),
        Ok(out) if out.success()
    )
}

/// The commit the branch of exactly this name points at; nothing when there is no such
/// branch. A tag or anything else of the same name is not asked about.
pub fn branch_tip(repo_dir: &Path, branch: &str) -> Option<String> {
    run_git_text(
        repo_dir,
        &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")],
    )
    .ok()
    .map(|tip| tip.trim().to_owned())
    .filter(|tip| !tip.is_empty())
}

/// Whether the repository has a branch of this name.
pub fn branch_exists(repo_dir: &Path, branch: &str) -> bool {
    let name = format!("refs/heads/{branch}");
    matches!(
        git(repo_dir, &["show-ref", "--verify", "--quiet", &name]),
        Ok(out) if out.success()
    )
}

/// The line in a landing commit's message that names the work it landed: the copy's own
/// last commit, whole. By it the board knows later that a copy's work is in the project,
/// though none of the copy's own commits is.
pub const LANDED: &str = "Cf4-Work: ";

/// Makes the commit that lands a task's work: `tree` as what it holds, on `ours` and on
/// nothing else, beside the checkout (no file and no branch is touched). Gives its id.
///
/// It has one parent. The copy's own commits are not in the project's history: a commit
/// of the worker's that added something and a later one that took it away would bring it
/// into that history though no look showed it, since a look shows what the project's files
/// become. What lands is the tree that was shown, and nothing else of the copy.
pub fn commit_landing(
    repo_dir: &Path,
    tree: &str,
    ours: &str,
    message: &str,
) -> Result<String, WorktreeError> {
    let made = ["commit-tree", tree, "-p", ours, "-m", message];
    let first = git(repo_dir, &made)?;
    let done = if first.success() {
        first
    } else {
        // No name set for commits: the same fallback as for a copy's leftover changes.
        let mut args: Vec<&str> = FALLBACK_IDENTITY.to_vec();
        args.extend(made);
        git(repo_dir, &args)?
    };
    if done.success() {
        Ok(String::from_utf8_lossy(&done.stdout).trim().to_owned())
    } else {
        Err(WorktreeError::Git {
            cmd: "git commit-tree".to_owned(),
            stderr: said(&done.stderr),
        })
    }
}

/// How many of a branch's own commits are tried, beside those whose message names the
/// work, to find one that is what merging the work made.
const HELD_BY_AT_MOST: usize = 60;

/// Whether a branch of the project's holds some work, and when it does not, why not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Holds {
    /// It does: see [`held_by`].
    Yes,
    /// Merging the work there now would change something, or conflict.
    WouldChange,
    /// Merging the work there now would change nothing, and yet no commit of the branch's
    /// is what merging it made: nothing says that the branch ever took it in.
    NoCommitTookIt,
    /// Git could not be asked.
    NotTold,
}

/// Whether merging `work` into `branch` now would change nothing at all there. What a
/// look of the work would show is nothing, then. It is **not** by itself that the branch
/// holds the work: a merge the project has set to keep its own side (`merge=union`, a
/// driver) changes nothing and takes nothing in.
fn merging_changes_nothing(repo_dir: &Path, ours: &str, work: &str) -> Option<bool> {
    match (merge_tree_dry_run(repo_dir, ours, work), tree_of(repo_dir, ours)) {
        (Ok(MergeDryRun::Clean { tree_oid }), Ok(now)) => Some(tree_oid == now),
        (Ok(MergeDryRun::Conflict { .. }), Ok(_)) => Some(false),
        _ => None,
    }
}

/// Whether `branch` holds `work` (a copy's or a branch's last commit): what a copy or a
/// branch may be removed for. Either the work is one of the branch's own commits; or
/// **both** of these:
///
/// - merging it into the branch now would change nothing there (a look of it shows nothing
///   to come); **and**
/// - a commit of the branch's own line, made since `since`, **is what merging the work
///   into its parent makes**, and is not as its parent was. Such a commit is what an
///   accept lands; so is one the person made of the same merge (a landing they reworded;
///   the work's commits picked one after the other).
///
/// (Work that is at its end as the commit it began from holds nothing, and is held.)
///
/// Neither is enough alone:
///
/// - That merging now changes nothing: with a merge setting that keeps the project's
///   side, that is so of work the project never took in, and a branch deleted for it was
///   the last to hold a worker's commit (T-62).
/// - That a commit once took it in: the person may have taken it back since (a revert),
///   and a look then shows the work as still to come (T-60).
/// - Nor that a commit's message names the work ([`LANDED`]): anyone may write that
///   line. A commit that carries it is only tried first.
///
/// The first is asked first, and the commits are looked through only when it holds: for
/// work the project does not hold, one merge is tried and no more.
pub fn held_by(repo_dir: &Path, since: &str, branch: &str, work: &str) -> Holds {
    if is_ancestor(repo_dir, work, branch) {
        return Holds::Yes;
    }
    let (Ok(ours), Ok(work)) = (rev_parse_ref(repo_dir, branch), rev_parse_ref(repo_dir, work)) else {
        return Holds::NotTold;
    };
    match merging_changes_nothing(repo_dir, &ours, &work) {
        Some(true) => {}
        Some(false) => return Holds::WouldChange,
        None => return Holds::NotTold,
    }
    // Work that is, at its end, as the commit it began from: there is nothing in it to
    // take in, whatever a merge is set to do. (What its own commits held on the way never
    // reaches the project: an accepted task lands as what it is at its end.)
    if let Ok(common) = merge_base(repo_dir, &ours, &work) {
        if let (Ok(at_its_end), Ok(as_it_began)) = (tree_of(repo_dir, &work), tree_of(repo_dir, &common)) {
            if at_its_end == as_it_began {
                return Holds::Yes;
            }
        }
    }
    // The branch's own line since the copy began; when the branch was put back to before
    // that, since where the two last had a commit in common.
    let since = if is_ancestor(repo_dir, since, &ours) {
        since.to_owned()
    } else {
        match merge_base(repo_dir, &ours, &work) {
            Ok(common) => common,
            Err(_) => return Holds::NoCommitTookIt,
        }
    };
    let range = format!("{since}..{ours}");
    let named = format!("^{LANDED}{work}$");
    let listed = |more: &[&str]| -> Vec<String> {
        let mut args = vec!["rev-list", "--first-parent"];
        args.extend(more.iter().copied());
        args.push(&range);
        run_git_text(repo_dir, &args)
            .unwrap_or_default()
            .lines()
            .map(|line| line.trim().to_owned())
            .filter(|line| !line.is_empty())
            .collect()
    };
    let count = format!("--max-count={HELD_BY_AT_MOST}");
    let mut tried: Vec<String> = Vec::new();
    let named_first = listed(&["--max-count=8", "--grep", &named]);
    for commit in named_first.into_iter().chain(listed(&[&count])) {
        if tried.contains(&commit) {
            continue;
        }
        tried.push(commit.clone());
        let (Ok(holds), Ok(parent)) = (tree_of(repo_dir, &commit), rev_parse_ref(repo_dir, &format!("{commit}^")))
        else {
            continue;
        };
        // A commit that is as its parent was took nothing in, of anyone's.
        if tree_of(repo_dir, &parent).is_ok_and(|before| before == holds) {
            continue;
        }
        if matches!(
            merge_tree_dry_run(repo_dir, &parent, &work),
            Ok(MergeDryRun::Clean { tree_oid }) if tree_oid == holds
        ) {
            return Holds::Yes;
        }
    }
    Holds::NoCommitTookIt
}

/// As [`git`], for a command that reads its input to the end: given these bytes, and then
/// the end of its input.
fn git_given(dir: &Path, args: &[&str], input: &[u8]) -> std::io::Result<Finished> {
    Program::new("git")
        .args(args.iter().copied())
        .cwd(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output_given(input)
}

/// The id git gives these bytes as a blob, as they are: none of its filters is run (it
/// is told no path), and nothing is written anywhere.
pub fn blob_id_of(dir: &Path, bytes: &[u8]) -> Option<String> {
    let out = git_given(dir, &["hash-object", "--stdin"], bytes).ok()?;
    let id = said(&out.stdout);
    (out.success() && !id.is_empty()).then_some(id)
}

/// How much is asked of git at once when blobs are read: a blob larger than this is read
/// by itself.
const BLOBS_READ_AT_ONCE: u64 = 32 * 1024 * 1024;

/// What each of these blobs holds, as git stores it: `(id, size)` in, the bytes by id
/// out. One git for many of them. A blob git does not answer for is not in the answer.
pub fn blobs_read(dir: &Path, blobs: &[(String, u64)]) -> HashMap<String, Vec<u8>> {
    let mut read: HashMap<String, Vec<u8>> = HashMap::new();
    let mut rest = blobs;
    while !rest.is_empty() {
        // As many as stay under the limit; one at least.
        let (mut some, mut size) = (0, 0u64);
        while some < rest.len() && (some == 0 || size + rest[some].1 <= BLOBS_READ_AT_ONCE) {
            size += rest[some].1;
            some += 1;
        }
        let (now, later) = rest.split_at(some);
        rest = later;
        let asked: String = now.iter().map(|(id, _)| format!("{id}\n")).collect();
        let Ok(out) = git_given(dir, &["cat-file", "--batch"], asked.as_bytes()) else {
            continue;
        };
        // For each: "<id> <kind> <size>\n", its bytes, and a line end; or "<id> missing\n".
        let mut left = out.stdout.as_slice();
        while let Some(end) = left.iter().position(|&byte| byte == b'\n') {
            let head = String::from_utf8_lossy(&left[..end]).into_owned();
            left = &left[end + 1..];
            let mut words = head.split_whitespace();
            let (Some(id), Some(kind), Some(size)) = (words.next(), words.next(), words.next()) else {
                continue;
            };
            let Ok(size) = size.parse::<usize>() else {
                break;
            };
            if left.len() < size {
                break;
            }
            if kind == "blob" {
                read.insert(id.to_owned(), left[..size].to_vec());
            }
            left = left.get(size + 1..).unwrap_or_default();
        }
    }
    read
}

/// Makes the merge commit of `ours` and `theirs`, with `tree` as what it holds, beside the
/// checkout: no file and no branch is touched. Gives its id.
pub fn commit_merge(
    repo_dir: &Path,
    tree: &str,
    ours: &str,
    theirs: &str,
    message: &str,
) -> Result<String, WorktreeError> {
    let made = ["commit-tree", tree, "-p", ours, "-p", theirs, "-m", message];
    let first = git(repo_dir, &made)?;
    let done = if first.success() {
        first
    } else {
        // No name set for commits: the same fallback as for a copy's leftover changes.
        let mut args: Vec<&str> = FALLBACK_IDENTITY.to_vec();
        args.extend(made);
        git(repo_dir, &args)?
    };
    if done.success() {
        Ok(String::from_utf8_lossy(&done.stdout).trim().to_owned())
    } else {
        Err(WorktreeError::Git {
            cmd: "git commit-tree".to_owned(),
            stderr: said(&done.stderr),
        })
    }
}

/// Steps the checkout forward onto `commit`, which must come after what is checked out. Git
/// itself refuses when the step would write over a file of the person's that is in no
/// commit, ignored or not, and when the checkout has moved on since `commit` was made: for
/// a step forward, unlike for a real merge, `--no-overwrite-ignore` is kept to.
///
/// The options the person has set for merges into `branch` (`branch.<name>.mergeOptions`)
/// are for merges they make: with `--squash` among them git ends well and moves nothing. They
/// are set aside for this one step, and the step is done only when the checkout holds
/// `commit` afterwards. It may be past it: a hook of the project's own that runs after a
/// merge can make a commit of its own on top.
pub fn step_onto(repo_dir: &Path, branch: &str, commit: &str) -> Result<(), WorktreeError> {
    // One more setting for this one command, beside whatever git was handed already. It is
    // named through a variable, so that no character of a branch's name is taken for part of
    // the setting: git splits what stands before the variable's name at the last `=`.
    let no_options = format!("--config-env=branch.{branch}.mergeOptions=CF4_NO_MERGE_OPTIONS");
    let out = Program::new("git")
        .args([
            no_options.as_str(),
            "merge",
            "--ff-only",
            "--no-squash",
            "--no-overwrite-ignore",
            // Whatever the person's `merge.autostash` says: with their changes put away and
            // brought back, what they had staged is staged no more, and an edit of a file
            // the merge changes leaves their checkout in conflict. Without it git refuses
            // the step where it would touch a file of theirs, and nothing of theirs moves.
            "--no-autostash",
            commit,
        ])
        .cwd(repo_dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("CF4_NO_MERGE_OPTIONS", "")
        .output()?;
    if !out.success() {
        // Why git stopped is not read out of its words, which come in the person's own
        // language, and nothing is set here to change that: a hook of the project's runs
        // under this command too. Whoever asked looks at the project instead.
        return Err(WorktreeError::Git {
            cmd: format!("git merge --ff-only {commit}"),
            stderr: said(&out.stderr),
        });
    }
    if is_ancestor(repo_dir, commit, "HEAD") {
        Ok(())
    } else {
        Err(WorktreeError::NotMerged(format!(
            "git ended without moving the project onto the merge ({}); see `git status` there",
            commit.chars().take(10).collect::<String>()
        )))
    }
}

/// Whether git has a checkout registered at `path`, the folder being there or not: one that
/// was moved or deleted by hand is registered still, with whatever was staged in it.
pub fn worktree_registered(repo_dir: &Path, path: &Path) -> bool {
    worktrees_registered(repo_dir)
        .unwrap_or_default()
        .iter()
        .any(|made| same_place(Path::new(&made.at), path))
}
