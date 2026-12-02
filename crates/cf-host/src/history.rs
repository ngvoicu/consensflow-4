//! `cf4 history`: a Chief's or a lead's earlier conversations, each ended by a Switch, told from
//! each harness's own record of it (what the person typed and what the agent said), with what
//! was written to and by it on the board in the same while (which a record holds only as the
//! board's pointer line and the output of `cf4 inbox`). Only the record of a conversation the
//! board kept, by the harness's own name for it, is looked for; none of the person's harness
//! settings is read. No tool output, no thinking. An entry that may hold a credential is
//! withheld whole, and said to be.

use std::io::{Read as _, Seek as _, SeekFrom};
use std::path::{Path, PathBuf};

use cf_base::env::Env;
use cf_engine::history::Told;
use cf_harness::record::{Entry, RecordAt, RecordPlace, Who};
use cf_harness::Harness;
use cf_ledger::{EarlierConversation, Message, Party};
use cf_proto::board::{message_label, task_label};

/// The most of a record that is read: its end.
const READ_MOST: u64 = 4 * 1024 * 1024;
/// The most files and folders looked at for one record.
const LOOK_MOST: usize = 50_000;
/// The most of a board message told in a history.
const MESSAGE_MOST: usize = 600;

/// The folders records are looked for in: each as the environment names it, else its default.
pub struct Folders {
    pub home: PathBuf,
    pub claude_config: PathBuf,
    pub codex_home: PathBuf,
    pub pi_sessions: PathBuf,
    pub data_home: PathBuf,
}

impl Folders {
    pub fn of(env: &Env) -> Option<Self> {
        let home = env.path("HOME").or_else(|| env.path("USERPROFILE"))?;
        Some(Self {
            claude_config: env.path("CLAUDE_CONFIG_DIR").unwrap_or_else(|| home.join(".claude")),
            codex_home: env.path("CODEX_HOME").unwrap_or_else(|| home.join(".codex")),
            pi_sessions: env.path("PI_CODING_AGENT_SESSION_DIR").unwrap_or_else(|| home.join(".pi/agent/sessions")),
            data_home: env.path("XDG_DATA_HOME").unwrap_or_else(|| home.join(".local/share")),
            home,
        })
    }

    pub fn place<'a>(&'a self, cwd: &'a Path) -> RecordPlace<'a> {
        RecordPlace {
            home: &self.home,
            claude_config: Some(&self.claude_config),
            codex_home: Some(&self.codex_home),
            pi_sessions: Some(&self.pi_sessions),
            data_home: Some(&self.data_home),
            cwd,
        }
    }
}

/// The one file under `dir`, at most `depth` folders down, whose path ends with `ends_with`.
fn find_under(dir: &Path, depth: usize, ends_with: &str) -> Result<PathBuf, String> {
    let mut looked = 0;
    let mut folders = vec![(dir.to_path_buf(), 0)];
    let mut compressed = false;
    while let Some((folder, down)) = folders.pop() {
        let Ok(entries) = std::fs::read_dir(&folder) else { continue };
        for entry in entries.flatten() {
            looked += 1;
            if looked > LOOK_MOST {
                return Err(format!("its record was not found: more than {LOOK_MOST} files under {}", dir.display()));
            }
            let path = entry.path();
            let shown = path.to_string_lossy().replace('\\', "/");
            if shown.ends_with(ends_with) && path.is_file() {
                return Ok(path);
            }
            if shown.ends_with(&format!("{ends_with}.zst")) {
                compressed = true;
            }
            if down < depth && entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                folders.push((path, down + 1));
            }
        }
    }
    if compressed {
        return Err("its record is compressed: not read".to_owned());
    }
    Err(format!("its record was not found under {}", dir.display()))
}

