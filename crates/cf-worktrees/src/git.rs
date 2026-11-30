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
    // As git wrote it: a folder's name may end in a space or a line end of its own.
    run_git_text(dir, &["rev-parse", "--show-toplevel"]).map(Some)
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
    // Each as "<key>\n<value>", ended by a NUL: a folder's name may have a space in it.
    let listed = run_git(
        dir,
        &[
            "config",
            "-z",
            "--blob",
            &format!("{tree}:.gitmodules"),
            "--get-regexp",
            r"^submodule\..*\.path$",
        ],
    )
    .unwrap_or_default();
    listed
        .split(|&b| b == 0)
        .filter(|entry| !entry.is_empty())
        .filter_map(|entry| {
            let at = entry.iter().position(|&b| b == b'\n')?;
            Some(String::from_utf8_lossy(&entry[at + 1..]).into_owned())
        })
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
///
/// `gone` are the paths the folder no longer has: each is taken out of the index by its
/// name. (Told to `git add`, a name that is a folder now, where a file was, takes
/// everything under the folder with it, a lent file too: T-64.)
pub fn tree_with(dir: &Path, paths: &[String], gone: &[String]) -> Result<String, WorktreeError> {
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
        if !gone.is_empty() {
            let mut args: Vec<&str> = vec!["update-index", "--force-remove", "--"];
            args.extend(gone.iter().map(String::as_str));
            let out = git_with_index(dir, &beside, &args)?;
            if !out.success() {
                return Err(WorktreeError::Git {
                    cmd: "git update-index --force-remove -- <paths> (in an index of its own)".to_owned(),
                    stderr: said(&out.stderr),
                });
            }
        }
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

/// What git wrote, as text, with the line end at its end taken off and nothing else. A
/// name that git gives (a branch's, a ref's, a folder's) may begin or end with a space of
/// any kind, and is that name: trimmed, the branch `release` and one named `release` with
/// a no-break space after it were one, and a look at the first was accepted into the
/// second (T-69).
///
/// One line end, and no more: a folder whose own name ends in one comes back from git with
/// two, and the first of them is the name's (T-71). Git ends what it writes with a line
/// feed alone; a carriage return before it is the name's too.
fn as_written(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes);
    text.strip_suffix('\n').unwrap_or(&text).to_owned()
}

pub fn run_git_text(dir: &Path, args: &[&str]) -> Result<String, WorktreeError> {
    let bytes = run_git(dir, args)?;
    Ok(as_written(&bytes))
}

pub fn rev_parse_head(dir: &Path) -> Result<String, WorktreeError> {
    run_git_text(dir, &["rev-parse", "HEAD"])
}

pub fn rev_parse_ref(dir: &Path, reference: &str) -> Result<String, WorktreeError> {
    run_git_text(dir, &["rev-parse", "--verify", reference])
}

/// The branch a checkout has checked out, by its own name; `None` when it has none (its
/// `HEAD` is at a commit); an error when git could not say. Three answers: "no branch is
/// checked out there" is said only of the second.
pub fn branch_checked_out(dir: &Path) -> Result<Option<String>, WorktreeError> {
    Ok(head_names(dir)?.map(|full| full.strip_prefix("refs/heads/").map_or(full.clone(), str::to_owned)))
}

/// The branch `dir` has checked out, as git resolves it, by its full name as git spells
/// it (`refs/heads/…`); `None` when it has a commit checked out and no branch.
///
/// A branch's name may itself be a symbolic ref to another (`alias` for `main`). Git
/// follows such a chain by itself, or one step at a call, by its version: it is asked
/// until the name it gives is no symbolic ref.
pub fn head_names(dir: &Path) -> Result<Option<String>, WorktreeError> {
    let Some(mut name) = names(dir, "HEAD")? else {
        return Ok(None);
    };
    for _ in 0..8 {
        match names(dir, &name)? {
            Some(next) if next != name => name = next,
            _ => break,
        }
    }
    Ok(Some(name))
}

/// What a symbolic ref names; `None` when `name` is no symbolic ref.
fn names(dir: &Path, name: &str) -> Result<Option<String>, WorktreeError> {
    let args = ["symbolic-ref", "--quiet", name];
    let out = git(dir, &args)?;
    match out.code {
        Some(0) => Ok(Some(as_written(&out.stdout))),
        // With `--quiet`, 1 is git's word for "this is no symbolic ref".
        Some(1) => Ok(None),
        _ => Err(WorktreeError::Git {
            cmd: format!("git {}", args.join(" ")),
            stderr: said(&out.stderr),
        }),
    }
}

