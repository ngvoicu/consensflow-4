//! `cf4 history`: a Chief's or a lead's conversations, the earlier ones (each ended by a Switch)
//! and the one it is in, told from the board's copy of each (`crate::said`: what the person typed
//! and what the agent said, kept when the harness's own record is gone), with what was written to
//! and by it on the board in the same while (which a record holds only as the board's pointer
//! line and the output of `cf4 inbox`). Only the record of a conversation the board kept, by the
//! harness's own name for it, is looked for; none of the person's harness settings is read. Its
//! reasoning is told where its harness wrote it readably, and its tool calls when they are asked
//! for (`--tools`); what a tool gave back, never. What looks like a credential's value is masked.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use cf_base::env::Env;
use cf_engine::history::{utc, Told};
use cf_harness::record::{RecordAt, RecordPlace};
use cf_harness::Harness;
use cf_ledger::{EarlierConversation, Message, Party, SaidConversation, SaidLine, Sayer};
use cf_proto::board::{message_label, task_label, HistoryItemKind, HistoryItemMeta, HistoryItemView};
use cf_proto::Withheld;

/// Default maximum structured items returned in one cursor page.
pub const DEFAULT_HISTORY_LIMIT: u32 = 120;
/// Hard ceiling on structured items per cursor page.
pub const MAX_HISTORY_LIMIT: u32 = 300;
/// Maximum serialized JSON byte budget for structured items per reply (keeps total frame well under 1 MiB, `#10`).
pub const MAX_HISTORY_FRAME_BYTES: usize = 512 * 1024;

/// The most files and folders looked at for one record.
const LOOK_MOST: usize = 50_000;
/// The most of a record read to find the model its conversation last ran on: its end.
pub(crate) const LAST_USED_MOST: u64 = 4 * 1024 * 1024;
/// The most of a board message told in a history.
const MESSAGE_MOST: usize = 600;
/// The most of a coordinator's reasoning told in a history (it is kept whole).
const REASONING_MOST: usize = 600;

/// Host environment wrapper for resolving harness record and settings folders without leaking
/// per-harness environment variable names into `cf-host` (`ARCH-13`).
pub struct Folders<'a> {
    pub home: PathBuf,
    env: &'a Env,
}

impl cf_harness::EnvLookup for Folders<'_> {
    fn path(&self, name: &str) -> Option<PathBuf> {
        self.env.path(name)
    }
}

impl<'a> Folders<'a> {
    pub fn of(env: &'a Env) -> Option<Self> {
        Some(Self { home: env.user_home()?, env })
    }

    pub fn host_env(&self) -> cf_harness::HostEnv<'_> {
        cf_harness::HostEnv::new(&self.home, self)
    }

    /// Where records are looked for, for the terminal whose launch folder is `launch_dir`
    /// where one is meant (a harness told where to write its record writes it beside it).
    pub fn place<'b>(&'b self, cwd: &'b Path, launch_dir: Option<&'b Path>) -> RecordPlace<'b> {
        RecordPlace { env: self.host_env(), cwd, launch_dir }
    }
}

/// The most decompressed bytes read from a `.zst` record before refusing it (guards against
/// decompression bombs while keeping Codex rollouts readable, `ARCH-15`).
const ZST_DECOMPRESS_MOST: u64 = 64 * 1024 * 1024;

/// Why [`find_under`] found no file.
#[derive(Debug, Clone, PartialEq, Eq)]
enum NotFound {
    /// Every folder was looked through: there is no such file.
    Absent(String),
    /// Whether there is one is not known: too many files to look through, or a folder or file
    /// that could not be looked at for a reason other than not being there (`A11-07`).
    Unsure(String),
}

impl std::fmt::Display for NotFound {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent(why) | Self::Unsure(why) => f.write_str(why),
        }
    }
}

impl From<NotFound> for String {
    fn from(why: NotFound) -> Self {
        why.to_string()
    }
}

/// Whether `path` is a file: `None` when that could not be told (an error other than its not
/// being there, such as a permission refused for a moment).
fn is_file(path: &Path) -> Option<bool> {
    match std::fs::metadata(path) {
        Ok(meta) => Some(meta.is_file()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(false),
        Err(_) => None,
    }
}

/// The one file under `dir`, at most `depth` folders down, whose path ends with `ends_with`
/// (preferring an uncompressed match, and falling back to `<ends_with>.zst` when present).
fn find_under(dir: &Path, depth: usize, ends_with: &str) -> Result<PathBuf, NotFound> {
    let mut looked = 0;
    let mut folders = vec![(dir.to_path_buf(), 0)];
    let mut compressed: Option<PathBuf> = None;
    let mut unsure = false;
    let zst_suffix = format!("{ends_with}.zst");
    while let Some((folder, down)) = folders.pop() {
        let entries = match std::fs::read_dir(&folder) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(_) => {
                unsure = true;
                continue;
            }
        };
        for entry in entries {
            let Ok(entry) = entry else {
                unsure = true;
                continue;
            };
            looked += 1;
            if looked > LOOK_MOST {
                return Err(NotFound::Unsure(format!(
                    "its record was not found: more than {LOOK_MOST} files under {}",
                    dir.display()
                )));
            }
            let path = entry.path();
            let shown = path.to_string_lossy().replace('\\', "/");
            if shown.ends_with(ends_with) {
                match is_file(&path) {
                    Some(true) => return Ok(path),
                    Some(false) => {}
                    None => unsure = true,
                }
            }
            if compressed.is_none() && shown.ends_with(&zst_suffix) {
                match is_file(&path) {
                    Some(true) => compressed = Some(path.clone()),
                    Some(false) => {}
                    None => unsure = true,
                }
            }
            if down < depth && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push((path, down + 1));
            }
        }
    }
    if let Some(path) = compressed {
        return Ok(path);
    }
    if unsure {
        return Err(NotFound::Unsure(format!("its record could not be looked for under {}", dir.display())));
    }
    Err(NotFound::Absent(format!("its record was not found under {}", dir.display())))
}

/// A record's text: all of it, or its last `most` bytes, with whether its front was left out.
/// Transparently decompresses `.zst` rollouts (Codex) via pure-Rust `ruzstd` (`ARCH-15`).
fn read_end(path: &Path, most: u64) -> Result<(String, bool), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("its record could not be read: {e}"))?;
    if path.extension().and_then(std::ffi::OsStr::to_str) == Some("zst") {
        return read_end_zst(file, most);
    }
    let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let cut = size > most;
    if cut {
        file.seek(SeekFrom::Start(size - most)).map_err(|e| format!("its record could not be read: {e}"))?;
    }
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes).map_err(|e| format!("its record could not be read: {e}"))?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), cut))
}

fn read_end_zst(file: std::fs::File, most: u64) -> Result<(String, bool), String> {
    let cap = usize::try_from(most).unwrap_or(usize::MAX);
    let mut decoder = ruzstd::decoding::StreamingDecoder::new(std::io::BufReader::new(file))
        .map_err(|e| format!("its compressed record could not be read: {e}"))?;
    let mut tail = std::collections::VecDeque::new();
    let mut buf = [0u8; 8192];
    let mut total: u64 = 0;
    loop {
        let n = decoder.read(&mut buf).map_err(|e| format!("its compressed record could not be read: {e}"))?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > ZST_DECOMPRESS_MOST {
            return Err("its compressed record is larger than the read limit".to_owned());
        }
        if cap == 0 {
            continue;
        }
        let slice = &buf[..n];
        if slice.len() >= cap {
            tail.clear();
            tail.extend(&slice[slice.len() - cap..]);
        } else {
            let overflow = (tail.len() + slice.len()).saturating_sub(cap);
            if overflow > 0 {
                tail.drain(..overflow);
            }
            tail.extend(slice);
        }
    }
    let bytes: Vec<u8> = tail.into_iter().collect();
    Ok((String::from_utf8_lossy(&bytes).into_owned(), total > most))
}

/// Why a record was not read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unread {
    /// The one file a harness keeps, whichever conversation it is in (Devin's export), is of
    /// another conversation now: the one asked for was left, and what was copied of it, as each
    /// of its turns ended, is all of it.
    OfAnother(String),
    /// Anything else, as it is to be said.
    Why(String),
}

impl std::fmt::Display for Unread {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OfAnother(of) => {
                write!(f, "its record there is now of another conversation ({of}): not read for this one")
            }
            Self::Why(why) => f.write_str(why),
        }
    }
}

impl From<String> for Unread {
    fn from(why: String) -> Self {
        Self::Why(why)
    }
}

