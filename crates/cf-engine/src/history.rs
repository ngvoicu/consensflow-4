//! A Chief's or a lead's history: its conversations, the earlier ones and the one it is in, as
//! `cf4 history` pages them
//! (ConsensFlow 3's `handoff/pages.rs`). A page is no more than every harness's tool shows of a
//! command's output whole (Codex keeps about 10 KiB and 256 lines): the newest page first, each
//! page oldest first, an entry too long for one page cut into parts said to go on.

/// The most a page holds, its frame of words around it included.
pub const PAGE_BYTES: usize = 8_000;
pub const PAGE_LINES: usize = 200;
/// What a page's frame takes of that.
const FRAME_BYTES: usize = 600;
const FRAME_LINES: usize = 6;

/// "2026-12-02 10:01 UTC".
pub fn utc(ms: u64) -> String {
    let secs = ms / 1000;
    let (hour, minute) = ((secs % 86_400) / 3600, (secs % 3600) / 60);
    let (year, month, day) = utc_ymd(ms);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02} UTC")
}

/// "2026-12-02 10:01:09 UTC".
pub fn utc_seconds(ms: u64) -> String {
    let secs = ms / 1000;
    let (hour, minute, second) = ((secs % 86_400) / 3600, (secs % 3600) / 60, secs % 60);
    let (year, month, day) = utc_ymd(ms);
    format!("{year:04}-{month:02}-{day:02} {hour:02}:{minute:02}:{second:02} UTC")
}

/// The UTC day `ms` falls on: year, month, day.
pub fn utc_ymd(ms: u64) -> (i64, i64, i64) {
    let days = i64::try_from(ms / 1000 / 86_400).unwrap_or(0);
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
    (year, month, day)
}

/// "2026-12-02T10:01:09Z", with its milliseconds (".250") only where it has some: how a portable
/// spec writes its times, read back whole by [`utc_ms`].
pub fn utc_iso(ms: u64) -> String {
    let secs = ms / 1000;
    let (hour, minute, second) = ((secs % 86_400) / 3600, (secs % 3600) / 60, secs % 60);
    let (year, month, day) = utc_ymd(ms);
    let fraction = match ms % 1000 {
        0 => String::new(),
        millis => format!(".{millis:03}"),
    };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{fraction}Z")
}

const DAY_MS: i64 = 86_400_000;

/// The milliseconds since the epoch of a date (`2026-12-05`, its midnight in UTC) or an RFC 3339
/// time (`2026-12-05T14:30:00Z`, a fraction of a second and an offset like `+02:00` allowed; a
/// fraction past the milliseconds is cut). `None` for anything else, or a time before the epoch.
pub fn utc_ms(text: &str) -> Option<u64> {
    let text = text.trim();
    let (date, time) = match text.find(['T', 't', ' ']) {
        Some(at) => (&text[..at], Some(&text[at + 1..])),
        None => (text, None),
    };
    let mut parts = date.split('-');
    let (year, month, day) = (digits(parts.next()?, 4)?, digits(parts.next()?, 2)?, digits(parts.next()?, 2)?);
    if parts.next().is_some() || !(1..=12).contains(&month) || day < 1 || day > days_in(year, month) {
        return None;
    }
    let of_day = time.map_or(Some(0), ms_of_day)?;
    u64::try_from(days_from_civil(year, month, day) * DAY_MS + of_day).ok()
}

/// `HH:MM:SS[.fff]` and `Z` or an offset, as milliseconds into its day in UTC.
fn ms_of_day(time: &str) -> Option<i64> {
    let (clock, offset_ms) = match time.strip_suffix(['Z', 'z']) {
        Some(clock) => (clock, 0),
        None => {
            let (clock, offset) = time.split_at(time.rfind(['+', '-'])?);
            let (hours, minutes) = offset[1..].split_once(':')?;
            let (hours, minutes) = (digits(hours, 2)?, digits(minutes, 2)?);
            if hours > 23 || minutes > 59 {
                return None;
            }
            let sign = if offset.starts_with('-') { -1 } else { 1 };
            (clock, sign * (hours * 60 + minutes) * 60_000)
        }
    };
    let (whole, fraction) = clock.split_once('.').map_or((clock, None), |(whole, fraction)| (whole, Some(fraction)));
    let mut parts = whole.split(':');
    let (hour, minute, second) = (digits(parts.next()?, 2)?, digits(parts.next()?, 2)?, digits(parts.next()?, 2)?);
    if parts.next().is_some() || hour > 23 || minute > 59 || second > 59 {
        return None;
    }
    let millis = match fraction {
        None => 0,
        // The first three digits are the milliseconds; more are cut.
        Some(fraction) if !fraction.is_empty() && fraction.bytes().all(|b| b.is_ascii_digit()) => {
            fraction.bytes().chain(*b"00").take(3).fold(0, |millis, digit| millis * 10 + i64::from(digit - b'0'))
        }
        Some(_) => return None,
    };
    Some(((hour * 60 + minute) * 60 + second) * 1000 + millis - offset_ms)
}

