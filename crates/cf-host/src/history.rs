//! `cf4 history`: a Chief's or a Counsel's conversations, the earlier ones (each ended by a Switch)
//! and the one it is in, told from the board's copy of each (`crate::said`: what the person typed
//! and what the agent said, kept when the harness's own record is gone), with what was written to
//! and by it on the board in the same while (which a record holds only as the board's pointer
//! line and the output of `cf4 inbox`). Only the record of a conversation the board kept, by the
//! harness's own name for it, is looked for; none of the person's harness settings is read. Its
//! reasoning is told where its harness wrote it readably, and its tool calls when they are asked
//! for (`--tools`); what a tool gave back, never. What was said is told as it was said.

use std::io::{BufRead, Read, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use cf_base::env::Env;
use cf_engine::history::{by_stay, merged, utc, Stay, Told};
use cf_harness::record::{RecordAt, RecordPlace};
use cf_harness::scan::{SessionFacts, SessionLayout, SessionName, SessionScan};
use cf_harness::Harness;
use cf_ledger::{EarlierConversation, Message, Party, SaidConversation, SaidLine, Sayer};
use cf_proto::board::{message_label, task_label, HistoryItemKind, HistoryItemMeta, HistoryItemView};
use cf_proto::{MessageKind, Withheld};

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

/// Whether descending into `folder` (at `down` hops beneath the scan root, out of at most `depth`)
/// can possibly reach a file whose `/`-normalized path ends with `ends_with` (`T-132 #7`).
/// At `down == depth`, any match must sit directly inside `folder`, so any parent directory
/// segment named in `ends_with` (such as `/<session>/session.jsonl`) must match `folder`.
fn dir_could_match(folder: &Path, down: usize, depth: usize, ends_with: &str) -> bool {
    if down == 0 || down < depth {
        return true;
    }
    let normalized = ends_with.trim_start_matches('/');
    let Some((dir_part, _file_part)) = normalized.rsplit_once('/') else {
        return true;
    };
    let required: Vec<&str> = dir_part.split('/').filter(|seg| !seg.is_empty()).collect();
    if required.is_empty() {
        return true;
    }
    let shown = folder.to_string_lossy().replace('\\', "/");
    let actual: Vec<&str> = shown.split('/').filter(|seg| !seg.is_empty()).collect();
    actual.len() >= required.len() && actual[actual.len() - required.len()..] == required[..]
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
            if down < depth && dir_could_match(&path, down + 1, depth, ends_with) {
                match entry.file_type() {
                    Ok(kind) if kind.is_dir() => folders.push((path, down + 1)),
                    Ok(_) => {}
                    Err(_) => unsure = true,
                }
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

/// As [`find_under`], under each of `dirs` in turn (a record's few day folders): the first found.
/// Unsure where it was found in none and one could not be looked in.
fn find_under_one_of(dirs: &[PathBuf], depth: usize, ends_with: &str) -> Result<PathBuf, NotFound> {
    let mut unsure = None;
    for dir in dirs {
        match find_under(dir, depth, ends_with) {
            Ok(path) => return Ok(path),
            Err(NotFound::Unsure(why)) => unsure = unsure.or(Some(why)),
            Err(NotFound::Absent(_)) => {}
        }
    }
    if let Some(why) = unsure {
        return Err(NotFound::Unsure(why));
    }
    let looked: Vec<String> = dirs.iter().map(|dir| dir.display().to_string()).collect();
    Err(NotFound::Absent(format!("its record was not found under {}", looked.join(", "))))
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
    let record = Decompressed::of(std::io::BufReader::new(file))
        .map_err(|e| format!("its compressed record could not be read: {e}"))?;
    let mut tail = Tail::of(most);
    let total = std::io::copy(&mut record.take(ZST_DECOMPRESS_MOST + 1), &mut tail)
        .map_err(|e| format!("its compressed record could not be read: {e}"))?;
    if total > ZST_DECOMPRESS_MOST {
        return Err("its compressed record is larger than the read limit".to_owned());
    }
    Ok(tail.text())
}

/// What a compressed record holds, each of its frames in turn. Zstandard lets a file be several, and
/// `ruzstd`'s own reader ends with the first: what follows would go unread, and nobody told.
pub(crate) struct Decompressed<R> {
    from: R,
    frame: ruzstd::decoding::FrameDecoder,
}

impl<R: BufRead> Decompressed<R> {
    pub(crate) fn of(from: R) -> std::io::Result<Self> {
        let mut record = Self { from, frame: ruzstd::decoding::FrameDecoder::new() };
        if !record.next_frame()? {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        Ok(record)
    }

    /// Begins the next frame. False at the end of the file; anything else there but a frame is an error.
    fn next_frame(&mut self) -> std::io::Result<bool> {
        if self.from.fill_buf()?.is_empty() {
            return Ok(false);
        }
        self.frame.init(&mut self.from).map_err(std::io::Error::other)?;
        Ok(true)
    }
}

impl<R: BufRead> Read for Decompressed<R> {
    fn read(&mut self, into: &mut [u8]) -> std::io::Result<usize> {
        use ruzstd::decoding::BlockDecodingStrategy::UptoBlocks;
        loop {
            while self.frame.can_collect() == 0 && !self.frame.is_finished() {
                self.frame.decode_blocks(&mut self.from, UptoBlocks(1)).map_err(std::io::Error::other)?;
            }
            let read = self.frame.read(into)?;
            if read > 0 || into.is_empty() || !self.next_frame()? {
                return Ok(read);
            }
        }
    }
}

/// The last bytes of all that is written to it: a record is read through it a piece at a time,
/// however long it is.
pub(crate) struct Tail {
    most: usize,
    kept: std::collections::VecDeque<u8>,
    cut: bool,
}

impl Tail {
    pub(crate) fn of(most: u64) -> Self {
        Self { most: usize::try_from(most).unwrap_or(usize::MAX), kept: Default::default(), cut: false }
    }

    /// What it kept, with whether anything before that was left out.
    pub(crate) fn text(self) -> (String, bool) {
        (String::from_utf8_lossy(&Vec::from(self.kept)).into_owned(), self.cut)
    }
}

impl std::io::Write for Tail {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        let fits = &bytes[bytes.len().saturating_sub(self.most)..];
        let over = (self.kept.len() + fits.len()).saturating_sub(self.most);
        self.cut |= over > 0 || fits.len() < bytes.len();
        self.kept.drain(..over);
        self.kept.extend(fits);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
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
        RecordAt::UnderOneOf { dirs, depth, path_ends_with } => {
            match find_under_one_of(&dirs, depth, &path_ends_with) {
                Ok(path) => (path, false),
                Err(NotFound::Unsure(_)) => return true,
                Err(NotFound::Absent(_)) => return false,
            }
        }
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
    let path = record_location(harness, place, name)?;
    let (text, cut) = record_bytes(&path, place, most)?;
    // A record that says which conversation it is of (one file, whichever it is: Devin's
    // export) is read for that one only, and only whole.
    match harness.record_names(&text) {
        Err(why) => Err(Unread::Why(why)),
        Ok(Some(of)) if of != name => Err(Unread::OfAnother(of)),
        Ok(_) => Ok((text, cut)),
    }
}

// Keep the same home-folder redaction for lookup errors and reads.
fn unread(place: &RecordPlace<'_>, why: String) -> Unread {
    let home = place.env.home.display().to_string();
    Unread::Why(if home.len() > 1 { why.replace(&home, "~") } else { why })
}

/// Resolve the adapter and folder search before serializing byte captures.
pub(crate) fn record_location(harness: &dyn Harness, place: &RecordPlace<'_>, name: &str) -> Result<PathBuf, Unread> {
    match harness.record_at(place, name).map_err(|why| unread(place, why))? {
        RecordAt::File(path) => Ok(path),
        RecordAt::Under { dir, depth, path_ends_with } => {
            find_under(&dir, depth, &path_ends_with).map_err(|why| unread(place, why.into()))
        }
        RecordAt::UnderOneOf { dirs, depth, path_ends_with } => {
            find_under_one_of(&dirs, depth, &path_ends_with).map_err(|why| unread(place, why.into()))
        }
    }
}

pub(crate) fn record_bytes(path: &Path, place: &RecordPlace<'_>, most: u64) -> Result<(String, bool), Unread> {
    if !path.is_file() {
        return Err(unread(place, format!("its record was not found: {}", path.display())));
    }
    read_end(path, most).map_err(|why| unread(place, why))
}

/// What a terminal's harness calls the conversation it is in, where its record says it and
/// is found by the terminal's launch alone (Devin's export, whichever conversation it is of:
/// [`Named::FromItsRecord`](cf_harness::Named::FromItsRecord)); none where it does not, or
/// cannot be read whole now.
pub(crate) fn name_in_record(harness: &dyn Harness, place: &RecordPlace<'_>) -> Option<String> {
    let path = match harness.record_at(place, "").ok()? {
        RecordAt::File(path) => path,
        RecordAt::Under { .. } | RecordAt::UnderOneOf { .. } => return None,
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

/// The most of Devin's wire log read for a tool call its last [`LOG_END_MOST`] does not name: a call
/// that started a sub-agent is named before all that one wrote.
const LOG_CALL_MOST: u64 = 64 * LOG_END_MOST;

/// Whether the terminal's own agent, not a sub-agent of it, made the tool call `id`, as Devin's wire
/// log at `log` tells. Not where it does not tell.
pub fn own_agents_call(log: &Path, id: &str) -> bool {
    let ends = [LOG_END_MOST, LOG_CALL_MOST].into_iter().filter_map(|most| read_end(log, most).ok());
    ends.filter_map(|(end, _)| cf_harness::devin::own_agents_call(&end, id)).next().unwrap_or(false)
}

/// The most of the beginning of a session's file read to tell whose the session is.
const SESSION_HEAD_MOST: u64 = 64 * 1024;
/// How much earlier than its terminal's launch a session may say it began, for a clock that
/// is not the host's.
const SESSION_CLOCK_SLACK_MS: u64 = 5_000;
/// How much earlier than its terminal's launch the day folder a session is filed under may be:
/// a harness files it by a day of its own clock, and a day (UTC-12 to UTC+14, with midnight
/// between) covers every one.
const DAY_MS: u64 = 86_400_000;

fn same_folder(a: &Path, b: &Path) -> bool {
    let norm = |p: &Path| cf_base::paths::canonical(p).unwrap_or_else(|_| p.to_path_buf());
    let (na, nb) = (norm(a), norm(b));
    if cfg!(windows) {
        na.to_string_lossy().eq_ignore_ascii_case(&nb.to_string_lossy())
    } else {
        na == nb
    }
}

/// Reads up to `most` bytes from the beginning of `path` as lossy UTF-8.
fn read_head(path: &Path, most: u64) -> Option<String> {
    let file = std::fs::File::open(path).ok()?;
    let mut bytes = Vec::new();
    file.take(most).read_to_end(&mut bytes).ok()?;
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// Reads the first line of `path`, bounded to [`SESSION_HEAD_MOST`] bytes. Returns `None` if the
/// file is missing, empty, invalid UTF-8, or unreadable.
pub(crate) fn read_first_line(path: &Path) -> Option<String> {
    use std::io::BufRead as _;
    let file = std::fs::File::open(path).ok()?;
    let mut reader = std::io::BufReader::new(file).take(SESSION_HEAD_MOST);
    let mut line = String::new();
    let n = reader.read_line(&mut line).ok()?;
    (n > 0).then_some(line)
}

/// The immediate child folders of `folder` named by exactly `digits` ASCII digits, with the
/// number each names, in ascending order (`YYYY`, `MM`, `DD`).
fn dated_dirs(folder: &Path, digits: usize) -> Vec<(i64, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut out: Vec<(i64, PathBuf)> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
        .filter_map(|entry| {
            let name = entry.file_name();
            let text = name.to_str()?;
            if text.len() != digits || !text.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            Some((text.parse().ok()?, entry.path()))
        })
        .collect();
    out.sort();
    out
}

/// The day folders (`YYYY/MM/DD`) under `dir` of the UTC day `from_ms` falls on and after,
/// oldest first: a year, a month or a day before it is not looked into.
fn days_from(dir: &Path, from_ms: u64) -> Vec<PathBuf> {
    let from = cf_engine::history::utc_ymd(from_ms);
    let mut days = Vec::new();
    for (year, year_dir) in dated_dirs(dir, 4) {
        if year < from.0 {
            continue;
        }
        for (month, month_dir) in dated_dirs(&year_dir, 2) {
            if (year, month) < (from.0, from.1) {
                continue;
            }
            for (day, day_dir) in dated_dirs(&month_dir, 2) {
                if (year, month, day) >= from {
                    days.push(day_dir);
                }
            }
        }
    }
    days
}

/// Whose session [`unclaimed_session`] looks for ([`SessionOwner`]).
#[derive(Debug, Clone, Copy)]
pub(crate) enum Owner<'a> {
    /// The one that runs in this folder.
    Cwd(&'a Path),
    /// The one this process of the harness's program runs, where it is known.
    Pid(Option<u64>),
}

/// Read-only discovery of the session an unnamed terminal's harness began on its own
/// ([`cf_harness::Harness::session_scan`]), for a terminal still with no name for its
/// conversation (Codex started through a batch file, which has none of the board's hooks; Muse
/// Code whose own settings name a file of hooks, which leaves the board's out).
///
/// Walks the harness's day folders from the day before `since_ms` on (UTC), never further down
/// than a day's own entries (a child agent's session is not looked at), for a session begun at or
/// after `since_ms` (with a few seconds' slack) that is not in `known`. Exact where the owner is
/// (Muse Code's process): that one. Otherwise only the one candidate there is, and only while
/// no other terminal of the harness within the owner's reach (`others_unnamed`) is unnamed too;
/// none where that is not sure.
pub(crate) fn unclaimed_session(
    scan: &SessionScan,
    env: &cf_harness::HostEnv<'_>,
    owner: Owner<'_>,
    since_ms: u64,
    others_unnamed: bool,
    known: &std::collections::HashSet<String>,
) -> Option<String> {
    let exact = matches!(owner, Owner::Pid(Some(_)));
    if others_unnamed && !exact {
        return None;
    }
    let sessions_dir = (scan.sessions_dir)(env);
    let slack_ms = since_ms.saturating_sub(SESSION_CLOCK_SLACK_MS);
    let mut looked = 0usize;
    let mut candidates: Vec<(String, SessionFacts)> = Vec::new();
    for day in days_from(&sessions_dir, since_ms.saturating_sub(DAY_MS)) {
        let Ok(entries) = std::fs::read_dir(&day) else { continue };
        for entry in entries.flatten() {
            looked += 1;
            if looked > LOOK_MOST {
                return None;
            }
            let Some(SessionName { id, began_ms: named_ms }) = entry.file_name().to_str().and_then(scan.named) else {
                continue;
            };
            if known.contains(&id) || named_ms.is_some_and(|ms| ms < slack_ms) {
                continue;
            }
            let path = entry.path();
            let heads: Vec<Option<String>> = match scan.layout {
                SessionLayout::File => {
                    let Ok(meta) = entry.metadata() else { continue };
                    let modified_ms = meta
                        .modified()
                        .ok()
                        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
                    if !meta.is_file() || modified_ms.is_some_and(|ms| ms < slack_ms) {
                        continue;
                    }
                    vec![read_head(&path, SESSION_HEAD_MOST)]
                }
                SessionLayout::Folder { files } => {
                    if !entry.file_type().is_ok_and(|kind| kind.is_dir())
                        || !files.iter().any(|file| path.join(file).exists())
                    {
                        continue;
                    }
                    files.iter().map(|file| read_head(&path.join(file), SESSION_HEAD_MOST)).collect()
                }
            };
            let Some(facts) = (scan.facts)(&heads) else { continue };
            if facts.id.as_ref().is_some_and(|said| *said != id) || facts.began_ms.is_some_and(|ms| ms < slack_ms) {
                continue;
            }
            if let Owner::Cwd(cwd) = owner {
                if !facts.cwd.as_deref().is_some_and(|ran_in| same_folder(Path::new(ran_in), cwd)) {
                    continue;
                }
            }
            candidates.push((id, facts));
        }
    }
    candidates.sort_by(|a, b| a.0.cmp(&b.0));
    candidates.dedup_by(|a, b| a.0 == b.0);
    if let Owner::Pid(Some(pid)) = owner {
        if let Some((id, _)) = candidates.iter().rev().find(|(_, facts)| facts.pid == Some(pid)) {
            return Some(id.clone());
        }
        if others_unnamed {
            return None;
        }
    }
    match candidates.as_slice() {
        [(id, _)] => Some(id.clone()),
        _ => None,
    }
}

/// The file of a harness's record of the conversation it calls `name`, where it is found now.
pub(crate) fn record_path(harness: &dyn Harness, place: &RecordPlace<'_>, name: &str) -> Option<PathBuf> {
    match harness.record_at(place, name).ok()? {
        RecordAt::File(path) => path.is_file().then_some(path),
        RecordAt::Under { dir, depth, path_ends_with } => find_under(&dir, depth, &path_ends_with).ok(),
        RecordAt::UnderOneOf { dirs, depth, path_ends_with } => find_under_one_of(&dirs, depth, &path_ends_with).ok(),
    }
}

/// One assembled entry: carries BOTH the structured UI view and the plain CLI/MCP text line
/// from a single unified pass (`A2-16`, `#29`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledEntry {
    pub view: HistoryItemView,
    pub plain: String,
    /// Header prefix (`"<header>: "`) kept ONLY when `plain` was clipped to `MESSAGE_MOST` or
    /// `REASONING_MOST`, so full-body search matches past the clip limit can build a bounded
    /// excerpt window preserving the exact header (`T-1380`).
    pub(crate) plain_prefix: Option<String>,
    /// Whether this entry is a withheld board message (`Withheld::Pending | Declined | Replaced`).
    pub(crate) withheld: bool,
    /// Board message kind when this entry came from `messages`; `None` for terminal `said` lines.
    pub(crate) message_kind: Option<MessageKind>,
}

/// One conversation section assembled once for both structured UI cursor paging and plain CLI/MCP paging.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssembledSection {
    pub heading: HistoryItemView,
    pub heading_text: String,
    pub entries: Vec<AssembledEntry>,
}

/// Parses a call-only tool line into tool name + call arguments detail.
/// Never carries tool outputs, statuses, or diffs (`#11`).
fn parse_tool_meta(said: &str) -> HistoryItemMeta {
    let trimmed = said.trim();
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

/// One line, assembled once into both structured `HistoryItemView` and plain text; `None` for a
/// tool call not asked for, or reasoning its harness kept unreadable.
fn assemble_said_line(
    who: &str,
    conv_tag: &str,
    idx: usize,
    task_label_opt: Option<&str>,
    line: &SaidLine,
    tools: bool,
) -> Option<AssembledEntry> {
    let agent = who.strip_prefix("the ").map_or_else(|| who.to_owned(), |rest| format!("The {rest}"));
    let said = line.text.trim().to_owned();
    let id = if line.id > 0 { format!("s-{}", line.id) } else { format!("s-{conv_tag}-{idx}") };
    let task_id = task_label_opt.map(str::to_owned);
    let mut plain_prefix = None;
    let (kind, plain_label, plain_text, meta) = match line.who {
        Sayer::Person => (
            HistoryItemKind::Prompt,
            "The person".to_owned(),
            said.clone(),
            HistoryItemMeta { from: Some("the user".to_owned()), task_id, ..Default::default() },
        ),
        Sayer::Chief => (
            HistoryItemKind::Prompt,
            "The Chief".to_owned(),
            said.clone(),
            HistoryItemMeta { from: Some("the Chief".to_owned()), task_id, ..Default::default() },
        ),
        Sayer::Agent => (
            HistoryItemKind::Text,
            agent.clone(),
            said.clone(),
            HistoryItemMeta { from: Some(who.to_owned()), task_id, ..Default::default() },
        ),
        Sayer::Summary => (
            HistoryItemKind::Compaction,
            "A summary its harness wrote".to_owned(),
            said.clone(),
            HistoryItemMeta { task_id, ..Default::default() },
        ),
        Sayer::Tool if tools => {
            let mut m = parse_tool_meta(&said);
            m.task_id = task_id;
            (HistoryItemKind::Tool, format!("{agent}'s tool call"), said.clone(), m)
        }
        Sayer::Reasoning if !said.is_empty() => {
            let clipped = said.chars().count() > REASONING_MOST;
            let mut held: String = said.chars().take(REASONING_MOST).collect();
            if clipped {
                held.push_str(" …");
            }
            let label = format!("{agent}'s reasoning");
            plain_prefix = clipped.then(|| format!("{label}: "));
            (
                HistoryItemKind::Thinking,
                label,
                held,
                HistoryItemMeta { from: Some(who.to_owned()), task_id, ..Default::default() },
            )
        }
        Sayer::Tool | Sayer::Reasoning => return None,
    };
    let meta = (meta != HistoryItemMeta::default()).then_some(meta);
    let view = HistoryItemView { id, kind, text: said, at_ms: line.at_ms, meta };
    let plain = format!("{plain_label}: {plain_text}");
    Some(AssembledEntry { view, plain, plain_prefix, withheld: false, message_kind: None })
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
pub(crate) fn assemble_board_message(
    member_id: Option<i64>,
    message: &Message,
    name_of: &dyn Fn(Party) -> String,
    full: bool,
) -> AssembledEntry {
    let (from, to) = (name_of(message.from), name_of(message.to));
    let task_lbl = message.task_id.map(task_label);
    let about = task_lbl.as_ref().map(|t| format!(" on {t}")).unwrap_or_default();
    let msg_lbl = message_label(message.id);
    let to_it = member_id.is_some_and(|id| message.to == Party::Member(id));
    let way = match member_id {
        None => format!("from {from} to {to}"),
        Some(_) if to_it => format!("from {from}"),
        Some(_) => format!("to {to}"),
    };
    let head = format!("On the board, {msg_lbl} {way}{about}");
    let (plain, plain_prefix, kind, view_text) = if message.withheld == Some(Withheld::Declined) && to_it {
        let s = format!("{head}: the user declined it, and it was never brought");
        (s.clone(), None, HistoryItemKind::Notice, s)
    } else if message.withheld == Some(Withheld::Pending) && to_it {
        let s = format!("{head}: awaiting the user's approval (not delivered yet)");
        (s.clone(), None, HistoryItemKind::Notice, s)
    } else {
        let note = match message.withheld {
            Some(Withheld::Declined) => " (the user declined it: never brought)",
            Some(Withheld::Pending) => " (awaiting the user's approval: not delivered yet)",
            Some(Withheld::Replaced) => " (a later Switch replaced this hand-over before it was read: never brought)",
            None => "",
        };
        let status = if full && message.withheld.is_none() {
            if message.read_at_ms.is_some() {
                " (read)"
            } else {
                " (unread)"
            }
        } else {
            ""
        };
        let clipped = !full && message.body.chars().nth(MESSAGE_MOST).is_some();
        let plain_prefix = clipped.then(|| format!("{head}{note}: "));
        let plain = if let Some(prefix) = &plain_prefix {
            let short: String = message.body.chars().take(MESSAGE_MOST).collect();
            format!("{prefix}{short} …")
        } else {
            format!("{head}{note}{status}: {}", message.body)
        };
        let kind = if message.withheld.is_some() {
            HistoryItemKind::Notice
        } else if to_it {
            HistoryItemKind::Prompt
        } else {
            HistoryItemKind::Notice
        };
        let body = if full { message.body.as_str() } else { message.body.trim() };
        let view_text = if note.is_empty() { body.to_owned() } else { format!("{body}{note}") };
        (plain, plain_prefix, kind, view_text)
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
    AssembledEntry { view, plain, plain_prefix, withheld: message.withheld.is_some(), message_kind: Some(message.kind) }
}

struct SectionSpec<'a> {
    conv_tag: String,
    title_line: String,
    /// `title_line` as text alone tells it: with the thread a fork keeps the conversation of, which the
    /// window shows beside it, by the name it has there.
    told_title: String,
    runs_on_label: String,
    origin_thread: Option<&'a str>,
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
        let forked = match &one.origin_thread {
            Some(origin) => format!(", in \"{origin}\" before this thread was forked"),
            None => String::new(),
        };
        let title = |forked: &str| format!("── {who}{task_part} on {on}, {when}{forked}{cut} ──");
        let (title_line, told_title) = (title(""), title(&forked));
        let conv_tag = format!("e-{}-{section_seq}", one.ended_at_ms);
        specs.push(SectionSpec {
            conv_tag,
            title_line,
            told_title,
            runs_on_label: on,
            origin_thread: one.origin_thread.as_deref(),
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
                told_title: title_line.clone(),
                title_line,
                runs_on_label: on,
                origin_thread: None,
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
        let stays: Vec<Stay> = indices
            .iter()
            .map(|&idx| Stay { began_at_ms: specs[idx].began_at_ms, ended_at_ms: specs[idx].ended_at_ms })
            .collect();
        let last_pos = indices.len() - 1;
        for (pos, (sec_idx, lines)) in indices.into_iter().zip(by_stay(&copied.lines, &stays)).enumerate() {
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
        let board: Vec<(u64, AssembledEntry)> = messages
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
            .map(|message| (message.created_at_ms, assemble_board_message(Some(member_id), message, name_of, false)))
            .collect();

        let mut heading_text = spec.told_title.clone();
        if spec.origin_thread.is_some() {
            heading_text
                .push_str("\n(kept as it was then: T-<n> and m-<n> in it are that thread's and cannot be opened here)");
        }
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
                        // What a fork keeps of the board is among its lines too: they do not say that anything
                        // was copied of its record.
                        (Some(why), false) if spec.origin_thread.is_some() => {
                            heading_text.push_str(&format!("\n(what is told of it may not be all: {why})"));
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

        let heading = HistoryItemView {
            id: format!("h-{}", spec.conv_tag),
            kind: HistoryItemKind::Notice,
            text: spec.title_line.clone(),
            at_ms: spec.heading_at_ms,
            meta: Some(HistoryItemMeta {
                task_id: task_lbl,
                runs_on: Some(spec.runs_on_label.clone()),
                origin_thread: spec.origin_thread.map(str::to_owned),
                ..Default::default()
            }),
        };
        sections.push(AssembledSection { heading, heading_text, entries: merged(entries, board) });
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
            .map(|m| assemble_board_message(Some(member_id), m, name_of, false))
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

/// Resolved participant filter for `BoardCall::History` (`ITCS-02`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParticipantFilter {
    /// The human user (terminal prompts, the inspected seat's terminal replies, and board
    /// messages to or from the user).
    User,
    /// Board-generated messages (notices, hand-overs, nudges).
    Board,
    /// A specific team member handle (active or former), storing the canonical `@<name>`
    /// handle, whether it matches the inspected seat itself, and whether it is the Chief, whose words
    /// the conversations a fork keeps hold under its role.
    Member { handle: String, is_inspected_seat: bool, is_chief: bool },
}

impl ParticipantFilter {
    /// Human-readable label used in explicit empty-result filter summaries.
    pub fn label(&self) -> &str {
        match self {
            Self::User => "user",
            Self::Board => "board",
            Self::Member { handle, .. } => handle.as_str(),
        }
    }
}

fn entry_is_dialogue(entry: &AssembledEntry) -> bool {
    if entry.message_kind.is_some() {
        if entry.withheld || matches!(entry.message_kind, Some(MessageKind::Handover | MessageKind::Nudge)) {
            return false;
        }
        let from = entry.view.meta.as_ref().and_then(|m| m.from.as_deref());
        let to = entry.view.meta.as_ref().and_then(|m| m.to.as_deref());
        from != Some("the board") && to != Some("the board")
    } else {
        matches!(entry.view.kind, HistoryItemKind::Prompt | HistoryItemKind::Text)
    }
}

fn entry_matches_participant(entry: &AssembledEntry, who: &str, filter: &ParticipantFilter) -> bool {
    let is_board = entry.message_kind.is_some();
    let from = entry.view.meta.as_ref().and_then(|m| m.from.as_deref());
    let to = entry.view.meta.as_ref().and_then(|m| m.to.as_deref());
    match filter {
        ParticipantFilter::User => {
            if is_board {
                from == Some("the user") || to == Some("the user")
            } else {
                (entry.view.kind == HistoryItemKind::Prompt && from == Some("the user"))
                    || entry.view.kind == HistoryItemKind::Text
            }
        }
        ParticipantFilter::Board => from == Some("the board") || to == Some("the board"),
        ParticipantFilter::Member { handle, is_inspected_seat, is_chief } => {
            if is_board {
                from.is_some_and(|f| f.eq_ignore_ascii_case(handle))
                    || to.is_some_and(|t| t.eq_ignore_ascii_case(handle))
            } else {
                (*is_inspected_seat && entry.view.kind == HistoryItemKind::Text && from == Some(who))
                    || (*is_chief && entry.view.kind == HistoryItemKind::Prompt && from == Some("the Chief"))
            }
        }
    }
}

fn entry_matches_find(entry: &AssembledEntry, needle_lower: &str) -> bool {
    if entry.view.kind == HistoryItemKind::Compaction {
        return false;
    }
    if entry.view.text.to_lowercase().contains(needle_lower) {
        return true;
    }
    let real_plain_match = match &entry.plain_prefix {
        // Clipped entry: check only the real header prefix, never the synthetic `" …"` clip marker.
        Some(prefix) => prefix.to_lowercase().contains(needle_lower),
        // Unclipped entry: `plain` holds only real label/header + real text without synthetic markers.
        None => entry.plain.to_lowercase().contains(needle_lower),
    };
    if real_plain_match {
        return true;
    }
    entry.view.meta.as_ref().is_some_and(|m| {
        m.tool.as_deref().is_some_and(|t| t.to_lowercase().contains(needle_lower))
            || m.detail.as_deref().is_some_and(|d| d.to_lowercase().contains(needle_lower))
            || m.message_id.as_deref().is_some_and(|id| id.to_lowercase().contains(needle_lower))
            || m.task_id.as_deref().is_some_and(|t| t.to_lowercase().contains(needle_lower))
            || m.from.as_deref().is_some_and(|f| f.to_lowercase().contains(needle_lower))
            || m.to.as_deref().is_some_and(|t| t.to_lowercase().contains(needle_lower))
    })
}

/// Locates `(start_char, end_char)` of a match for `needle_lower` inside `body` using Rust's
/// exact whole-string `str::to_lowercase()` semantics (handling context-sensitive Unicode casing
/// such as Greek final sigma `ΚΟΣΜΟΣ` -> `κοσμος`).
fn find_char_match(body: &str, needle_lower: &str) -> Option<(usize, usize)> {
    if needle_lower.is_empty() {
        return Some((0, 0));
    }
    if !body.to_lowercase().contains(needle_lower) {
        return None;
    }
    let char_starts: Vec<usize> = body.char_indices().map(|(i, _)| i).collect();
    let total = char_starts.len();
    let byte_of = |idx: usize| if idx < total { char_starts[idx] } else { body.len() };

    // Largest `start` in `0..total` where `body[byte_of(start)..].to_lowercase().contains(needle_lower)`.
    let mut lo = 0usize;
    let mut hi = total;
    while lo + 1 < hi {
        let mid = lo + (hi - lo) / 2;
        if body[byte_of(mid)..].to_lowercase().contains(needle_lower) {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let start = lo;

    // Smallest `end` in `(start + 1)..=total` where
    // `body[byte_of(start)..byte_of(end)].to_lowercase().contains(needle_lower)`.
    let mut lo = start + 1;
    let mut hi = total;
    while lo < hi {
        let mid = lo + (hi - lo) / 2;
        if body[byte_of(start)..byte_of(mid)].to_lowercase().contains(needle_lower) {
            hi = mid;
        } else {
            lo = mid + 1;
        }
    }
    Some((start, lo))
}

/// Extracts a bounded character window of at most `budget` chars (or the full match when the
/// match span itself exceeds `budget`) around `start_char..end_char` with `"… "` / `" …"` markers.
fn excerpt_window(body: &str, start_char: usize, end_char: usize, budget: usize) -> String {
    let total = body.chars().count();
    if total <= budget {
        return body.to_owned();
    }
    let match_chars = end_char.saturating_sub(start_char).max(1);
    let (win_start, win_end) = if match_chars >= budget {
        (start_char, end_char.min(total))
    } else {
        let lead = (budget - match_chars) / 3;
        let mut s = start_char.saturating_sub(lead);
        let e = (s + budget).min(total);
        if e == total {
            s = total.saturating_sub(budget);
        }
        (s, e)
    };
    let start_byte = body.char_indices().nth(win_start).map_or(body.len(), |(b, _)| b);
    let end_byte = body.char_indices().nth(win_end).map_or(body.len(), |(b, _)| b);
    let slice = &body[start_byte..end_byte];
    let mut out = String::with_capacity(slice.len() + 8);
    if win_start > 0 {
        out.push_str("… ");
    }
    out.push_str(slice);
    if win_end < total {
        out.push_str(" …");
    }
    out
}

/// Filters assembled history sections in one unified pass by optional participant, dialogue-only
/// mode, and case-insensitive `find` query (`ITCS-02`, `T-1380`, `T-1385`).
///
/// - When `find` is present, matches once using whole-string `.to_lowercase()` against unclipped
///   source fields (`view.text`, real headers/metadata, excluding `Compaction` and synthetic clip
///   markers), and rewrites clipped `plain` lines whose match lies past `MESSAGE_MOST` /
///   `REASONING_MOST` into a bounded excerpt window around the match so CLI/MCP `text` and UI
///   `items`/`earlier` stay 100% consistent.
/// - Drops empty sections whenever any filter or search is active.
pub fn filter_sections(
    sections: Vec<AssembledSection>,
    who: &str,
    participant: Option<&ParticipantFilter>,
    dialogue: bool,
    find: Option<&str>,
) -> Vec<AssembledSection> {
    let needle = find.map(str::trim).filter(|s| !s.is_empty()).map(str::to_lowercase);
    let active = participant.is_some() || dialogue || needle.is_some();
    if !active {
        return sections;
    }
    sections
        .into_iter()
        .filter_map(|mut section| {
            section.entries.retain_mut(|entry| {
                if dialogue && !entry_is_dialogue(entry) {
                    return false;
                }
                if let Some(filter) = participant {
                    if !entry_matches_participant(entry, who, filter) {
                        return false;
                    }
                }
                if let Some(ref needle_lower) = needle {
                    if !entry_matches_find(entry, needle_lower) {
                        return false;
                    }
                    if let Some(prefix) = &entry.plain_prefix {
                        let budget = if entry.message_kind.is_some() { MESSAGE_MOST } else { REASONING_MOST };
                        if !prefix.to_lowercase().contains(needle_lower) {
                            if let Some((start_char, end_char)) = find_char_match(&entry.view.text, needle_lower) {
                                if end_char > budget {
                                    let excerpt = excerpt_window(&entry.view.text, start_char, end_char, budget);
                                    entry.plain = format!("{prefix}{excerpt}");
                                }
                            }
                        }
                    }
                }
                true
            });
            if section.entries.is_empty() {
                return None;
            }
            if dialogue {
                section.heading_text = section.heading.text.clone();
            }
            Some(section)
        })
        .collect()
}

/// Converts assembled sections into plain-text [`Told`] records for CLI/MCP pagination. A search
/// (`searching`) reads no compaction: a harness's summary repeats what the history already says.
pub fn sections_to_told(sections: &[AssembledSection], searching: bool) -> Vec<Told> {
    sections
        .iter()
        .map(|section| Told {
            heading: section.heading_text.clone(),
            entries: section
                .entries
                .iter()
                .filter(|entry| !(searching && entry.view.kind == HistoryItemKind::Compaction))
                .map(|entry| entry.plain.clone())
                .collect(),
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
                let matched: Vec<HistoryItemView> =
                    section.entries.iter().filter(|e| entry_matches_find(e, needle)).map(|e| e.view.clone()).collect();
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
    sections_to_told(&sections, false)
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
            origin_thread: None,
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
            frozen: false,
            missing: missing.map(str::to_owned),
        }
    }

    #[test]
    fn a_conversation_a_fork_keeps_names_its_thread_and_has_the_chiefs_words_as_a_prompt() {
        let kept = EarlierConversation {
            origin_thread: Some("Billing".to_owned()),
            ..earlier("claude", Some("fork:2:1"), 30)
        };
        let said = [copied("claude", "fork:2:1", &[(Sayer::Chief, "Ask them."), (Sayer::Agent, "Asked.")], None)];
        let now =
            Current { harness: "pi", name: None, model: None, effort: None, began_at_ms: Some(40), task_id: None };
        let sections = assemble("lead", 7, &[kept], &[now], &said, &[], &|_| String::new(), false);
        let origins: Vec<Option<&str>> = sections
            .iter()
            .map(|section| section.heading.meta.as_ref().and_then(|meta| meta.origin_thread.as_deref()))
            .collect();
        assert_eq!(origins, [Some("Billing"), None]);
        // The window shows the thread beside the heading; text alone names it.
        assert_eq!(sections[0].heading.text, "── lead on claude, ended 1970-01-01 00:00 UTC ──");
        let heading = "── lead on claude, ended 1970-01-01 00:00 UTC, in \"Billing\" before this thread was forked ──";
        let kept_as_it_was = "(kept as it was then: T-<n> and m-<n> in it are that thread's and cannot be opened here)";
        assert_eq!(sections[0].heading_text, format!("{heading}\n{kept_as_it_was}"));
        let asked = &sections[0].entries[0];
        assert_eq!((asked.view.kind, asked.plain.as_str()), (HistoryItemKind::Prompt, "The Chief: Ask them."));
        assert_eq!(asked.view.meta.as_ref().and_then(|meta| meta.from.as_deref()), Some("the Chief"));
    }

    /// What a fork keeps of a conversation that was not copied whole may all be of the board: it is not told as
    /// what was copied of its record.
    #[test]
    fn a_conversation_a_fork_keeps_says_what_of_it_may_be_missing() {
        let why = "nothing was copied of its terminal, as its record was not found";
        for (lines, says) in [
            (&[(Sayer::Person, "On the board.")][..], format!("(what is told of it may not be all: {why})")),
            (&[], format!("(nothing of what was said in it is told: {why})")),
        ] {
            let kept = EarlierConversation {
                origin_thread: Some("Billing".to_owned()),
                ..earlier("claude", Some("fork:2:1"), 30)
            };
            let said = [copied("claude", "fork:2:1", lines, Some(why))];
            let sections = assemble("lead", 7, &[kept], &[], &said, &[], &|_| String::new(), false);
            let notes: Vec<&str> = sections[0].heading_text.lines().skip(2).collect();
            assert_eq!(notes, [says.as_str()]);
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
        let told = told("chief", 7, &earlier, Some(&now), &said, &[], &|_| String::new(), false);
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
        assert!(told[4].heading.starts_with("── chief on pi (m), now, since "), "{}", told[4].heading);
        assert_eq!(told[4].entries, ["The person: Ship it.", "chief: Shipping."]);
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
        let told = told("chief", 7, &[], Some(&now_on_pi()), &one, &[], &|_| String::new(), false);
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
            frozen: false,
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
            revision: 0,
            subject_member_id: None,
        };
        let messages = [message(1, 500), message(2, 4_000)];
        let told = told("chief", 7, &[], Some(&now_on_pi()), &said, &messages, &|_| "the person".to_owned(), true);
        let firsts: Vec<&str> =
            told[0].entries.iter().map(|entry| entry.split(':').next().unwrap_or_default()).collect();
        assert_eq!(
            told[0]
                .entries
                .iter()
                .map(String::as_str)
                .filter(|entry| !entry.starts_with("On the board"))
                .collect::<Vec<_>>(),
            ["chief: Reading.", "chief's tool call: read path: a", "chief's tool call: read path: b"]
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
    fn a_tail_keeps_the_last_bytes_written_to_it_in_pieces_of_any_length() {
        use std::io::Write as _;
        for (pieces, kept) in [
            (&["abc", "d"][..], ("abcd", false)),
            (&["abc", "de"], ("bcde", true)),
            (&["abcdefg"], ("defg", true)),
            (&["abcd", "efghij", "k"], ("hijk", true)),
            (&[], ("", false)),
        ] {
            let mut tail = Tail::of(4);
            for piece in pieces {
                tail.write_all(piece.as_bytes()).unwrap();
            }
            assert_eq!(tail.text(), (kept.0.to_owned(), kept.1), "{pieces:?}");
        }
    }

    /// A record is read to the end of its file, whatever number of frames it was written in. What is no
    /// whole frame is an error, and never the record's end.
    #[test]
    fn a_compressed_record_is_read_whole_through_each_of_its_frames() {
        let frame = |text: &str| {
            ruzstd::encoding::compress_to_vec(text.as_bytes(), ruzstd::encoding::CompressionLevel::Fastest)
        };
        let tmp = tempfile::tempdir().unwrap();
        let record = tmp.path().join("rollout.jsonl.zst");
        let read = |bytes: &[u8], most| {
            std::fs::write(&record, bytes).unwrap();
            read_end(&record, most)
        };
        let long = "a long line\n".repeat(20_000);
        let whole = [frame("first\n"), frame(""), frame(&long), frame("last\n")].concat();
        assert_eq!(read(&whole, 1024 * 1024), Ok((format!("first\n{long}last\n"), false)));
        assert_eq!(read(&whole, 5), Ok(("last\n".to_owned(), true)));
        for broken in [&[][..], &whole[..whole.len() - 1], &[&*whole, b"x"].concat(), &[&*whole, b"no frame"].concat()]
        {
            let why = read(broken, 1024 * 1024).unwrap_err();
            assert!(why.starts_with("its compressed record could not be read"), "{why}");
        }
    }

    /// Where a tail begins is a byte count, which may fall inside a character: that one is lost, and
    /// nothing after it. One that only came in two pieces is whole.
    #[test]
    fn a_tail_cut_inside_a_character_still_reads() {
        use std::io::Write as _;
        for (most, kept) in [
            (9, ("aé✓bcd", false)),
            (8, ("é✓bcd", true)),
            (7, ("\u{fffd}✓bcd", true)),
            (5, ("\u{fffd}\u{fffd}bcd", true)),
        ] {
            let mut tail = Tail::of(most);
            for byte in "aé✓bcd".as_bytes() {
                tail.write_all(&[*byte]).unwrap();
            }
            assert_eq!(tail.text(), (kept.0.to_owned(), kept.1), "{most}");
        }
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

    /// Claude Code's and Pi's records are one folder down, Codex's three: a subagent's own
    /// transcript or a tool's results further down are not walked, even where their names match.
    #[test]
    fn claude_codes_and_pis_records_are_looked_for_one_folder_down_and_no_deeper() {
        let tmp = tempfile::tempdir().unwrap();
        let place = RecordPlace { env: cf_harness::HostEnv::empty(tmp.path()), cwd: tmp.path(), launch_dir: None };
        let name = "0d6f4f3e-1111-4222-8333-444455556666";
        let harness = |id: &str| cf_harness::by_id(id).unwrap();
        // Claude Code: only `<project>/<session>.jsonl`, not `<project>/<session>/subagents/…`.
        let projects = tmp.path().join(".claude").join("projects").join("-work-demo");
        let deep = projects.join(name).join("subagents");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join(format!("{name}.jsonl")), "{}").unwrap();
        assert_eq!(record_path(harness("claude").as_ref(), &place, name), None);
        assert!(!record_exists(harness("claude").as_ref(), &place, name));
        std::fs::write(projects.join(format!("{name}.jsonl")), "{}").unwrap();
        assert_eq!(record_path(harness("claude").as_ref(), &place, name), Some(projects.join(format!("{name}.jsonl"))));
        // Pi: only `<project>/<time>_<session>.jsonl`.
        let sessions = tmp.path().join(".pi").join("agent").join("sessions").join("--work-demo--");
        let deep = sessions.join("nested").join("deeper");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join(format!("1_{name}.jsonl")), "{}").unwrap();
        assert_eq!(record_path(harness("pi").as_ref(), &place, name), None);
        std::fs::write(sessions.join(format!("2_{name}.jsonl")), "{}").unwrap();
        assert_eq!(record_path(harness("pi").as_ref(), &place, name), Some(sessions.join(format!("2_{name}.jsonl"))));
        // Codex, by a name that is no UUIDv7: `YYYY/MM/DD/rollout-…`, and no deeper.
        let codex = tmp.path().join(".codex").join("sessions");
        let deep = codex.join("2026").join("12").join("02").join("extra");
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join(format!("rollout-1-{name}.jsonl")), "{}").unwrap();
        assert_eq!(record_path(harness("codex").as_ref(), &place, name), None);
        let day = codex.join("2026").join("12").join("02");
        std::fs::write(day.join(format!("rollout-2-{name}.jsonl")), "{}").unwrap();
        assert_eq!(
            record_path(harness("codex").as_ref(), &place, name),
            Some(day.join(format!("rollout-2-{name}.jsonl")))
        );
    }

    /// Codex's and Muse Code's sessions are named by a UUIDv7: its record is looked for only in
    /// the day folders around its time in UTC, the day before and after among them (a local day
    /// behind or ahead of UTC's), never in the rest of the tree.
    #[test]
    fn a_uuidv7_sessions_record_is_found_in_the_day_folders_around_its_time() {
        let tmp = tempfile::tempdir().unwrap();
        let place = RecordPlace { env: cf_harness::HostEnv::empty(tmp.path()), cwd: tmp.path(), launch_dir: None };
        // Begun at 2026-12-01T00:30:00Z: in UTC the 1st, the 30th of November a zone behind it.
        let ms: u64 = 1_796_085_000_000;
        let name = format!("{:08x}-{:04x}-7abc-8000-0123456789ab", ms >> 16, ms & 0xffff);
        let codex = cf_harness::by_id("codex").unwrap();
        let muse = cf_harness::by_id("muse").unwrap();
        let sessions = tmp.path().join(".codex").join("sessions");
        let muse_sessions = tmp.path().join(".local").join("share").join("muse").join("sessions");
        for (y, m, d) in [("2026", "11", "30"), ("2026", "12", "01"), ("2026", "12", "02")] {
            // Each in turn is the one it is in.
            let day = sessions.join(y).join(m).join(d);
            std::fs::create_dir_all(&day).unwrap();
            let file = day.join(format!("rollout-2026-{m}-{d}T00-00-00-{name}.jsonl"));
            std::fs::write(&file, "{}").unwrap();
            assert_eq!(record_path(codex.as_ref(), &place, &name), Some(file.clone()), "{y}-{m}-{d}");
            assert!(record_exists(codex.as_ref(), &place, &name));
            std::fs::remove_file(&file).unwrap();
            let session = muse_sessions.join(y).join(m).join(d).join(&name);
            std::fs::create_dir_all(&session).unwrap();
            let log = session.join("session.jsonl");
            std::fs::write(&log, "{}").unwrap();
            assert_eq!(record_path(muse.as_ref(), &place, &name), Some(log.clone()), "{y}-{m}-{d}");
            std::fs::remove_file(&log).unwrap();
        }
        // Two days off is not looked in: not found, and gone for sure.
        let far = sessions.join("2026").join("11").join("29");
        std::fs::create_dir_all(&far).unwrap();
        std::fs::write(far.join(format!("rollout-x-{name}.jsonl")), "{}").unwrap();
        assert_eq!(record_path(codex.as_ref(), &place, &name), None);
        assert!(!record_exists(codex.as_ref(), &place, &name));
        let why = record_text(codex.as_ref(), &place, &name, 100).unwrap_err().to_string();
        assert!(why.contains("2026/12/01") || why.contains("2026\\12\\01"), "{why}");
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

        // An unreadable sibling folder whose name cannot satisfy `ends_with`'s directory segment
        // leaves the lookup `Absent`; an unreadable folder matching that segment stays `Unsure`
        // (`T-132 #7`).
        let root = tmp.path().join("sessions");
        let other = root.join("other-session");
        let target = root.join("want-session");
        std::fs::create_dir_all(&other).unwrap();
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o000)).unwrap();
        let miss = find_under(&root, 1, "/want-session/session.jsonl");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o000)).unwrap();
        let blocked = find_under(&root, 1, "/want-session/session.jsonl");
        std::fs::set_permissions(&other, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(matches!(miss, Err(NotFound::Absent(_))), "{miss:?}");
        assert!(matches!(blocked, Err(NotFound::Unsure(_))), "{blocked:?}");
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

    /// A call that started a sub-agent is named before all that one wrote.
    #[test]
    fn whose_a_devin_tool_call_is_is_read_from_the_end_of_its_wire_log_or_further_back() {
        let tmp = tempfile::tempdir().unwrap();
        let log = tmp.path().join("devin-wire.jsonl");
        assert!(!own_agents_call(&log, "own"));
        let update = |id: &str, meta: &str| format!("{{\"update\":{{\"toolCallId\":\"{id}\",\"_meta\":{meta}}}}}\n");
        let of_a_sub_agent = r#"{"cognition.ai/subagent_context":{"parentAgentId":"fa590099"}}"#;
        let one_past_the_end = update("other", "{}").repeat(1 << 15);
        assert!(one_past_the_end.len() as u64 > LOG_END_MOST);
        std::fs::write(&log, update("own", "{}") + &one_past_the_end + &update("its", of_a_sub_agent)).unwrap();
        assert_eq!(["own", "its", "unsaid"].map(|id| own_agents_call(&log, id)), [true, false, false]);
    }

    /// Where Devin writes no wire log (`CHISEL_PURE_ACP_WIRE_LOG` not taken, or the file not
    /// there yet), its export alone names the conversation: the name is read from it, the record
    /// is there for that name and not for another (`A11-17`).
    #[test]
    fn devins_export_alone_names_its_conversation_where_no_wire_log_is_written() {
        let tmp = tempfile::tempdir().unwrap();
        let launch = tmp.path().join("launches/demo/w1");
        std::fs::create_dir_all(&launch).unwrap();
        let place =
            RecordPlace { env: cf_harness::HostEnv::empty(tmp.path()), cwd: tmp.path(), launch_dir: Some(&launch) };
        let devin = cf_harness::by_id("devin").unwrap();
        let log = devin.session_log(&launch).unwrap();
        assert!(log.ends_with("devin-wire.jsonl") && !log.exists());
        assert_eq!(name_in_log(devin.as_ref(), &launch), None);
        let export = tmp.path().join("launches/demo/w1.devin-conversation.json");
        std::fs::write(
            &export,
            r#"{"session_id": "quiet-heron", "steps": [{"source": "user", "message": "Hi.", "timestamp": "2026-12-03T13:59:09Z"}]}"#,
        )
        .unwrap();
        assert_eq!(name_in_record(devin.as_ref(), &place).as_deref(), Some("quiet-heron"));
        assert!(record_exists(devin.as_ref(), &place, "quiet-heron"));
        assert!(!record_exists(devin.as_ref(), &place, "other-session"));
        assert!(record_text(devin.as_ref(), &place, "quiet-heron", 1 << 20).is_ok());
    }

    /// Devin's record is one file beside the terminal's launch folder, whichever conversation it
    /// is of: one of another conversation is not read for this one, and one that cannot be read
    /// whole (half written, or its end only) is not read at all. Its own conversation's is; and
    /// its name is read from it, by the launch alone.
    #[test]
    fn a_record_that_names_its_conversation_is_read_only_for_that_one_and_only_whole() {
        let tmp = tempfile::tempdir().unwrap();
        let launch = tmp.path().join("launches/demo/chief");
        let place =
            RecordPlace { env: cf_harness::HostEnv::empty(tmp.path()), cwd: tmp.path(), launch_dir: Some(&launch) };
        let devin = cf_harness::all().into_iter().find(|harness| harness.id() == "devin").unwrap();
        let export = tmp.path().join("launches/demo/chief.devin-conversation.json");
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
    fn structured_assembler_covers_all_kinds_keeps_text_verbatim_and_cursor_paginates_without_dups_or_frame_overflow() {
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
            frozen: false,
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
        assert_eq!(all[1].text, "Check sk-live-abcdefghijklmnop1234");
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
            frozen: false,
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

    /// A search reads no compaction, in the window (`slice_items`) and in `cf4 history --find`
    /// (`sections_to_told` -> `found`) alike; the paged history keeps it (`BFR-06`).
    #[test]
    fn a_search_skips_compactions_that_paged_history_keeps() {
        let said = vec![SaidConversation {
            harness: "pi".to_owned(),
            conversation: "p-2".to_owned(),
            lines: vec![
                SaidLine {
                    id: 20,
                    who: Sayer::Summary,
                    text: "Summary: the parser was fixed.".to_owned(),
                    at_ms: Some(100),
                },
                SaidLine { id: 21, who: Sayer::Agent, text: "The parser is fixed.".to_owned(), at_ms: Some(110) },
            ],
            copied_at_ms: Some(120),
            frozen: false,
            missing: None,
        }];
        let sections = assemble("w1", 7, &[], &[now_on_pi()], &said, &[], &|_| String::new(), false);

        let (paged, _) = slice_items(&sections, None, None, Some(50), MAX_HISTORY_FRAME_BYTES);
        assert!(paged.iter().any(|item| item.kind == HistoryItemKind::Compaction));
        let (found, _) = slice_items(&sections, Some("parser"), None, Some(50), MAX_HISTORY_FRAME_BYTES);
        let kinds: Vec<HistoryItemKind> = found.iter().map(|item| item.kind).collect();
        assert_eq!(kinds, [HistoryItemKind::Notice, HistoryItemKind::Text]);

        let paged = sections_to_told(&sections, false);
        assert!(paged[0].entries.iter().any(|entry| entry.contains("Summary: the parser")), "{paged:?}");
        let searched = sections_to_told(&sections, true);
        assert!(searched[0].entries.iter().all(|entry| !entry.contains("Summary: the parser")), "{searched:?}");
        let pages = cf_engine::history::found("w1", &searched, "parser");
        assert!(pages[0].contains("The parser is fixed.") && !pages[0].contains("Summary:"), "{}", pages[0]);
    }

    /// The day folder `ms` is filed under, as `YYYY/MM/DD`.
    fn day_of(ms: u64) -> String {
        let (year, month, day) = cf_engine::history::utc_ymd(ms);
        format!("{year:04}/{month:02}/{day:02}")
    }

    fn scan_of(id: &str) -> SessionScan {
        cf_harness::by_id(id).and_then(|harness| harness.session_scan()).unwrap()
    }

    #[test]
    fn a_codex_thread_is_claimed_by_its_folder_only_when_unique_and_never_a_known_old_or_childs() {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project-a");
        let other = tmp.path().join("project-b");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::create_dir_all(&other).unwrap();
        let env = cf_harness::HostEnv::empty(&home);
        let codex = scan_of("codex");
        let now_ms = cf_base::time::Clock::now_ms(&cf_base::time::SystemClock);
        let day = home.join(".codex/sessions").join(day_of(now_ms));
        std::fs::create_dir_all(&day).unwrap();
        let fresh_ts = "2099-01-01T00:00:00Z";
        let old_ts = "2020-01-01T00:00:00Z";

        let write_rollout = |id: &str, cwd: &Path, ts: &str, extra: &str| {
            let path = day.join(format!("rollout-2026-12-06T20-00-00-{id}.jsonl"));
            let text = format!(
                "{{\"timestamp\":\"{ts}\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":{}{extra}}}}}\n",
                serde_json::to_string(&cwd.to_string_lossy().as_ref()).unwrap()
            );
            std::fs::write(path, text).unwrap();
        };
        let found = |others_unnamed: bool, known: &std::collections::HashSet<String>| {
            unclaimed_session(&codex, &env, Owner::Cwd(&project), now_ms, others_unnamed, known)
        };

        // Noise: wrong cwd, old session, and sub-agent rollout are all ignored.
        write_rollout("t-other", &other, fresh_ts, "");
        write_rollout("t-old", &project, old_ts, "");
        write_rollout("t-sub", &project, fresh_ts, r#","source":"subagent""#);
        let mut known = std::collections::HashSet::new();
        assert_eq!(found(false, &known), None);

        // Single matching root rollout -> captured cleanly; not while another unnamed Codex
        // terminal of the project could own it.
        write_rollout("t-one", &project, fresh_ts, "");
        assert_eq!(found(false, &known).as_deref(), Some("t-one"));
        assert_eq!(found(true, &known), None);

        // Second matching unclaimed rollout -> ambiguous, refuses to guess!
        write_rollout("t-two", &project, fresh_ts, "");
        assert_eq!(found(false, &known), None);

        // Once t-one is claimed by another pane/history row, t-two resolves uniquely.
        known.insert("t-one".to_owned());
        assert_eq!(found(false, &known).as_deref(), Some("t-two"));
    }

    #[test]
    fn a_muse_session_is_claimed_by_its_process_or_as_the_one_fresh_unclaimed_folder() {
        let uuidv7 = |ms: u64, tail: u16| {
            format!("{:08x}-{:04x}-7000-8000-00000000{:04x}", (ms >> 16) & 0xffff_ffff, ms & 0xffff, tail)
        };
        let tmp = tempfile::tempdir().unwrap();
        let env = cf_harness::HostEnv::empty(tmp.path());
        let muse = scan_of("muse");
        let launched_ms: u64 = 1_796_630_000_000;
        let day = tmp.path().join(".local/share/muse/sessions").join(day_of(launched_ms));
        std::fs::create_dir_all(&day).unwrap();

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
        let found = |pid: Option<u64>, others_unnamed: bool, known: &std::collections::HashSet<String>| {
            unclaimed_session(&muse, &env, Owner::Pid(pid), launched_ms, others_unnamed, known)
        };

        // Old session & nested subagent folder are ignored.
        make(&day.join(&old_id), "", Some("pid=4242\n"));
        make(&day.join(&old_id).join("subagent").join(&sub_id), "", Some("pid=4242\n"));
        let mut known = std::collections::HashSet::new();
        assert_eq!(found(Some(4242), false, &known), None);

        // Single fresh session with no readable PID (e.g. locked Windows `.session.lock`):
        // captured only when no other Muse pane on the host is unnamed.
        make(&day.join(&s1), "{\"retained_frame\":true}\n", None);
        assert_eq!(found(Some(4242), true, &known), None);
        assert_eq!(found(Some(4242), false, &known).as_deref(), Some(s1.as_str()));
        assert_eq!(found(None, true, &known), None);

        // Second fresh session with no PID -> ambiguous, refuses to guess.
        make(&day.join(&s2), "{\"retained_frame\":true}\n", None);
        assert_eq!(found(Some(4242), false, &known), None);

        // Exact `route_facts` PID match resolves cleanly even with multiple unnamed sessions.
        let rf = "{\"payload\":{\"kind\":\"route_facts\",\"record\":{\"pid\":4242}}}\n";
        std::fs::write(day.join(&s2).join("session.jsonl"), rf).unwrap();
        assert_eq!(found(Some(4242), true, &known).as_deref(), Some(s2.as_str()));

        // Claiming s2 leaves s1 unique again; `.session.lock` PID match also works.
        known.insert(s2);
        std::fs::write(day.join(&s1).join(".session.lock"), "pid=9001\n").unwrap();
        assert_eq!(found(Some(9001), true, &known).as_deref(), Some(s1.as_str()));
    }

    #[test]
    fn day_folders_before_the_day_ahead_of_a_launch_are_not_looked_into() {
        const DAY: u64 = 86_400_000;
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let project = tmp.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        let env = cf_harness::HostEnv::empty(&home);
        let codex = scan_of("codex");
        let sessions = home.join(".codex/sessions");
        // Just after a UTC midnight: the day before is a day of its own.
        let since_ms: u64 = 1_796_601_600_000 + 60_000;
        let made = |ms: u64| {
            let dir = sessions.join(day_of(ms));
            std::fs::create_dir_all(&dir).unwrap();
            dir
        };
        let (today, yesterday, two_days_ago) = (made(since_ms), made(since_ms - DAY), made(since_ms - 2 * DAY));
        let last_month = made(since_ms - 40 * DAY);
        let last_year = made(since_ms - 400 * DAY);
        assert_eq!(days_from(&sessions, since_ms - DAY), [yesterday.clone(), today.clone()]);
        assert!(!days_from(&sessions, since_ms - DAY)
            .iter()
            .any(|day| [&two_days_ago, &last_month, &last_year].contains(&day)));

        // A rollout that would match, filed in a day folder too old for it, is never looked at;
        // one filed the day before the launch (a clock west of UTC) is.
        let rollout = |dir: &Path, id: &str| {
            let text = format!(
                "{{\"timestamp\":\"2099-01-01T00:00:00Z\",\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":{}}}}}\n",
                serde_json::to_string(&project.to_string_lossy().as_ref()).unwrap()
            );
            std::fs::write(dir.join(format!("rollout-2026-12-06T20-00-00-{id}.jsonl")), text).unwrap();
        };
        let known = std::collections::HashSet::new();
        let found = || unclaimed_session(&codex, &env, Owner::Cwd(&project), since_ms, false, &known);
        rollout(&two_days_ago, "t-filed-long-ago");
        rollout(&last_year, "t-filed-last-year");
        assert_eq!(found(), None);
        rollout(&yesterday, "t-west-of-utc");
        assert_eq!(found().as_deref(), Some("t-west-of-utc"));
    }
}