/// Whether a harness's wire/session log (`session_log`) currently names conversation `name`
/// (covers single-file exporters like Devin during/after a mid-turn-1 stop before export runs).
fn log_names(harness: &dyn Harness, place: &RecordPlace<'_>, name: &str) -> bool {
    let Some(log) = place.launch_dir.and_then(|dir| harness.session_log(dir)) else {
        return false;
    };
    let Ok((text, _)) = read_end(&log, crate::said::COPY_MOST) else {
        return false;
    };
    harness.session_in_log(&text).is_some_and(|found| found == name)
}

/// Whether `harness` currently has a saved on-disk record for conversation `name` (rules T1–T5).
///
/// Returns `true` when `harness.record_at` returns `Err` (unknown layout — fall back to `TakeUp`),
/// when a folder scan hits `LOOK_MOST` or a disk error other than `NotFound` (inconclusive —
/// conservative fallback, `A11-07`), or when the record
/// file exists on disk (and for single-file exporters like Devin whose path does not vary with
/// `name`, matches `name` via `record_names` or `session_in_log`).
pub(crate) fn record_exists(harness: &dyn Harness, place: &RecordPlace<'_>, name: &str) -> bool {
    let Ok(at) = harness.record_at(place, name) else {
        return true;
    };
    let (path, single_file) = match at {
        RecordAt::File(path) => {
            match is_file(&path) {
                Some(true) => {}
                Some(false) => return log_names(harness, place, name),
                // Whether it is there is not known: it is not taken for gone.
                None => return true,
            }
            let probe = if name == "00000000-0000-0000-0000-000000000000" {
                "00000000-0000-0000-0000-000000000001"
            } else {
                "00000000-0000-0000-0000-000000000000"
            };
            let same_for_other = matches!(
                harness.record_at(place, probe),
                Ok(RecordAt::File(other)) if other == path
            );
            (path, same_for_other)
        }
        RecordAt::Under { dir, depth, path_ends_with } => match find_under(&dir, depth, &path_ends_with) {
            Ok(path) => (path, false),
            Err(NotFound::Unsure(_)) => return true,
            Err(NotFound::Absent(_)) => return false,
        },
    };
    if single_file {
        if let Ok((text, _)) = read_end(&path, crate::said::COPY_MOST) {
            if let Ok(Some(of)) = harness.record_names(&text) {
                return of == name || log_names(harness, place, name);
            }
        }
    }
    true
}

/// A harness's record of the conversation it calls `name`: its text (its last `most` bytes),
/// and whether its front was left out; or why none was read.
pub(crate) fn record_text(
    harness: &dyn Harness,
    place: &RecordPlace<'_>,
    name: &str,
    most: u64,
) -> Result<(String, bool), Unread> {
    // Where it was looked for, the home folder as `~`: what a history says goes to whoever reads
    // it, an agent's model too.
    let home = place.env.home.display().to_string();
    let tilde = |why: String| if home.len() > 1 { why.replace(&home, "~") } else { why };
    let path = match harness.record_at(place, name)? {
        RecordAt::File(path) => {
            if !path.is_file() {
                return Err(Unread::Why(tilde(format!("its record was not found: {}", path.display()))));
            }
            path
        }
        RecordAt::Under { dir, depth, path_ends_with } => {
            find_under(&dir, depth, &path_ends_with).map_err(|why| Unread::Why(tilde(why.into())))?
        }
    };
    let (text, cut) = read_end(&path, most).map_err(|why| Unread::Why(tilde(why)))?;
    // A record that says which conversation it is of (one file, whichever it is: Devin's
    // export) is read for that one only, and only whole.
    match harness.record_names(&text) {
        Err(why) => Err(Unread::Why(why)),
        Ok(Some(of)) if of != name => Err(Unread::OfAnother(of)),
        Ok(_) => Ok((text, cut)),
    }
}

/// What a terminal's harness calls the conversation it is in, where its record says it and
/// is found by the terminal's launch alone (Devin's export, whichever conversation it is of:
/// [`Named::FromItsRecord`](cf_harness::Named::FromItsRecord)); none where it does not, or
/// cannot be read whole now.
pub(crate) fn name_in_record(harness: &dyn Harness, place: &RecordPlace<'_>) -> Option<String> {
    let path = match harness.record_at(place, "").ok()? {
        RecordAt::File(path) => path,
        RecordAt::Under { .. } => return None,
    };
    let (text, _) = read_end(&path, crate::said::COPY_MOST).ok()?;
    let name = harness.record_names(&text).ok().flatten()?;
    // Its log, where it keeps one, names the session it is in now, from the moment it is in it:
    // a record of another is one not written again yet (Devin writes its export as a turn ends).
    match place.launch_dir.and_then(|launch_dir| name_in_log(harness, launch_dir)) {
        Some(in_log) if in_log != name => None,
        _ => Some(name),
    }
}

/// The most of a session log's end read for the session it names last: Devin names it in each
/// line of its own, and its longest line seen was 160 KB.
const LOG_END_MOST: u64 = 1024 * 1024;

/// What a terminal's harness calls the conversation it is in now, where the log it writes in
/// the terminal's launch folder `launch_dir` names it ([`Harness::session_log`]); none where it
/// writes none, or names none yet.
pub(crate) fn name_in_log(harness: &dyn Harness, launch_dir: &Path) -> Option<String> {
    let (text, _) = read_end(&harness.session_log(launch_dir)?, LOG_END_MOST).ok()?;
    harness.session_in_log(&text)
}

/// Reads at most the first line (bounded to `SESSION_META_MAX_BYTES`) of a rollout JSONL file.
const SESSION_META_MAX_BYTES: u64 = 64 * 1024;

fn read_first_line(path: &Path) -> Option<String> {
    use std::io::BufRead as _;
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file.take(SESSION_META_MAX_BYTES));
    let mut line = String::new();
    let n = reader.read_line(&mut line).ok()?;
    (n > 0).then_some(line)
}

fn same_folder(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| cf_base::paths::canonical(p).unwrap_or_else(|_| p.to_path_buf());
    let (na, nb) = (norm(a), norm(b));
    if cfg!(windows) {
        na.to_string_lossy().eq_ignore_ascii_case(&nb.to_string_lossy())
    } else {
        na == nb
    }
}

/// Fallback read-only Codex thread discovery for when a terminal still has no recorded thread ID
/// (e.g. closed mid-turn before `notify` fires, or user kept their own `notify` in `config.toml`).
///
/// Scans `sessions_dir` (up to `cf_harness::record::DEPTH` levels deep, bounded at `LOOK_MOST`
/// entries) for unclaimed root `rollout-YYYY-MM-DDTHH-MM-SS-<id>.jsonl` files whose `session_meta`
/// `cwd` matches `cwd` and whose creation/mtime is at or after `since_ms` (with a small clock
/// slack). Returns `Some(id)` **only** when **exactly one** candidate matches, refusing to guess
/// when two or more rollouts are ambiguous.
pub(crate) fn unclaimed_codex_thread(
    sessions_dir: &Path,
    cwd: &Path,
    since_ms: u64,
    known: &std::collections::HashSet<String>,
) -> Option<String> {
    if !sessions_dir.is_dir() {
        return None;
    }
    let slack_ms = since_ms.saturating_sub(5_000);
    let slack_i64 = i64::try_from(slack_ms).unwrap_or(i64::MAX);
    let mut looked = 0usize;
    let mut folders = vec![(sessions_dir.to_path_buf(), 0usize)];
    let mut found: Option<String> = None;
    while let Some((folder, down)) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            looked += 1;
            if looked > LOOK_MOST {
                return None;
            }
            let path = entry.path();
            if down < cf_harness::record::DEPTH && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push((path, down + 1));
                continue;
            }
            let Some(file_name) = path.file_name().and_then(std::ffi::OsStr::to_str) else {
                continue;
            };
            let Some(file_id) = cf_harness::codex::record::rollout_thread_id(file_name) else {
                continue;
            };
            if known.contains(file_id) {
                continue;
            }
            let modified_ms = entry
                .metadata()
                .ok()
                .and_then(|meta| meta.modified().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
            if modified_ms.is_some_and(|m| m < slack_ms) {
                continue;
            }
            let Some(first_line) = read_first_line(&path) else {
                continue;
            };
            let Some((meta_id, meta_cwd, meta_ts)) = cf_harness::codex::record::session_meta(&first_line) else {
                continue;
            };
            if meta_id != file_id || known.contains(&meta_id) {
                continue;
            }
            if meta_ts.is_some_and(|ts| ts < slack_i64) {
                continue;
            }
            if !same_folder(Path::new(&meta_cwd), cwd) {
                continue;
            }
            match &found {
                None => found = Some(meta_id),
                Some(prev) if prev == &meta_id => {}
                Some(_) => return None,
            }
        }
    }
    found
}