/// `text` read as a number when it is exactly `count` ASCII digits.
fn digits(text: &str, count: usize) -> Option<i64> {
    (text.len() == count && text.bytes().all(|b| b.is_ascii_digit())).then(|| text.parse().ok())?
}

/// How many days `month` (from 1) of `year` has.
fn days_in(year: i64, month: i64) -> i64 {
    match month {
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// The days from the epoch to a day of the calendar (Howard Hinnant's `days_from_civil`).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let year = if month <= 2 { year - 1 } else { year };
    let era = year.div_euclid(400);
    let of_era = year - era * 400;
    let of_year = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    era * 146_097 + of_era * 365 + of_era / 4 - of_era / 100 + of_year - 719_468
}

/// One conversation as it is told: its heading, and what was said in it, oldest first,
/// one entry each (an entry may hold several lines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub heading: String,
    pub entries: Vec<String>,
}

/// The parts of a history as pages hold them, oldest first: a heading, or an entry, or a part of
/// one too long for a page. Such an entry is cut first into pieces of a line each, a line longer
/// than half a page cut on a character's end; the pieces then fill parts, each said to go on.
fn parts(conversations: &[Told]) -> Vec<String> {
    let room_bytes = PAGE_BYTES - FRAME_BYTES - 40;
    let room_lines = PAGE_LINES - FRAME_LINES - 2;
    let mut parts = Vec::new();
    for told in conversations {
        parts.push(told.heading.clone());
        for entry in &told.entries {
            if entry.len() <= room_bytes && entry.lines().count() <= room_lines {
                parts.push(entry.clone());
                continue;
            }
            let mut pieces = Vec::new();
            for line in entry.split_inclusive('\n') {
                let mut line = line;
                while line.len() > room_bytes / 2 {
                    let mut cut = room_bytes / 2;
                    while !line.is_char_boundary(cut) {
                        cut -= 1;
                    }
                    pieces.push(&line[..cut]);
                    line = &line[cut..];
                }
                pieces.push(line);
            }
            let mut part = String::new();
            let mut first = true;
            for piece in pieces {
                if !part.is_empty() && (part.len() + piece.len() > room_bytes || part.lines().count() + 1 > room_lines)
                {
                    parts.push(format!("{}\n(it goes on)", part.trim_end()));
                    part.clear();
                    first = false;
                }
                if part.is_empty() && !first {
                    part.push_str("(going on) ");
                }
                part.push_str(piece);
            }
            if !part.trim().is_empty() {
                parts.push(part.trim_end().to_owned());
            }
        }
    }
    parts
}

/// Packs parts, oldest first, into pages from the newest back: each page oldest first.
fn packed(parts: &[String]) -> Vec<Vec<String>> {
    let room_bytes = PAGE_BYTES - FRAME_BYTES;
    let room_lines = PAGE_LINES - FRAME_LINES;
    let mut pages: Vec<Vec<String>> = Vec::new();
    let mut page: Vec<String> = Vec::new();
    let (mut bytes, mut lines) = (0, 0);
    for part in parts.iter().rev() {
        let (b, l) = (part.len() + 2, part.lines().count().max(1) + 1);
        if !page.is_empty() && (bytes + b > room_bytes || lines + l > room_lines) {
            page.reverse();
            pages.push(std::mem::take(&mut page));
            (bytes, lines) = (0, 0);
        }
        page.push(part.clone());
        bytes += b;
        lines += l;
    }
    if !page.is_empty() {
        page.reverse();
        pages.push(page);
    }
    pages
}