/// Which file a path leads to, by the file system's own word; `None` when none is there.
#[cfg(unix)]
type WhichFile = (u64, u64);

#[cfg(unix)]
fn which_file(at: &Path) -> Option<WhichFile> {
    use std::os::unix::fs::MetadataExt;
    let found = std::fs::metadata(at).ok()?;
    Some((found.dev(), found.ino()))
}

#[cfg(not(unix))]
type WhichFile = std::path::PathBuf;

#[cfg(not(unix))]
fn which_file(at: &Path) -> Option<WhichFile> {
    std::fs::canonicalize(at).ok()
}

/// Whether two folders of one repository have **one branch** checked out; when so, the
/// name each has it by, as git resolves it.
///
/// One branch: the two names, as git resolves them, are the same, byte for byte; or git
/// keeps each in a file of its own and the file system says the two are one file. Git is
/// asked where it keeps each (`rev-parse --git-path`), and the file system is asked which
/// file that is: by the disk and the number it has the file under, where it gives those,
/// and else by the one path it gives for it. No spelling is compared and no rule of any
/// file system's is known here: on this Mac `Main` is `main`, `ς` is `Σ` and `CF4/T-1`
/// is `cf4/T-1`, each because the file system answers with one file for both (T-68,
/// T-69, T-71).
///
/// A branch git keeps in no file of its own (packed with the others, or in a table) is
/// found by its exact name alone, by git itself: then another spelling is another branch,
/// or none, and the answer here is "not one".
pub fn one_branch_checked_out(a: &Path, b: &Path) -> Result<Option<(String, String)>, WorktreeError> {
    let (Some(its), Some(theirs)) = (head_names(a)?, head_names(b)?) else {
        return Ok(None);
    };
    let kept_in = |dir: &Path, full: &str| -> Option<WhichFile> {
        let said = run_git_text(dir, &["rev-parse", "--git-path", full]).ok()?;
        // Git writes it from the folder it was asked in, or whole.
        which_file(&dir.join(said))
    };
    let one = its == theirs || matches!((kept_in(a, &its), kept_in(b, &theirs)), (Some(one), Some(other)) if one == other);
    let short = |full: String| full.strip_prefix("refs/heads/").map_or(full.clone(), str::to_owned);
    Ok(one.then(|| (short(its), short(theirs))))
}