/// Reads up to `most` bytes from the beginning of `path` as lossy UTF-8.
fn read_head(path: &Path, most: u64) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Lists immediate child directories of `folder` whose names are exactly `digits` ASCII digits,
/// sorted lexicographically ascending (`YYYY`, `MM`, `DD`).
fn dated_dirs(folder: &Path, digits: usize) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut out: Vec<PathBuf> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter(|entry| {
            let name = entry.file_name();
            let text = name.to_string_lossy();
            text.len() == digits && text.bytes().all(|b| b.is_ascii_digit())
        })
        .map(|entry| entry.path())
        .collect();
    out.sort();
    out
}

/// Reads `pid=<n>` from a Muse `.session.lock` file when readable (on Windows, Muse locks the
/// file exclusively while running, so `open`/`read` returns `None`).
fn muse_lock_pid(lock: &Path) -> Option<u64> {
    let text = read_head(lock, 256)?;
    text.lines().find_map(|line| line.trim().strip_prefix("pid=")).and_then(|raw| raw.trim().parse().ok())
}

/// Locates the uncompressed `session.jsonl` file of Muse Code session `session_id` under
/// `sessions_dir/YYYY/MM/DD/<session_id>/session.jsonl`, or `None` if invalid or absent.
#[cfg_attr(not(windows), allow(dead_code, reason = "used by Windows Muse log-status fallback; tested everywhere"))]
pub(crate) fn muse_session_log(sessions_dir: &Path, session_id: &str) -> Option<PathBuf> {
    let valid_segment =
        !session_id.is_empty() && session_id != "." && session_id != ".." && !session_id.contains(['/', '\\', '\0']);
    if !valid_segment || !sessions_dir.is_dir() {
        return None;
    }
    let found = find_under(sessions_dir, 4, &format!("/{session_id}/session.jsonl")).ok()?;
    (found.extension().and_then(|ext| ext.to_str()) == Some("jsonl")).then_some(found)
}

/// Best-effort read-only session discovery for an unnamed Muse Code pane (especially on Windows,
/// where Muse Code does not receive a `-c hooks=` `SessionStart` hook).
///
/// Walks `sessions_dir/YYYY/MM/DD/<uuidv7>` folders begun at or after `since_ms` (with a 5 s
/// clock slack), never descending into `subagent/`. Excludes any ID already in `known`.
///
/// 1. If `pid` is known, prefers an exact PID match against `route_facts` in the first 64 KiB of
///    `session.jsonl` or a readable `.session.lock` (safe even with 5 parallel Muse instances).
/// 2. Otherwise, when `allow_unique_fallback` is true (no other live Muse pane on the host is
///    unnamed), returns `Some(id)` **only** when **exactly one** fresh unclaimed session folder
///    exists; returns `None` when ambiguous.
pub(crate) fn unclaimed_muse_session(
    sessions_dir: &Path,
    pid: Option<u32>,
    since_ms: u64,
    allow_unique_fallback: bool,
    known: &std::collections::HashSet<String>,
) -> Option<String> {
    const HEAD_BYTES: u64 = 64 * 1024;
    if !sessions_dir.is_dir() {
        return None;
    }
    let slack_ms = since_ms.saturating_sub(5_000);
    let mut looked = 0usize;
    let mut candidates: Vec<(String, PathBuf)> = Vec::new();
    for year in dated_dirs(sessions_dir, 4) {
        for month in dated_dirs(&year, 2) {
            for day in dated_dirs(&month, 2) {
                let Ok(entries) = std::fs::read_dir(&day) else { continue };
                for entry in entries.flatten() {
                    looked += 1;
                    if looked > LOOK_MOST {
                        return None;
                    }
                    if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                        continue;
                    }
                    let id = entry.file_name().to_string_lossy().into_owned();
                    if known.contains(&id) {
                        continue;
                    }
                    if cf_harness::muse::record::uuidv7_ms(&id).is_none_or(|ms| ms < slack_ms) {
                        continue;
                    }
                    let dir = entry.path();
                    if dir.join("session.jsonl").is_file() || dir.join(".session.lock").exists() {
                        candidates.push((id, dir));
                    }
                }
            }
        }
    }
    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    if let Some(target_pid) = pid.map(u64::from) {
        for (id, dir) in candidates.iter().rev() {
            let log_pid = read_head(&dir.join("session.jsonl"), HEAD_BYTES)
                .as_deref()
                .and_then(cf_harness::muse::record::route_facts_pid);
            let owner = log_pid.or_else(|| muse_lock_pid(&dir.join(".session.lock")));
            if owner == Some(target_pid) {
                return Some(id.clone());
            }
        }
    }
    if allow_unique_fallback && candidates.len() == 1 {
        return Some(candidates[0].0.clone());
    }
    None
}

/// One assembled entry: carries BOTH the structured UI view and the plain CLI/MCP text line
/// from a single unified pass (`A2-16`, `#29`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledEntry {
    pub view: HistoryItemView,
    pub plain: String,
}

/// One conversation section assembled once for both structured UI cursor paging and plain CLI/MCP paging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledSection {
    pub heading: HistoryItemView,
    pub heading_text: String,
    pub entries: Vec<AssembledEntry>,
}

/// Parses a call-only tool line (already credential-masked) into tool name + call arguments detail.
/// Never carries tool outputs, statuses, or diffs (`#11`).
fn parse_tool_meta(masked_text: &str) -> HistoryItemMeta {
    let trimmed = masked_text.trim();
    let split_at = trimmed.find(|c: char| c.is_whitespace() || c == '(' || c == ':');
    let (tool, detail) = match split_at {
        Some(idx) => {
            let head = trimmed[..idx].trim();
            let rest = trimmed[idx..].trim_start_matches([':', ' ']).trim();
            (head, (!rest.is_empty()).then(|| rest.to_owned()))
        }
        None => (trimmed, None),
    };
    HistoryItemMeta { tool: (!tool.is_empty()).then(|| tool.to_owned()), detail, ..Default::default() }
}

/// One line, assembled once into both structured `HistoryItemView` and plain text (masked when kept
/// and again here for lines kept by an earlier build); `None` for a tool call not asked for, or
/// reasoning its harness kept unreadable.
fn assemble_said_line(
    who: &str,
    conv_tag: &str,
    idx: usize,
    task_label_opt: Option<&str>,
    line: &SaidLine,
    tools: bool,
) -> Option<AssembledEntry> {
    let agent = who.strip_prefix("the ").map_or_else(|| who.to_owned(), |rest| format!("The {rest}"));
    let masked = cf_harness::models::masked(line.text.trim());
    let id = if line.id > 0 { format!("s-{}", line.id) } else { format!("s-{conv_tag}-{idx}") };
    let task_id = task_label_opt.map(str::to_owned);
    let (kind, plain_label, plain_text, meta) = match line.who {
        Sayer::Person => (
            HistoryItemKind::Prompt,
            "The person".to_owned(),
            masked.clone(),
            HistoryItemMeta { from: Some("the user".to_owned()), task_id, ..Default::default() },
        ),
        Sayer::Agent => (
            HistoryItemKind::Text,
            agent.clone(),
            masked.clone(),
            HistoryItemMeta { from: Some(who.to_owned()), task_id, ..Default::default() },
        ),
        Sayer::Summary => (
            HistoryItemKind::Compaction,
            "A summary its harness wrote".to_owned(),
            masked.clone(),
            HistoryItemMeta { task_id, ..Default::default() },
        ),
        Sayer::Tool if tools => {
            let mut m = parse_tool_meta(&masked);
            m.task_id = task_id;
            (HistoryItemKind::Tool, format!("{agent}'s tool call"), masked.clone(), m)
        }
        Sayer::Reasoning if !masked.is_empty() => {
            let mut held: String = masked.chars().take(REASONING_MOST).collect();
            if masked.chars().count() > REASONING_MOST {
                held.push_str(" …");
            }
            (
                HistoryItemKind::Thinking,
                format!("{agent}'s reasoning"),
                held,
                HistoryItemMeta { from: Some(who.to_owned()), task_id, ..Default::default() },
            )
        }
        Sayer::Tool | Sayer::Reasoning => return None,
    };
    let meta = (meta != HistoryItemMeta::default()).then_some(meta);
    let view = HistoryItemView { id, kind, text: masked, at_ms: line.at_ms, meta };
    let plain = format!("{plain_label}: {plain_text}");
    Some(AssembledEntry { view, plain })
}

/// An active conversation a member is in now, as its history heads it.
pub struct Current<'a> {
    pub harness: &'a str,
    /// The harness's own name for it; none until the harness named it.
    pub name: Option<&'a str>,
    pub model: Option<&'a str>,
    pub effort: Option<&'a str>,
    pub began_at_ms: Option<u64>,
    /// Active task id for a worker task conversation (`None` for coordinator conversations).
    pub task_id: Option<i64>,
}