fn framed(pages: Vec<Vec<String>>, top: impl Fn(usize, usize) -> String, more: &str) -> Vec<String> {
    let count = pages.len();
    pages
        .into_iter()
        .enumerate()
        .map(|(at, parts)| {
            let n = at + 1;
            let mut page = format!("{}\n\n{}", top(n, count), parts.join("\n\n"));
            if n < count {
                page.push_str(&format!("\n\nOlder: page {}{more}", n + 1));
            }
            page.push('\n');
            page
        })
        .collect()
}

/// The pages of `who`'s history: its conversations, oldest first, paged newest first.
/// With none, one page that says so.
pub fn pages(who: &str, conversations: &[Told]) -> Vec<String> {
    if conversations.is_empty() {
        return vec![format!("{who} has no earlier conversation: no Switch has ended one.\n")];
    }
    framed(
        packed(&parts(conversations)),
        |n, count| {
            let which = if n == 1 { "the most recent" } else { "older" };
            format!("The history of {who}, page {n} of {count}: {which}.")
        },
        "",
    )
}

/// What of `who`'s history holds `words`, any case: the entries that do, each under the heading
/// of its conversation's first line, paged as the history is.
pub fn found(who: &str, conversations: &[Told], words: &str) -> Vec<String> {
    let wanted = words.to_lowercase();
    let held: Vec<Told> = conversations
        .iter()
        .filter_map(|told| {
            let entries: Vec<String> =
                told.entries.iter().filter(|entry| entry.to_lowercase().contains(&wanted)).cloned().collect();
            (!entries.is_empty()).then(|| Told { heading: told.heading.clone(), entries })
        })
        .collect();
    if held.is_empty() {
        return vec![format!("Nothing in {who}'s history says \"{words}\".\n")];
    }
    framed(
        packed(&parts(&held)),
        |n, count| format!("What {who}'s history says of \"{words}\", page {n} of {count}."),
        " of this search",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn told(heading: &str, entries: &[&str]) -> Told {
        Told { heading: heading.to_owned(), entries: entries.iter().map(|entry| (*entry).to_owned()).collect() }
    }

    #[test]
    fn a_time_is_told_as_a_date_and_a_minute_in_utc() {
        assert_eq!(utc(0), "1970-01-01 00:00 UTC");
        assert_eq!(utc(1_764_672_060_000), "2025-12-02 10:41 UTC");
        assert_eq!(utc(951_782_400_000), "2000-02-29 00:00 UTC");
    }

    #[test]
    fn a_time_is_told_with_seconds_in_utc() {
        assert_eq!(utc_seconds(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc_seconds(1_764_672_069_999), "2025-12-02 10:41:09 UTC");
        assert_eq!(utc_seconds(951_782_459_000), "2000-02-29 00:00:59 UTC");
    }

    #[test]
    fn a_spec_time_is_written_in_rfc_3339_and_read_back_whole() {
        assert_eq!(utc_iso(1_764_672_069_000), "2025-12-02T10:41:09Z");
        assert_eq!(utc_iso(1_764_672_069_007), "2025-12-02T10:41:09.007Z");
        for ms in [0, 951_782_400_000, 1_764_672_069_000, 1_764_672_069_250, 1_797_000_000_123] {
            assert_eq!(utc_ms(&utc_iso(ms)), Some(ms), "{ms}");
        }
        // A date is its midnight in UTC; a time may take a fraction, an offset, or a space.
        assert_eq!(utc_ms("2000-02-29"), Some(951_782_400_000));
        assert_eq!(utc_ms(" 2025-12-02 "), Some(1_764_633_600_000));
        assert_eq!(utc_ms("2025-12-02t10:41:09.25z"), Some(1_764_672_069_250));
        assert_eq!(utc_ms("2025-12-02 10:41:09.123456Z"), Some(1_764_672_069_123));
        assert_eq!(utc_ms("2025-12-02T12:41:09+02:00"), Some(1_764_672_069_000));
        assert_eq!(utc_ms("2025-12-02T05:41:09-05:00"), Some(1_764_672_069_000));
        for not_a_time in [
            "",
            "2025-12",
            "2025-12-2",
            "25-12-02",
            "2025-13-01",
            "2025-02-29",
            "2025-12-02T10:41Z",
            "2025-12-02T10:41:09",
            "2025-12-02T24:00:00Z",
            "2025-12-02T10:41:60Z",
            "2025-12-02T10:41:09.Z",
            "2025-12-02T10:41:09.a€Z",
            "2025-12-02T10:41:09+2:00",
            "2025-12-02T10:41:09Z junk",
            "1970-01-01T00:00:00+01:00",
            "yesterday",
        ] {
            assert_eq!(utc_ms(not_a_time), None, "{not_a_time:?}");
        }
    }

    #[test]
    fn a_short_history_is_one_page_oldest_first() {
        let pages = pages(
            "lead1",
            &[told("── first ──", &["The person: hi", "lead1: hello"]), told("── second ──", &["The person: again"])],
        );
        assert_eq!(pages.len(), 1);
        assert_eq!(
            pages[0],
            "The history of lead1, page 1 of 1: the most recent.\n\n── first ──\n\nThe person: hi\n\nlead1: hello\n\n── second ──\n\nThe person: again\n"
        );
    }

    #[test]
    fn a_long_history_is_paged_newest_first_each_page_whole_and_under_the_bounds() {
        let entries: Vec<String> = (0..400).map(|n| format!("The person: entry {n:03} {}", "x".repeat(60))).collect();
        let refs: Vec<&str> = entries.iter().map(String::as_str).collect();
        let pages = pages("the Chief", &[told("── one ──", &refs)]);
        assert!(pages.len() > 2, "{}", pages.len());
        for page in &pages {
            assert!(
                page.len() <= PAGE_BYTES && page.lines().count() <= PAGE_LINES,
                "{} bytes, {} lines",
                page.len(),
                page.lines().count()
            );
        }
        assert!(pages[0].starts_with(&format!("The history of the Chief, page 1 of {}: the most recent.", pages.len())));
        assert!(pages[0].contains("entry 399") && pages[0].trim_end().ends_with("Older: page 2"));
        let last = pages.last().unwrap();
        assert!(last.contains("── one ──") && last.contains("entry 000") && !last.contains("Older:"));
        // Every entry is on exactly one page, and in order across them from the last page up.
        let all: String = pages.iter().rev().cloned().collect();
        let at: Vec<usize> = (0..400).map(|n| all.find(&format!("entry {n:03} ")).unwrap()).collect();
        assert!(at.windows(2).all(|two| two[0] < two[1]));
    }

    #[test]
    fn an_entry_too_long_for_a_page_is_cut_into_parts_said_to_go_on() {
        let long = format!("lead1: {}", "word ".repeat(4_000));
        let pages = pages("lead1", &[told("── one ──", &[&long])]);
        assert!(pages.len() >= 3);
        for page in &pages {
            assert!(page.len() <= PAGE_BYTES && page.lines().count() <= PAGE_LINES);
        }
        assert!(
            pages.iter().any(|page| page.contains("(it goes on)"))
                && pages.iter().any(|page| page.contains("(going on)"))
        );
        let lines = format!("lead1: {}", "a line\n".repeat(500));
        for page in pages_of(&lines) {
            assert!(page.lines().count() <= PAGE_LINES, "{}", page.lines().count());
        }
    }

    fn pages_of(entry: &str) -> Vec<String> {
        pages("lead1", &[told("── one ──", &[entry])])
    }

    #[test]
    fn a_find_says_the_entries_that_hold_the_words_any_case_under_their_heading() {
        let history = [
            told("── first ──", &["The person: Use the word HI.", "lead1: done"]),
            told("── second ──", &["The person: no"]),
        ];
        let found = found("lead1", &history, "hi");
        assert_eq!(
            found,
            ["What lead1's history says of \"hi\", page 1 of 1.\n\n── first ──\n\nThe person: Use the word HI.\n"]
        );
        assert_eq!(super::found("lead1", &history, "absent"), ["Nothing in lead1's history says \"absent\".\n"]);
        assert_eq!(pages("lead1", &[]), ["lead1 has no earlier conversation: no Switch has ended one.\n"]);
    }
}