/// The branch `dir` has checked out, by its own name. Git is asked for the full name: its
/// short one is for reading, and with a tag of the same name it shortens the branch `v2` to
/// `heads/v2`, which is no branch's name and no setting's.
pub fn current_branch(dir: &Path) -> Result<String, WorktreeError> {
    let full = run_git_text(dir, &["symbolic-ref", "HEAD"])
        .map_err(|_| WorktreeError::DetachedHead)?;
    match full.strip_prefix("refs/heads/") {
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
    // No renames: a file that was moved is one that went and one that came. (Folded into
    // one line, the name that went was dropped, and the file stayed in the work: T-66.)
    let mut args = vec!["status", "--porcelain=v1", "-z", "-uall", "--no-renames", "--ignore-submodules=none"];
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
        &["status", "--porcelain=v1", "-z", "-uall", "--no-renames", "--ignore-submodules=none"],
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

/// Whether `commit` is in the history of `of`: yes, no, or (`None`) git could not say,
/// as when `of` names a branch with no commit yet.
pub fn in_history(repo_dir: &Path, commit: &str, of: &str) -> Option<bool> {
    match git(repo_dir, &["merge-base", "--is-ancestor", commit, of]) {
        Ok(out) if out.code == Some(0) => Some(true),
        Ok(out) if out.code == Some(1) => Some(false),
        _ => None,
    }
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

/// Takes these paths out of what is staged, each by its name: paths the folder no longer
/// has. See [`tree_with`].
pub fn unstage_gone(dir: &Path, gone: &[String]) -> Result<(), WorktreeError> {
    if gone.is_empty() {
        return Ok(());
    }
    let mut args: Vec<&str> = vec!["update-index", "--force-remove", "--"];
    args.extend(gone.iter().map(String::as_str));
    run_git(dir, &args).map(|_| ())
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

/// A plain `git commit`, as a worker or the person makes one. For the tests: the board
/// itself makes no commit this way ([`commit_of`]).
#[cfg(test)]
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
    /// Git's own word that the checkout is locked (`git worktree lock`): the reason that
    /// was given for it, which may be none.
    pub locked: Option<String>,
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
                locked: None,
            });
        } else if let (Some(name), Some(last)) =
            (line.strip_prefix(b"branch refs/heads/"), found.last_mut())
        {
            last.branch = Some(String::from_utf8_lossy(name).into_owned());
        } else if let (Some(why), Some(last)) = (line.strip_prefix(b"locked"), found.last_mut()) {
            // `locked`, or `locked <the reason given>`.
            last.locked = Some(String::from_utf8_lossy(why).trim_start().to_owned());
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
            for name in listed.lines() {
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
            for name in listed.lines().filter(|name| !name.is_empty()) {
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

/// Makes a commit: `tree` as what it holds, on `parent` and on nothing else, beside the
/// checkout (no file and no branch is touched, and none of the hooks git runs for a commit
/// is run: `pre-commit`, `commit-msg`, `post-commit`).
/// Gives its id. Every commit the board makes is made this way, so the board knows the
/// commit it made and what it stands on, and reads neither back.
///
/// The commit that lands a task's work has one parent. The copy's own commits are not in
/// the project's history: a commit of the worker's that added something and a later one
/// that took it away would bring it into that history though no look showed it, since a
/// look shows what the project's files become. What lands is the tree that was shown, and
/// nothing else of the copy.
pub fn commit_of(
    repo_dir: &Path,
    tree: &str,
    parent: &str,
    message: &str,
) -> Result<String, WorktreeError> {
    let made = ["commit-tree", tree, "-p", parent, "-m", message];
    let first = git(repo_dir, &made)?;
    let done = if first.success() {
        first
    } else {
        // No name set for commits: the fallback.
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

/// Whether `dir`'s index holds each of `paths` as `tree` has it: there with the same
/// content, or in neither. Each path as the name it is.
pub fn index_is_as(dir: &Path, tree: &str, paths: &[String]) -> Result<bool, WorktreeError> {
    for some in paths.chunks(200) {
        let mut args: Vec<&str> = vec!["--literal-pathspecs", "diff", "--cached", "--quiet", tree, "--"];
        args.extend(some.iter().map(String::as_str));
        let out = git(dir, &args)?;
        match out.code {
            Some(0) => {}
            Some(1) => return Ok(false),
            _ => {
                return Err(WorktreeError::Git {
                    cmd: "git diff --cached --quiet <tree> -- <paths>".to_owned(),
                    stderr: said(&out.stderr),
                })
            }
        }
    }
    Ok(true)
}

/// The tree of what `dir`'s index holds now.
pub fn write_tree(dir: &Path) -> Result<String, WorktreeError> {
    Ok(run_git_text(dir, &["write-tree"])?.trim().to_owned())
}

/// Moves a branch, by its full name, from one commit to another: only while it is at
/// `from`, which git itself sees to. No file and no index is touched.
pub fn move_branch(dir: &Path, full_name: &str, to: &str, from: &str, why: &str) -> Result<(), WorktreeError> {
    run_git(dir, &["update-ref", "-m", why, full_name, to, from]).map(|_| ())
}

/// The same for a checkout that has no branch checked out: what it has checked out is
/// moved, which is its own and no branch.
pub fn move_own_head(dir: &Path, to: &str, from: &str, why: &str) -> Result<(), WorktreeError> {
    run_git(dir, &["update-ref", "--no-deref", "-m", why, "HEAD", to, from]).map(|_| ())
}

/// The paths under these names that a checkout's own index has an entry for: what is
/// staged there, what is only marked to be added, and what its last commit has and nothing
/// took out. Asked of the index itself, by name.
pub fn index_files_under(dir: &Path, names: &[String]) -> Result<Vec<String>, WorktreeError> {
    let mut found = Vec::new();
    for some in names.chunks(200) {
        let mut args: Vec<&str> = vec!["--literal-pathspecs", "ls-files", "--cached", "-z", "--"];
        args.extend(some.iter().map(|name| name.trim_end_matches('/')));
        let raw = run_git(dir, &args)?;
        found.extend(
            raw.split(|&b| b == 0)
                .filter(|path| !path.is_empty())
                .map(|path| String::from_utf8_lossy(path).into_owned()),
        );
    }
    found.sort();
    found.dedup();
    Ok(found)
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