/// A message on the board to or from the member, assembled once into both structured view and plain text.
fn assemble_board_message(member_id: i64, message: &Message, name_of: &dyn Fn(Party) -> String) -> AssembledEntry {
    let (from, to) = (name_of(message.from), name_of(message.to));
    let task_lbl = message.task_id.map(task_label);
    let about = task_lbl.as_ref().map(|t| format!(" on {t}")).unwrap_or_default();
    let msg_lbl = message_label(message.id);
    let mut body_short: String = message.body.chars().take(MESSAGE_MOST).collect();
    if message.body.chars().count() > MESSAGE_MOST {
        body_short.push_str(" …");
    }
    let to_it = message.to == Party::Member(member_id);
    let way = if to_it { format!("from {from}") } else { format!("to {to}") };
    let head = format!("On the board, {msg_lbl} {way}{about}");
    let masked_full = cf_harness::models::masked(message.body.trim());
    let masked_short = cf_harness::models::masked(&body_short);
    let (plain, kind, view_text) = if message.withheld == Some(Withheld::Declined) && to_it {
        let s = format!("{head}: the user declined it, and it was never brought");
        (s.clone(), HistoryItemKind::Notice, s)
    } else if message.withheld == Some(Withheld::Pending) && to_it {
        let s = format!("{head}: awaiting the user's approval (not delivered yet)");
        (s.clone(), HistoryItemKind::Notice, s)
    } else {
        let note = match message.withheld {
            Some(Withheld::Declined) => " (the user declined it: never brought)",
            Some(Withheld::Pending) => " (awaiting the user's approval: not delivered yet)",
            Some(Withheld::Replaced) => " (a later Switch replaced this hand-over before it was read: never brought)",
            None => "",
        };
        let plain = format!("{head}{note}: {masked_short}");
        let kind = if message.withheld.is_some() {
            HistoryItemKind::Notice
        } else if to_it {
            HistoryItemKind::Prompt
        } else {
            HistoryItemKind::Notice
        };
        let view_text = if note.is_empty() { masked_full } else { format!("{masked_full}{note}") };
        (plain, kind, view_text)
    };
    let meta = Some(HistoryItemMeta {
        message_id: Some(msg_lbl),
        task_id: task_lbl,
        from: Some(from),
        to: Some(to),
        ..Default::default()
    });
    let view = HistoryItemView {
        id: format!("m-{}", message.id),
        kind,
        text: view_text,
        at_ms: Some(message.created_at_ms),
        meta,
    };
    AssembledEntry { view, plain }
}

struct SectionSpec<'a> {
    conv_tag: String,
    title_line: String,
    runs_on_label: String,
    task_id: Option<i64>,
    harness: &'a str,
    name: Option<&'a str>,
    began_at_ms: Option<u64>,
    ended_at_ms: Option<u64>,
    heading_at_ms: Option<u64>,
    board_since: u64,
    board_until: u64,
}