/// A record's text: all of it, or its end, with whether its front was left out.
fn read_end(path: &Path) -> Result<(String, bool), String> {
    let mut file = std::fs::File::open(path).map_err(|e| format!("its record could not be read: {e}"))?;
    let size = file.metadata().map(|meta| meta.len()).unwrap_or(0);
    let cut = size > READ_MOST;
    if cut {
        file.seek(SeekFrom::Start(size - READ_MOST)).map_err(|e| format!("its record could not be read: {e}"))?;
    }
    let mut bytes = Vec::new();
    file.take(READ_MOST).read_to_end(&mut bytes).map_err(|e| format!("its record could not be read: {e}"))?;
    Ok((String::from_utf8_lossy(&bytes).into_owned(), cut))
}

/// What a harness's record of one conversation says, or why nothing of it can be read.
fn entries_of(harness: Option<&dyn Harness>, place: &RecordPlace<'_>, earlier: &EarlierConversation) -> Result<(Vec<Entry>, bool), String> {
    let Some(harness) = harness else {
        return Err(format!("this host runs no harness named {}", earlier.harness));
    };
    let Some(name) = earlier.name.as_deref() else {
        return Err("its harness had not named it: no record of it can be looked for".to_owned());
    };
    let path = match harness.record_at(place, name)? {
        RecordAt::File(path) => {
            if !path.is_file() {
                return Err(format!("its record was not found: {}", path.display()));
            }
            path
        }
        RecordAt::Under { dir, depth, path_ends_with } => find_under(&dir, depth, &path_ends_with)?,
    };
    let (text, cut) = read_end(&path)?;
    Ok((harness.record_entries(&text), cut))
}