/// Unified history assembler (`A2-16`, `#29`): builds chronological (oldest-first) sections once
/// for both structured cursor-paginated UI history and plain-text CLI/MCP pages. Supports both
/// coordinators and task-taking workers (using archived + active task conversations). When
/// multiple tasks share one harness session via `--after`, each `said` line is partitioned to its
/// own task window so replies never duplicate across task headings.
#[allow(clippy::too_many_arguments, reason = "what a history is assembled from, each from its own place")]
pub fn assemble(
    who: &str,
    member_id: i64,
    earlier: &[EarlierConversation],
    currents: &[Current<'_>],
    said: &[SaidConversation],
    messages: &[Message],
    name_of: &dyn Fn(Party) -> String,
    tools: bool,
) -> Vec<AssembledSection> {
    // `earlier` arrives newest-first (`ended_at_ms DESC, id DESC`); reverse before stable-sorting
    // by `ended_at_ms` so same-millisecond archives stay chronological (`id ASC`, e.g. T-1 before T-2).
    let mut oldest_first: Vec<&EarlierConversation> = earlier.iter().rev().collect();
    oldest_first.sort_by_key(|one| one.ended_at_ms);
    let mut since = 0u64;
    let mut section_seq = 0usize;
    let mut specs: Vec<SectionSpec<'_>> = Vec::with_capacity(oldest_first.len() + currents.len());

    for one in oldest_first {
        section_seq += 1;
        let on = runs_on(&one.harness, one.model.as_deref(), one.effort.as_deref());
        let when = match one.began_at_ms {
            Some(began) => format!("{} to {}", utc(began), utc(one.ended_at_ms)),
            None => format!("ended {}", utc(one.ended_at_ms)),
        };
        let cut = if one.cut { "; its last turn was cut off" } else { "" };
        let task_part = one.task_id.map(|t| format!(" ({})", task_label(t))).unwrap_or_default();
        let title_line = format!("── {who}{task_part} on {on}, {when}{cut} ──");
        let conv_tag = format!("e-{}-{section_seq}", one.ended_at_ms);
        specs.push(SectionSpec {
            conv_tag,
            title_line,
            runs_on_label: on,
            task_id: one.task_id,
            harness: &one.harness,
            name: one.name.as_deref(),
            began_at_ms: one.began_at_ms,
            ended_at_ms: Some(one.ended_at_ms),
            heading_at_ms: one.began_at_ms.or(Some(one.ended_at_ms)),
            board_since: since,
            board_until: one.ended_at_ms,
        });
        since = one.ended_at_ms;
    }

    if !currents.is_empty() {
        let last_idx = currents.len() - 1;
        for (i, now) in currents.iter().enumerate() {
            let on = runs_on(now.harness, now.model, now.effort);
            let when = now.began_at_ms.map(|began| format!(", since {}", utc(began))).unwrap_or_default();
            let task_part = now.task_id.map(|t| format!(" ({})", task_label(t))).unwrap_or_default();
            let title_line = format!("── {who}{task_part} on {on}, now{when} ──");
            let conv_tag = match now.task_id {
                Some(t) => format!("c-t{t}"),
                None => format!("c-{i}"),
            };
            let (board_since, board_until) = if i == last_idx { (since, u64::MAX) } else { (since, since) };
            specs.push(SectionSpec {
                conv_tag,
                title_line,
                runs_on_label: on,
                task_id: now.task_id,
                harness: now.harness,
                name: now.name,
                began_at_ms: now.began_at_ms,
                ended_at_ms: None,
                heading_at_ms: now.began_at_ms,
                board_since,
                board_until,
            });
        }
    }

    // Partition `said` lines across sections sharing the same `(harness, conversation)` (e.g.
    // continued tasks via `--after`) so each reply appears ONCE under its own task heading.
    let mut conv_groups: std::collections::HashMap<(&str, &str), Vec<usize>> = std::collections::HashMap::new();
    for (idx, spec) in specs.iter().enumerate() {
        if let Some(name) = spec.name {
            conv_groups.entry((spec.harness, name)).or_default().push(idx);
        }
    }
    let mut section_lines: Vec<Option<(&SaidConversation, Vec<&SaidLine>, bool)>> = vec![None; specs.len()];
    for ((harness, name), indices) in conv_groups {
        let Some(copied) = said.iter().find(|one| one.harness == harness && one.conversation == name) else {
            continue;
        };
        if indices.len() == 1 {
            let idx = indices[0];
            section_lines[idx] = Some((copied, copied.lines.iter().collect(), true));
            continue;
        }
        let mut splits: Vec<(u64, u64)> = Vec::with_capacity(indices.len() - 1);
        for pair in indices.windows(2) {
            let prev_end = specs[pair[0]].ended_at_ms.unwrap_or(u64::MAX);
            let next_began = specs[pair[1]].began_at_ms;
            let split_ms = match next_began {
                Some(began) if began > prev_end => began,
                _ => prev_end.saturating_add(1),
            };
            // Some harnesses (e.g. Devin) store whole-second timestamps (`...T13:59:11Z` -> `at % 1000 == 0`).
            // If `split_ms` is mid-second and its floor-second is still strictly after `prev_end`, use
            // that floor-second for whole-second lines so a resumed task's reply is not pulled back into
            // the earlier task.
            let floor_sec = split_ms - (split_ms % 1000);
            let split_sec = if floor_sec > prev_end { floor_sec } else { split_ms };
            splits.push((split_ms, split_sec));
        }
        let mut buckets: Vec<Vec<&SaidLine>> = vec![Vec::new(); indices.len()];
        let mut last_bucket = 0usize;
        for line in &copied.lines {
            let bucket = match line.at_ms {
                Some(at) => {
                    let whole_sec = at > 0 && at % 1000 == 0;
                    let b = splits
                        .iter()
                        .position(|&(split_ms, split_sec)| at < if whole_sec { split_sec } else { split_ms })
                        .unwrap_or(indices.len() - 1);
                    last_bucket = b;
                    b
                }
                None => last_bucket,
            };
            buckets[bucket].push(line);
        }
        let last_pos = indices.len() - 1;
        for (pos, (sec_idx, lines)) in indices.into_iter().zip(buckets).enumerate() {
            section_lines[sec_idx] = Some((copied, lines, pos == last_pos));
        }
    }

    // Track task IDs owned by dedicated sections so task-scoped board messages attach to their
    // own task section even when queued while an earlier task was active.
    let mut task_owner_section: std::collections::HashMap<i64, usize> = std::collections::HashMap::new();
    for (idx, spec) in specs.iter().enumerate() {
        if let Some(tid) = spec.task_id {
            // If the same task ever appears more than once (e.g. failover + active), latest wins.
            task_owner_section.insert(tid, idx);
        }
    }

    let mut sections = Vec::with_capacity(specs.len() + 1);
    for (sec_idx, spec) in specs.iter().enumerate() {
        let task_lbl = spec.task_id.map(task_label);
        let mut board: Vec<(u64, AssembledEntry)> = messages
            .iter()
            .filter(|message| {
                if !(message.to == Party::Member(member_id) || message.from == Party::Member(member_id)) {
                    return false;
                }
                if let Some(owner) = message.task_id.and_then(|tid| task_owner_section.get(&tid).copied()) {
                    owner == sec_idx
                } else {
                    message.created_at_ms >= spec.board_since && message.created_at_ms < spec.board_until
                }
            })
            .map(|message| (message.created_at_ms, assemble_board_message(member_id, message, name_of)))
            .collect();

        let mut heading_text = spec.title_line.clone();
        let mut entries: Vec<(Option<u64>, AssembledEntry)> = Vec::new();
        match (spec.name, section_lines[sec_idx].as_ref()) {
            (None, _) => heading_text.push_str(
                "\n(nothing of what was said in it is told: its harness had not named it: no record of it can be looked for)",
            ),
            (Some(_), None) => heading_text.push_str("\n(nothing of what was said in it was copied from its record)"),
            (Some(_), Some((copied, lines, is_last_of_conv))) => {
                if *is_last_of_conv || lines.is_empty() {
                    match (&copied.missing, lines.is_empty()) {
                        (Some(why), true) => {
                            heading_text.push_str(&format!("\n(nothing of what was said in it is told: {why})"))
                        }
                        (Some(why), false) => heading_text.push_str(&format!(
                            "\n(when it was last copied, {why}: what is told is what was copied of it before)"
                        )),
                        (None, _) => {}
                    }
                }
                let not_told = if tools { 0 } else { lines.iter().filter(|line| line.who == Sayer::Tool).count() };
                match not_told {
                    0 => {}
                    1 => {
                        heading_text.push_str("\n(1 tool call of its is not told here: the history with tools included tells it)")
                    }
                    n => heading_text.push_str(&format!(
                        "\n({n} tool calls of its are not told here: the history with tools included tells them)"
                    )),
                }
                if lines.iter().any(|line| line.who == Sayer::Reasoning && line.text.trim().is_empty()) {
                    heading_text.push_str("\n(its reasoning is not told where its harness kept it unreadable)");
                }
                entries = lines
                    .iter()
                    .enumerate()
                    .filter_map(|(idx, line)| {
                        assemble_said_line(who, &spec.conv_tag, idx, task_lbl.as_deref(), line, tools)
                            .map(|assembled| (line.at_ms, assembled))
                    })
                    .collect();
            }
        }
        board.sort_by_key(|(at, _)| *at);
        let mut board = board.into_iter().peekable();
        let mut merged = Vec::new();
        if entries.iter().all(|(at, _)| at.is_some()) {
            for (at, entry) in entries {
                while let Some((_, message)) = board.next_if(|(written, _)| Some(*written) < at) {
                    merged.push(message);
                }
                merged.push(entry);
            }
        } else {
            merged.extend(entries.into_iter().map(|(_, entry)| entry));
        }
        merged.extend(board.map(|(_, message)| message));

        let heading = HistoryItemView {
            id: format!("h-{}", spec.conv_tag),
            kind: HistoryItemKind::Notice,
            text: spec.title_line.clone(),
            at_ms: spec.heading_at_ms,
            meta: Some(HistoryItemMeta {
                task_id: task_lbl,
                runs_on: Some(spec.runs_on_label.clone()),
                ..Default::default()
            }),
        };
        sections.push(AssembledSection { heading, heading_text, entries: merged });
    }

    if currents.is_empty() {
        // Worker with no active conversation: still surface any board messages not owned by an
        // archived task section.
        let remaining_msgs: Vec<AssembledEntry> = messages
            .iter()
            .filter(|m| {
                (m.to == Party::Member(member_id) || m.from == Party::Member(member_id))
                    && m.task_id.is_none_or(|tid| !task_owner_section.contains_key(&tid))
                    && m.created_at_ms >= since
            })
            .map(|m| assemble_board_message(member_id, m, name_of))
            .collect();
        if !remaining_msgs.is_empty() {
            let heading_text = format!("── {who} on the board ──");
            sections.push(AssembledSection {
                heading: HistoryItemView {
                    id: "h-board".to_owned(),
                    kind: HistoryItemKind::Notice,
                    text: heading_text.clone(),
                    at_ms: remaining_msgs.first().and_then(|e| e.view.at_ms),
                    meta: None,
                },
                heading_text,
                entries: remaining_msgs,
            });
        }
    }

    sections
}

/// Converts assembled sections into plain-text [`Told`] records for CLI/MCP pagination.
pub fn sections_to_told(sections: &[AssembledSection]) -> Vec<Told> {
    sections
        .iter()
        .map(|section| Told {
            heading: section.heading_text.clone(),
            entries: section.entries.iter().map(|entry| entry.plain.clone()).collect(),
        })
        .collect()
}

/// Cursor-paginated structured slice of assembled history sections (`A2-16`, `#10`):
/// returns `(items_oldest_first, earlier_cursor)` strictly bounded by both `limit` and `max_bytes`.
pub fn slice_items(
    sections: &[AssembledSection],
    find: Option<&str>,
    before: Option<&str>,
    limit: Option<u32>,
    max_bytes: usize,
) -> (Vec<HistoryItemView>, Option<String>) {
    let wanted = find.map(str::trim).filter(|s| !s.is_empty()).map(str::to_lowercase);
    let mut flat: Vec<HistoryItemView> = Vec::new();
    for section in sections {
        match &wanted {
            None => {
                flat.push(section.heading.clone());
                flat.extend(section.entries.iter().map(|e| e.view.clone()));
            }
            Some(needle) => {
                let matched: Vec<HistoryItemView> = section
                    .entries
                    .iter()
                    .filter(|e| {
                        e.view.text.to_lowercase().contains(needle)
                            || e.view.meta.as_ref().is_some_and(|m| {
                                m.tool.as_deref().is_some_and(|t| t.to_lowercase().contains(needle))
                                    || m.detail.as_deref().is_some_and(|d| d.to_lowercase().contains(needle))
                            })
                    })
                    .map(|e| e.view.clone())
                    .collect();
                if !matched.is_empty() {
                    flat.push(section.heading.clone());
                    flat.extend(matched);
                }
            }
        }
    }
    let end = match before {
        Some(cursor) => match flat.iter().position(|item| item.id == cursor) {
            Some(pos) => pos,
            None => return (Vec::new(), None),
        },
        None => flat.len(),
    };
    let cap = limit.unwrap_or(DEFAULT_HISTORY_LIMIT).clamp(1, MAX_HISTORY_LIMIT) as usize;
    let mut picked: Vec<HistoryItemView> = Vec::new();
    let mut used_bytes: usize = 0;
    let mut start = end;
    for item in flat[..end].iter().rev() {
        if picked.len() >= cap {
            break;
        }
        let est = serde_json::to_string(item).map(|s| s.len() + 2).unwrap_or(item.text.len() + 128);
        if !picked.is_empty() && used_bytes + est > max_bytes {
            break;
        }
        used_bytes += est;
        picked.push(item.clone());
        start -= 1;
    }
    picked.reverse();
    let earlier = (start > 0).then(|| picked.first().map(|item| item.id.clone())).flatten();
    (picked, earlier)
}

/// A member's conversations, oldest first, as `cf4 history` tells them (derived directly from
/// [`assemble`] so CLI/MCP and UI share one unified source of truth).
#[allow(clippy::too_many_arguments, reason = "what a history is told from, each from its own place")]
pub fn told(
    who: &str,
    member_id: i64,
    earlier: &[EarlierConversation],
    current: Option<&Current<'_>>,
    said: &[SaidConversation],
    messages: &[Message],
    name_of: &dyn Fn(Party) -> String,
    tools: bool,
) -> Vec<Told> {
    let currents: Vec<Current<'_>> = current
        .map(|c| Current {
            harness: c.harness,
            name: c.name,
            model: c.model,
            effort: c.effort,
            began_at_ms: c.began_at_ms,
            task_id: c.task_id,
        })
        .into_iter()
        .collect();
    let sections = assemble(who, member_id, earlier, &currents, said, messages, name_of, tools);
    sections_to_told(&sections)
}

/// What a conversation ran on, as a heading says it.
fn runs_on(harness: &str, model: Option<&str>, effort: Option<&str>) -> String {
    match (model, effort) {
        (Some(model), Some(effort)) => format!("{harness} ({model} · {effort})"),
        (Some(model), None) => format!("{harness} ({model})"),
        _ => harness.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn earlier(harness: &str, name: Option<&str>, ended_at_ms: u64) -> EarlierConversation {
        EarlierConversation {
            harness: harness.to_owned(),
            name: name.map(str::to_owned),
            model: None,
            effort: None,
            began_at_ms: None,
            ended_at_ms,
            cut: false,
            task_id: None,
        }
    }

    fn copied(harness: &str, name: &str, lines: &[(Sayer, &str)], missing: Option<&str>) -> SaidConversation {
        SaidConversation {
            harness: harness.to_owned(),
            conversation: name.to_owned(),
            lines: lines
                .iter()
                .enumerate()
                .map(|(i, (who, text))| SaidLine {
                    id: (i + 1) as i64,
                    who: *who,
                    text: (*text).to_owned(),
                    at_ms: Some(1),
                })
                .collect(),
            copied_at_ms: Some(1),
            missing: missing.map(str::to_owned),
        }
    }

    /// Each conversation says what of it is told and why not the rest: one its harness never
    /// named, one with no reader, one whose record went after it was copied, one never copied;
    /// the conversation it is in is told last, from its copy.
    #[test]
    fn each_conversation_says_exactly_what_of_it_is_missing_and_why() {
        let earlier = [
            earlier("pi", None, 10),
            earlier("devin", Some("d-1"), 20),
            earlier("claude", Some("c-1"), 30),
            earlier("codex", Some("x-1"), 40),
        ];
        let said = [
            copied("devin", "d-1", &[], Some("Devin keeps what was said in a database of its own")),
            copied(
                "claude",
                "c-1",
                &[(Sayer::Person, "Call it quill.")],
                Some("its record was not found under /h/.claude/projects"),
            ),
            copied("pi", "p-2", &[(Sayer::Person, "Ship it."), (Sayer::Agent, "Shipping.")], None),
        ];
        let now = Current {
            harness: "pi",
            name: Some("p-2"),
            model: Some("m"),
            effort: None,
            began_at_ms: Some(40),
            task_id: None,
        };
        let told = told("lead1", 7, &earlier, Some(&now), &said, &[], &|_| String::new(), false);
        let headings: Vec<&str> =
            told.iter().map(|one| one.heading.split_once('\n').map_or("", |(_, why)| why)).collect();
        assert_eq!(
            headings,
            [
                "(nothing of what was said in it is told: its harness had not named it: no record of it can be looked for)",
                "(nothing of what was said in it is told: Devin keeps what was said in a database of its own)",
                "(when it was last copied, its record was not found under /h/.claude/projects: what is told is what was copied of it before)",
                "(nothing of what was said in it was copied from its record)",
                "",
            ]
        );
        assert_eq!(told[2].entries, ["The person: Call it quill."]);
        assert!(told[4].heading.starts_with("── lead1 on pi (m), now, since "), "{}", told[4].heading);
        assert_eq!(told[4].entries, ["The person: Ship it.", "lead1: Shipping."]);
    }

    fn line(who: Sayer, text: &str, at_ms: u64) -> SaidLine {
        SaidLine { id: at_ms as i64, who, text: text.to_owned(), at_ms: Some(at_ms) }
    }

    fn now_on_pi() -> Current<'static> {
        Current { harness: "pi", name: Some("p-2"), model: None, effort: None, began_at_ms: None, task_id: None }
    }

    /// Its tool calls are told only when they are asked for, and otherwise how many were not;
    /// its reasoning is told where its harness wrote it readably, held short, and once in the
    /// heading where it did not.
    #[test]
    fn tool_calls_are_told_when_asked_for_and_unreadable_reasoning_is_said_once() {
        let thought = format!("Read them first. {}", "Then think on. ".repeat(60));
        let said = [copied(
            "pi",
            "p-2",
            &[
                (Sayer::Person, "Read the notes."),
                (Sayer::Reasoning, ""),
                (Sayer::Reasoning, &thought),
                (Sayer::Tool, "read path: notes.txt"),
                (Sayer::Tool, "bash command: ls"),
                (Sayer::Agent, "Read."),
            ],
            None,
        )];
        let tell = |tools: bool| told("the Chief", 7, &[], Some(&now_on_pi()), &said, &[], &|_| String::new(), tools);
        let quiet = tell(false);
        let notes: Vec<&str> = quiet[0].heading.lines().skip(1).collect();
        assert_eq!(
            notes,
            [
                "(2 tool calls of its are not told here: the history with tools included tells them)",
                "(its reasoning is not told where its harness kept it unreadable)",
            ]
        );
        assert_eq!(quiet[0].entries.len(), 3);
        assert_eq!(quiet[0].entries[0], "The person: Read the notes.");
        let reasoning = &quiet[0].entries[1];
        assert!(reasoning.starts_with("The Chief's reasoning: Read them first. Then think on."), "{reasoning}");
        assert_eq!(reasoning.chars().count(), "The Chief's reasoning: ".len() + REASONING_MOST + " …".chars().count());
        assert_eq!(quiet[0].entries[2], "The Chief: Read.");
        let all = tell(true);
        assert_eq!(all[0].heading.lines().skip(1).collect::<Vec<_>>(), [notes[1]]);
        assert_eq!(
            all[0].entries[2..],
            [
                "The Chief's tool call: read path: notes.txt",
                "The Chief's tool call: bash command: ls",
                "The Chief: Read."
            ]
        );
        // One tool call is said as one.
        let one = [copied("pi", "p-2", &[(Sayer::Tool, "ls"), (Sayer::Agent, "Done.")], None)];
        let told = told("lead1", 7, &[], Some(&now_on_pi()), &one, &[], &|_| String::new(), false);
        assert_eq!(
            told[0].heading.lines().nth(1),
            Some("(1 tool call of its is not told here: the history with tools included tells it)")
        );
    }

    /// What was copied is told in the order its record has it, whatever its lines' times (a
    /// message's words are timed by their latest line); what was written on the board goes in
    /// by time among them.
    #[test]
    fn what_was_copied_keeps_its_order_and_the_boards_messages_go_in_among_it_by_time() {
        let said = [SaidConversation {
            harness: "pi".to_owned(),
            conversation: "p-2".to_owned(),
            lines: vec![
                line(Sayer::Agent, "Reading.", 3_000),
                line(Sayer::Tool, "read path: a", 2_000),
                line(Sayer::Tool, "read path: b", 3_000),
            ],
            copied_at_ms: Some(1),
            missing: None,
        }];
        let message = |id: i64, at: u64| Message {
            id,
            project_id: 1,
            to: Party::Member(7),
            from: Party::Person,
            task_id: None,
            kind: cf_proto::MessageKind::Note,
            body: format!("note {id}"),
            reply_to: None,
            created_at_ms: at,
            read_at_ms: None,
            said_unreached: false,
            withheld: None,
        };
        let messages = [message(1, 500), message(2, 4_000)];
        let told = told("lead1", 7, &[], Some(&now_on_pi()), &said, &messages, &|_| "the person".to_owned(), true);
        let firsts: Vec<&str> =
            told[0].entries.iter().map(|entry| entry.split(':').next().unwrap_or_default()).collect();
        assert_eq!(
            told[0]
                .entries
                .iter()
                .map(String::as_str)
                .filter(|entry| !entry.starts_with("On the board"))
                .collect::<Vec<_>>(),
            ["lead1: Reading.", "lead1's tool call: read path: a", "lead1's tool call: read path: b"]
        );
        assert_eq!(firsts.first().copied(), Some("On the board, m-1 from the person"));
        assert_eq!(firsts.last().copied(), Some("On the board, m-2 from the person"));
    }

    /// Builds a valid RFC 8878 single-raw-block Zstandard frame for `payload` without needing an
    /// external compressor in unit tests.
    fn zst_raw_frame(payload: &[u8]) -> Vec<u8> {
        let mut frame = Vec::with_capacity(9 + payload.len());
        // Zstandard magic number (little-endian 0xFD2FB528).
        frame.extend_from_slice(&[0x28, 0xB5, 0x2F, 0xFD]);
        // Frame Header Descriptor: Single_Segment_Flag=1 (0x20), FCS_Field_Size=0 (1-byte FCS for <=255 bytes).
        assert!(payload.len() <= 255);
        frame.push(0x20);
        frame.push(payload.len() as u8);
        // Block Header (3 bytes LE): Last_Block=1, Block_Type=0 (Raw_Block), Block_Size=payload.len().
        let header: u32 = ((payload.len() as u32) << 3) | 1;
        frame.extend_from_slice(&header.to_le_bytes()[..3]);
        frame.extend_from_slice(payload);
        frame
    }

    #[test]
    fn a_record_is_found_under_its_folder_by_its_exact_name_and_compressed_zst_is_decompressed() {
        let tmp = tempfile::tempdir().unwrap();
        let day = tmp.path().join("2026/12/02");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-1-abc.jsonl"), "{}").unwrap();
        std::fs::write(day.join("rollout-1-abcd.jsonl"), "{}").unwrap();
        let line = br#"{"type":"event_msg","payload":{"type":"agent_message","message":"from zst"}}"#;
        std::fs::write(day.join("rollout-2-old.jsonl.zst"), zst_raw_frame(line)).unwrap();
        assert_eq!(find_under(tmp.path(), 3, "-abc.jsonl").unwrap(), day.join("rollout-1-abc.jsonl"));
        let zst_path = find_under(tmp.path(), 3, "-old.jsonl").unwrap();
        assert_eq!(zst_path, day.join("rollout-2-old.jsonl.zst"));
        let (text, cut) = read_end(&zst_path, 4096).unwrap();
        assert!(!cut);
        assert_eq!(text, std::str::from_utf8(line).unwrap());
        let (tail, cut) = read_end(&zst_path, 16).unwrap();
        assert!(cut);
        assert_eq!(tail, r#"ge":"from zst"}}"#);
        assert!(matches!(
            find_under(tmp.path(), 2, "-abc.jsonl").unwrap_err(),
            NotFound::Absent(why) if why.starts_with("its record was not found under")
        ));
    }

    /// A folder that could not be read for a reason other than its not being there (a
    /// permission refused, for a moment) says nothing of whether the record is in it: the
    /// record is not taken for gone (`A11-07`).
    #[cfg(unix)]
    #[test]
    fn a_folder_that_could_not_be_read_leaves_it_unsure_whether_the_record_is_there() {
        use std::os::unix::fs::PermissionsExt as _;
        let tmp = tempfile::tempdir().unwrap();
        let day = tmp.path().join("2026");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-1-abc.jsonl"), "{}").unwrap();
        std::fs::set_permissions(&day, std::fs::Permissions::from_mode(0o000)).unwrap();
        let readable = std::fs::read_dir(&day).is_ok();
        let found = find_under(tmp.path(), 3, "-abc.jsonl");
        std::fs::set_permissions(&day, std::fs::Permissions::from_mode(0o755)).unwrap();
        if readable {
            // Run as a user every folder is open to (root): nothing to show here.
            return;
        }
        assert!(matches!(found, Err(NotFound::Unsure(_))), "{found:?}");
        assert!(matches!(find_under(&tmp.path().join("gone"), 3, "-abc.jsonl"), Err(NotFound::Absent(_))));
    }

    /// Why a record was not read names where it was looked for, the home folder as `~`: what a
    /// history says goes to whoever reads it, an agent's model too.
    #[test]
    fn a_record_not_found_is_said_with_the_home_folder_as_a_tilde() {
        let tmp = tempfile::tempdir().unwrap();
        let place = RecordPlace { env: cf_harness::HostEnv::empty(tmp.path()), cwd: tmp.path(), launch_dir: None };
        let pi = cf_harness::all().into_iter().find(|harness| harness.id() == "pi").unwrap();
        let why = record_text(pi.as_ref(), &place, "abc", 100).unwrap_err().to_string();
        let looked = tmp.path().join(".pi").join("agent").join("sessions").display().to_string();
        assert_eq!(
            why,
            format!("its record was not found under ~{}", &looked[tmp.path().display().to_string().len()..])
        );
    }

    /// Devin's record is one file beside the terminal's launch folder, whichever conversation it
    /// is of: one of another conversation is not read for this one, and one that cannot be read
    /// whole (half written, or its end only) is not read at all. Its own conversation's is; and
    /// its name is read from it, by the launch alone.
    #[test]
    fn a_record_that_names_its_conversation_is_read_only_for_that_one_and_only_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let launch = tmp.path().join("launches/demo/lead1");
        let place =
            RecordPlace { env: cf_harness::HostEnv::empty(tmp.path()), cwd: tmp.path(), launch_dir: Some(&launch) };
        let devin = cf_harness::all().into_iter().find(|harness| harness.id() == "devin").unwrap();
        let export = tmp.path().join("launches/demo/lead1.devin-conversation.json");
        std::fs::create_dir_all(export.parent().unwrap()).unwrap();
        assert_eq!(name_in_record(devin.as_ref(), &place), None, "none yet");
        let of = |name: &str| {
            format!(
                r#"{{"session_id": "{name}", "steps": [{{"source": "user", "message": "Hello.", "timestamp": "2026-12-03T13:59:09Z"}}]}}"#
            )
        };
        std::fs::write(&export, of("four-fall")).unwrap();
        assert_eq!(name_in_record(devin.as_ref(), &place).as_deref(), Some("four-fall"));
        // Where its log names the session it is in now, a record of another is one not written
        // again yet: its name is not taken. One its log names too is.
        std::fs::create_dir_all(&launch).unwrap();
        let log = launch.join("devin-wire.jsonl");
        std::fs::write(
            &log,
            "{\"params\":{\"sessionId\":\"four-fall\"}}\n{\"params\":{\"sessionId\":\"busy-crayfish\"}}\n",
        )
        .unwrap();
        assert_eq!(name_in_log(devin.as_ref(), &launch).as_deref(), Some("busy-crayfish"));
        assert_eq!(name_in_record(devin.as_ref(), &place), None, "its record is not of the session its log names");
        std::fs::write(&log, "{\"params\":{\"sessionId\":\"four-fall\"}}\n").unwrap();
        assert_eq!(name_in_record(devin.as_ref(), &place).as_deref(), Some("four-fall"));
        std::fs::remove_file(&log).unwrap();
        assert_eq!(record_text(devin.as_ref(), &place, "four-fall", 1 << 20).unwrap(), (of("four-fall"), false));
        let why = record_text(devin.as_ref(), &place, "busy-crayfish", 1 << 20).unwrap_err();
        assert_eq!(why, Unread::OfAnother("four-fall".to_owned()));
        assert_eq!(
            why.to_string(),
            "its record there is now of another conversation (four-fall): not read for this one"
        );
        // Its end alone is not it.
        let why = record_text(devin.as_ref(), &place, "four-fall", 40).unwrap_err().to_string();
        assert!(why.starts_with("Devin's export could not be read whole"), "{why}");
        std::fs::write(&export, &of("four-fall")[..30]).unwrap();
        assert!(record_text(devin.as_ref(), &place, "four-fall", 1 << 20).is_err());
        assert_eq!(name_in_record(devin.as_ref(), &place), None);
    }

    #[test]
    fn only_the_end_of_a_long_record_is_read_and_that_is_said() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("r.jsonl");
        std::fs::write(&path, "x".repeat(110)).unwrap();
        let (text, cut) = read_end(&path, 100).unwrap();
        assert!(cut && text.len() == 100);
        std::fs::write(&path, "short").unwrap();
        assert_eq!(read_end(&path, 100).unwrap(), ("short".to_owned(), false));
    }

    #[test]
    fn structured_assembler_covers_all_kinds_masks_credentials_and_cursor_paginates_without_dups_or_frame_overflow() {
        let mut lines = vec![
            SaidLine {
                id: 10,
                who: Sayer::Person,
                text: "Check sk-live-abcdefghijklmnop1234".to_owned(),
                at_ms: Some(100),
            },
            SaidLine { id: 11, who: Sayer::Reasoning, text: "Inspect config first".to_owned(), at_ms: Some(110) },
            SaidLine { id: 12, who: Sayer::Tool, text: "Read file_path: src/lib.rs".to_owned(), at_ms: Some(120) },
            SaidLine { id: 13, who: Sayer::Summary, text: "Compacted earlier turns.".to_owned(), at_ms: Some(130) },
            SaidLine { id: 14, who: Sayer::Agent, text: "All checked.".to_owned(), at_ms: Some(140) },
        ];
        let said = vec![SaidConversation {
            harness: "pi".to_owned(),
            conversation: "p-2".to_owned(),
            lines: lines.clone(),
            copied_at_ms: Some(150),
            missing: None,
        }];
        let sections = assemble(
            "w1",
            7,
            &[],
            &[Current { task_id: Some(4), ..now_on_pi() }],
            &said,
            &[],
            &|_| String::new(),
            true,
        );
        let (all, earlier) = slice_items(&sections, None, None, Some(50), MAX_HISTORY_FRAME_BYTES);
        assert!(earlier.is_none());
        let kinds: Vec<HistoryItemKind> = all.iter().map(|i| i.kind).collect();
        assert_eq!(
            kinds,
            vec![
                HistoryItemKind::Notice,
                HistoryItemKind::Prompt,
                HistoryItemKind::Thinking,
                HistoryItemKind::Tool,
                HistoryItemKind::Compaction,
                HistoryItemKind::Text,
            ]
        );
        assert!(all[0].text.contains("(T-4)"), "{}", all[0].text);
        assert!(all[1].text.contains("[masked]") && !all[1].text.contains("sk-live-"), "{}", all[1].text);
        assert_eq!(all[3].meta.as_ref().and_then(|m| m.tool.as_deref()), Some("Read"));
        assert_eq!(all[3].meta.as_ref().and_then(|m| m.detail.as_deref()), Some("file_path: src/lib.rs"));

        // Cursor pagination: fetch 2 newest items, then append a brand-new line (simulating live traffic)
        // and fetch older page with `before`: zero duplicates and zero skips!
        let (page1, cursor1) = slice_items(&sections, None, None, Some(2), MAX_HISTORY_FRAME_BYTES);
        assert_eq!(page1.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["s-13", "s-14"]);
        assert_eq!(cursor1.as_deref(), Some("s-13"));

        lines.push(SaidLine { id: 15, who: Sayer::Agent, text: "Brand new line".to_owned(), at_ms: Some(200) });
        let updated_said = vec![SaidConversation {
            harness: "pi".to_owned(),
            conversation: "p-2".to_owned(),
            lines,
            copied_at_ms: Some(200),
            missing: None,
        }];
        let updated_sections = assemble(
            "w1",
            7,
            &[],
            &[Current { task_id: Some(4), ..now_on_pi() }],
            &updated_said,
            &[],
            &|_| String::new(),
            true,
        );
        let (page2, cursor2) =
            slice_items(&updated_sections, None, cursor1.as_deref(), Some(2), MAX_HISTORY_FRAME_BYTES);
        assert_eq!(page2.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(), vec!["s-11", "s-12"]);
        assert_eq!(cursor2.as_deref(), Some("s-11"));

        // Byte cap prevents oversized frames while still returning at least 1 item.
        let (capped, cap_cursor) = slice_items(&updated_sections, None, None, Some(100), 260);
        assert!(capped.len() < 6 && !capped.is_empty(), "len={}", capped.len());
        assert!(cap_cursor.is_some());
    }

    #[test]
    fn unclaimed_codex_thread_matches_only_when_unique_and_excludes_known_wrong_cwd_old_and_subagents() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("project-a");
        let other = tmp.path().join("project-b");
        let day = tmp.path().join("sessions/2026/12/06");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        std::fs::create_dir_all(&day).unwrap();
        let sessions = tmp.path().join("sessions");

        let now_ms = cf_base::time::Clock::now_ms(&cf_base::time::SystemClock);
        let fresh_ts = "2099-01-01T00:00:00Z";
        let old_ts = "2020-01-01T00:00:00Z";

        let write_rollout = |id: &str, cwd: &Path, ts: &str, extra: &str| {
            let path = day.join(format!("rollout-2026-12-06T20-00-00-{id}.jsonl"));
            let line = serde_json::json!({
                "timestamp": ts,
                "type": "session_meta",
                "payload": { "id": id, "cwd": cwd.to_string_lossy() }
            });
            let text = if extra.is_empty() {
                format!("{line}\n")
            } else {
                format!(
                    "{{\"timestamp\":\"{ts}\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":{},{extra}}}}}\n",
                    serde_json::to_string(&cwd.to_string_lossy().as_ref()).unwrap()
                )
            };
            std::fs::write(path, text).unwrap();
        };

        // Noise: wrong cwd, old session, and sub-agent rollout are all ignored.
        write_rollout("t-other", &other, fresh_ts, "");
        write_rollout("t-old", &project, old_ts, "");
        write_rollout("t-sub", &project, fresh_ts, r#""source":"subagent""#);
        let mut known = std::collections::HashSet::new();
        assert_eq!(unclaimed_codex_thread(&sessions, &project, now_ms, &known), None);

        // Single matching root rollout -> captured cleanly.
        write_rollout("t-one", &project, fresh_ts, "");
        assert_eq!(unclaimed_codex_thread(&sessions, &project, now_ms, &known).as_deref(), Some("t-one"));

        // Second matching unclaimed rollout -> ambiguous, refuses to guess!
        write_rollout("t-two", &project, fresh_ts, "");
        assert_eq!(unclaimed_codex_thread(&sessions, &project, now_ms, &known), None);

        // Once t-one is claimed by another pane/history row, t-two resolves uniquely.
        known.insert("t-one".to_owned());
        assert_eq!(unclaimed_codex_thread(&sessions, &project, now_ms, &known).as_deref(), Some("t-two"));
    }

    #[test]
    fn unclaimed_muse_session_matches_pid_or_unique_fresh_unclaimed_folder() {
        let uuidv7 = |ms: u64, tail: u16| {
            format!("{:08x}-{:04x}-7000-8000-00000000{:04x}", (ms >> 16) & 0xffff_ffff, ms & 0xffff, tail)
        };
        let tmp = tempfile::tempdir().unwrap();
        let sessions = tmp.path().join("sessions");
        let day = sessions.join("2026/12/07");
        std::fs::create_dir_all(&day).unwrap();

        let launched_ms: u64 = 1_796_630_000_000;
        let old_id = uuidv7(launched_ms - 60_000, 1);
        let s1 = uuidv7(launched_ms + 200, 2);
        let s2 = uuidv7(launched_ms + 500, 3);
        let sub_id = uuidv7(launched_ms + 600, 4);

        let make = |dir: &Path, log: &str, lock: Option<&str>| {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::write(dir.join("session.jsonl"), log).unwrap();
            if let Some(lock_text) = lock {
                std::fs::write(dir.join(".session.lock"), lock_text).unwrap();
            }
        };

        // Old session & nested subagent folder are ignored.
        make(&day.join(&old_id), "", Some("pid=4242\n"));
        make(&day.join(&old_id).join("subagent").join(&sub_id), "", Some("pid=4242\n"));
        let mut known = std::collections::HashSet::new();
        assert_eq!(unclaimed_muse_session(&sessions, Some(4242), launched_ms, true, &known), None);

        // Single fresh session with no readable PID (e.g. locked Windows `.session.lock`):
        // captured only when `allow_unique_fallback` is true.
        make(&day.join(&s1), "{\"retained_frame\":true}\n", None);
        assert_eq!(unclaimed_muse_session(&sessions, Some(4242), launched_ms, false, &known), None);
        assert_eq!(
            unclaimed_muse_session(&sessions, Some(4242), launched_ms, true, &known).as_deref(),
            Some(s1.as_str())
        );

        // Second fresh session with no PID -> ambiguous, refuses to guess.
        make(&day.join(&s2), "{\"retained_frame\":true}\n", None);
        assert_eq!(unclaimed_muse_session(&sessions, Some(4242), launched_ms, true, &known), None);

        // Exact `route_facts` PID match resolves cleanly even with multiple unnamed sessions.
        let rf = "{\"payload\":{\"kind\":\"route_facts\",\"record\":{\"pid\":4242}}}\n";
        std::fs::write(day.join(&s2).join("session.jsonl"), rf).unwrap();
        assert_eq!(
            unclaimed_muse_session(&sessions, Some(4242), launched_ms, false, &known).as_deref(),
            Some(s2.as_str())
        );

        // Claiming s2 leaves s1 unique again; `.session.lock` PID match also works.
        known.insert(s2);
        std::fs::write(day.join(&s1).join(".session.lock"), "pid=9001\n").unwrap();
        assert_eq!(
            unclaimed_muse_session(&sessions, Some(9001), launched_ms, false, &known).as_deref(),
            Some(s1.as_str())
        );
    }
}