/// "2026-12-02 10:01 UTC".
pub fn utc(ms: u64) -> String {
    let secs = ms / 1000;
    let days = i64::try_from(secs / 86_400).unwrap_or(0);
    let (hour, minute) = ((secs % 86_400) / 3600, (secs % 3600) / 60);
    // Days since 1970-01-01 to a date (Howard Hinnant's civil_from_days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// One entry, as a history tells it; withheld whole where it may hold a credential.
fn told_entry(who: &str, entry: &Entry) -> String {
    let label = match entry.who {
        Who::Person => "The person".to_owned(),
        Who::Agent => who.strip_prefix("the ").map_or_else(|| who.to_owned(), |rest| format!("The {rest}")),
        Who::Summary => "A summary its harness wrote".to_owned(),
    };
    let text = entry.text.trim();
    if cf_harness::models::may_hold_a_credential(text) {
        return format!("{label}: (withheld: it may hold a credential)");
    }
    format!("{label}: {text}")
}

/// A message on the board to or from the coordinator, as a history tells it.
fn told_message(member_id: i64, message: &Message, name_of: &dyn Fn(Party) -> String) -> String {
    let (from, to) = (name_of(message.from), name_of(message.to));
    let about = message.task_id.map(|task| format!(" on {}", task_label(task))).unwrap_or_default();
    let mut body: String = message.body.chars().take(MESSAGE_MOST).collect();
    if message.body.chars().count() > MESSAGE_MOST {
        body.push_str(" …");
    }
    let way = if message.to == Party::Member(member_id) { format!("from {from}") } else { format!("to {to}") };
    let line = format!("On the board, {} {way}{about}:", message_label(message.id));
    if cf_harness::models::may_hold_a_credential(&body) {
        return format!("{line} (withheld: it may hold a credential)");
    }
    format!("{line} {body}")
}

/// A coordinator's earlier conversations, oldest first, as `cf4 history` tells them: a heading
/// each (on what, from when to when, whether its turn was cut off, and why nothing of it is
/// told where nothing can be), then what was said in it and what was written on the board,
/// in order of time where its record has times, else the board's after its record's.
pub fn told(
    who: &str,
    member_id: i64,
    earlier: &[EarlierConversation],
    harness_of: &dyn Fn(&str) -> Option<std::sync::Arc<dyn Harness>>,
    place: &RecordPlace<'_>,
    messages: &[Message],
    name_of: &dyn Fn(Party) -> String,
) -> Vec<Told> {
    let mut oldest_first: Vec<&EarlierConversation> = earlier.iter().collect();
    oldest_first.sort_by_key(|one| one.ended_at_ms);
    let mut since = 0;
    let mut told = Vec::new();
    for one in oldest_first {
        let on = match (one.model.as_deref(), one.effort.as_deref()) {
            (Some(model), Some(effort)) => format!("{} ({model} · {effort})", one.harness),
            (Some(model), None) => format!("{} ({model})", one.harness),
            _ => one.harness.clone(),
        };
        let when = match one.began_at_ms {
            Some(began) => format!("{} to {}", utc(began), utc(one.ended_at_ms)),
            None => format!("ended {}", utc(one.ended_at_ms)),
        };
        let cut = if one.cut { "; its last turn was cut off" } else { "" };
        let mut heading = format!("── {who} on {on}, {when}{cut} ──");
        // Every message to or from it is told in one conversation: the one that ended next after
        // it was written (the hand-over that began a conversation is its first).
        let board: Vec<(u64, String)> = messages
            .iter()
            .filter(|message| {
                (message.to == Party::Member(member_id) || message.from == Party::Member(member_id))
                    && message.created_at_ms >= since
                    && message.created_at_ms < one.ended_at_ms
            })
            .map(|message| (message.created_at_ms, told_message(member_id, message, name_of)))
            .collect();
        let harness = harness_of(&one.harness);
        let mut entries: Vec<(Option<u64>, String)> = match entries_of(harness.as_deref(), place, one) {
            Ok((entries, front_cut)) => {
                if front_cut {
                    heading.push_str(&format!("\n(its record's first part is left out: only its last {} MiB is read)", READ_MOST / (1024 * 1024)));
                }
                entries
                    .iter()
                    // The board's pointer, typed into its prompt, is not the person's words.
                    .filter(|entry| !(entry.who == Who::Person && entry.text.trim() == cf_engine::text::POINTER))
                    .map(|entry| (entry.at_ms, told_entry(who, entry)))
                    .collect()
            }
            Err(why) => {
                heading.push_str(&format!("\n(nothing of what was said in it is told: {why})"));
                Vec::new()
            }
        };
        if !entries.is_empty() && entries.iter().all(|(at, _)| at.is_some()) {
            entries.extend(board.into_iter().map(|(at, line)| (Some(at), line)));
            entries.sort_by_key(|(at, _)| *at);
        } else {
            entries.extend(board.into_iter().map(|(at, line)| (Some(at), line)));
        }
        told.push(Told { heading, entries: entries.into_iter().map(|(_, line)| line).collect() });
        since = one.ended_at_ms;
    }
    told
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_is_told_as_a_date_and_a_minute_in_utc() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_764_672_060_000), "2025-12-02 10:41 UTC");
        assert_eq!(utc(951_782_400_000), "2000-02-29 00:00 UTC");
    }

    #[test]
    fn a_record_is_found_under_its_folder_by_its_exact_name_and_a_compressed_one_is_said() {
        let tmp = tempfile::tempdir().unwrap();
        let day = tmp.path().join("2026/12/02");
        std::fs::create_dir_all(&day).unwrap();
        std::fs::write(day.join("rollout-1-abc.jsonl"), "{}").unwrap();
        std::fs::write(day.join("rollout-1-abcd.jsonl"), "{}").unwrap();
        std::fs::write(day.join("rollout-2-old.jsonl.zst"), "").unwrap();
        assert_eq!(find_under(tmp.path(), 3, "-abc.jsonl").unwrap(), day.join("rollout-1-abc.jsonl"));
        assert_eq!(find_under(tmp.path(), 3, "-old.jsonl").unwrap_err(), "its record is compressed: not read");
        assert!(find_under(tmp.path(), 2, "-abc.jsonl").unwrap_err().starts_with("its record was not found under"));
    }

    #[test]
    fn only_the_end_of_a_long_record_is_read_and_that_is_said() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("r.jsonl");
        std::fs::write(&path, "x".repeat(usize::try_from(READ_MOST).unwrap() + 10)).unwrap();
        let (text, cut) = read_end(&path).unwrap();
        assert!(cut && text.len() == usize::try_from(READ_MOST).unwrap());
        std::fs::write(&path, "short").unwrap();
        assert_eq!(read_end(&path).unwrap(), ("short".to_owned(), false));
    }
}
