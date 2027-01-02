//! A standing seat's history: its conversations, the earlier ones and the one it is in, as
//! `cf4 history` pages them
//! (ConsensFlow 3's `handoff/pages.rs`). A page is no more than every harness's tool shows of a
//! command's output whole (Codex keeps about 10 KiB and 256 lines): the newest page first, each
//! page oldest first, an entry too long for one page cut into parts said to go on.

use std::borrow::Borrow;

use cf_ledger::SaidLine;

/// The most a page holds, its frame of words around it included.
pub(crate) const PAGE_BYTES: usize = 8_000;
pub(crate) const PAGE_LINES: usize = 200;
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
/// spec writes its times.
pub(crate) fn utc_iso(ms: u64) -> String {
    let secs = ms / 1000;
    let (hour, minute, second) = ((secs % 86_400) / 3600, (secs % 3600) / 60, secs % 60);
    let (year, month, day) = utc_ymd(ms);
    let fraction = match ms % 1000 {
        0 => String::new(),
        millis => format!(".{millis:03}"),
    };
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}{fraction}Z")
}

/// One conversation as it is told: its heading, and what was said in it, oldest first,
/// one entry each (an entry may hold several lines).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Told {
    pub heading: String,
    pub entries: Vec<String>,
}

/// What a harness's record (`terminal`) and the board (`board`) hold of one conversation, as one, by time. An entry
/// of the record without a time goes with the one before it (Grok times what it was asked, not its replies); a
/// record without any comes first, and the board's words after it.
pub fn merged<T>(terminal: Vec<(Option<u64>, T)>, mut board: Vec<(u64, T)>) -> Vec<T> {
    board.sort_by_key(|(at, _)| *at);
    let mut board = board.into_iter().peekable();
    let mut merged = Vec::new();
    let mut said_at = None;
    for (at, entry) in terminal {
        said_at = at.or(said_at);
        while let Some((_, earlier)) = board.next_if(|(written, _)| said_at.is_some_and(|said| *written < said)) {
            merged.push(earlier);
        }
        merged.push(entry);
    }
    merged.extend(board.map(|(_, entry)| entry));
    merged
}

/// One time a member was in a conversation, which it may leave and take up again.
#[derive(Debug, Clone, Copy)]
pub struct Stay {
    /// None where it was not written down.
    pub began_at_ms: Option<u64>,
    /// None while it goes on.
    pub ended_at_ms: Option<u64>,
}

/// The `lines` copied of one conversation, each with the one of `stays` in it, oldest first, that it was said
/// in. A line without a time goes with the one before it.
pub fn by_stay<L: Borrow<SaidLine>>(lines: impl IntoIterator<Item = L>, stays: &[Stay]) -> Vec<Vec<L>> {
    let ends: Vec<(u64, u64)> = stays
        .windows(2)
        .map(|pair| {
            let ended = pair[0].ended_at_ms.unwrap_or(u64::MAX);
            let split = pair[1].began_at_ms.filter(|began| *began > ended).unwrap_or(ended.saturating_add(1));
            // Some harnesses (Devin) give times in whole seconds. Where the second `split` is in began after
            // the stay ended, a line of that second is the next one's.
            let second = split - split % 1000;
            (split, if second > ended { second } else { split })
        })
        .collect();
    let mut by_stay: Vec<Vec<L>> = stays.iter().map(|_| Vec::new()).collect();
    let mut stay = 0;
    for line in lines {
        if let Some(at) = line.borrow().at_ms {
            let in_seconds = at > 0 && at % 1000 == 0;
            stay = ends
                .iter()
                .position(|&(split, second)| at < if in_seconds { second } else { split })
                .unwrap_or(ends.len());
        }
        by_stay[stay].push(line);
    }
    by_stay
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
    use cf_ledger::Sayer;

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
    fn a_spec_time_is_written_in_rfc_3339() {
        assert_eq!(utc_iso(0), "1970-01-01T00:00:00Z");
        assert_eq!(utc_iso(1_764_672_069_000), "2025-12-02T10:41:09Z");
        assert_eq!(utc_iso(1_764_672_069_007), "2025-12-02T10:41:09.007Z");
        assert_eq!(utc_iso(1_764_672_069_250), "2025-12-02T10:41:09.250Z");
    }

    #[test]
    fn the_boards_words_go_in_by_time_or_after_a_record_without_any() {
        let board = || vec![(30, "b30"), (10, "b10"), (20, "b20")];
        let timed = vec![(Some(5), "t5"), (Some(20), "t20"), (Some(25), "t25")];
        assert_eq!(merged(timed, board()), ["t5", "b10", "t20", "b20", "t25", "b30"]);
        // An entry without a time goes with the one before it, and the first with none before the board's.
        let some = vec![(None, "t"), (Some(15), "t15"), (None, "after t15"), (Some(25), "t25"), (None, "after t25")];
        let by_time = ["t", "b10", "t15", "after t15", "b20", "t25", "after t25", "b30"];
        assert_eq!(merged(some, board()), by_time);
        assert_eq!(merged(vec![(None, "t"), (None, "u")], board()), ["t", "u", "b10", "b20", "b30"]);
        assert_eq!(merged(Vec::new(), board()), ["b10", "b20", "b30"]);
    }

    #[test]
    fn a_line_goes_with_the_stay_it_was_said_in() {
        let stay = |began_at_ms, ended_at_ms| Stay { began_at_ms, ended_at_ms };
        let split = |stays: &[Stay], times: &[Option<u64>]| -> Vec<Vec<Option<u64>>> {
            let lines = times.iter().map(|&at_ms| SaidLine { id: 0, who: Sayer::Person, text: String::new(), at_ms });
            by_stay(lines, stays).iter().map(|lines| lines.iter().map(|line| line.at_ms).collect()).collect()
        };
        let times = [Some(900), Some(2_001), None, Some(2_500), Some(4_200), None];
        let left_twice = [stay(Some(1_000), Some(2_001)), stay(Some(2_500), Some(4_000)), stay(None, None)];
        let [first, second, third] = [vec![Some(900), Some(2_001), None], vec![Some(2_500)], vec![Some(4_200), None]];
        assert_eq!(split(&left_twice, &times), [first, second, third]);
        // In whole seconds: the second the next one began in is that one's, where the one before had ended by then.
        let times = [Some(2_999), Some(3_000), Some(3_400)];
        let began_in = |ended| [stay(None, Some(ended)), stay(Some(3_300), None)];
        assert_eq!(split(&began_in(2_500), &times), [vec![Some(2_999)], vec![Some(3_000), Some(3_400)]]);
        assert_eq!(split(&began_in(3_200), &times), [vec![Some(2_999), Some(3_000)], vec![Some(3_400)]]);
        assert_eq!(split(&left_twice[..1], &times), [times.to_vec()]);
    }

    #[test]
    fn a_short_history_is_one_page_oldest_first() {
        let pages = pages(
            "chief",
            &[told("── first ──", &["The person: hi", "chief: hello"]), told("── second ──", &["The person: again"])],
        );
        assert_eq!(pages.len(), 1);
        assert_eq!(
            pages[0],
            "The history of chief, page 1 of 1: the most recent.\n\n── first ──\n\nThe person: hi\n\nchief: hello\n\n── second ──\n\nThe person: again\n"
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
        let long = format!("chief: {}", "word ".repeat(4_000));
        let pages = pages("chief", &[told("── one ──", &[&long])]);
        assert!(pages.len() >= 3);
        for page in &pages {
            assert!(page.len() <= PAGE_BYTES && page.lines().count() <= PAGE_LINES);
        }
        assert!(
            pages.iter().any(|page| page.contains("(it goes on)"))
                && pages.iter().any(|page| page.contains("(going on)"))
        );
        let lines = format!("chief: {}", "a line\n".repeat(500));
        for page in pages_of(&lines) {
            assert!(page.lines().count() <= PAGE_LINES, "{}", page.lines().count());
        }
    }

    fn pages_of(entry: &str) -> Vec<String> {
        pages("chief", &[told("── one ──", &[entry])])
    }

    #[test]
    fn a_find_says_the_entries_that_hold_the_words_any_case_under_their_heading() {
        let history = [
            told("── first ──", &["The person: Use the word HI.", "counsel: done"]),
            told("── second ──", &["The person: no"]),
        ];
        let found = found("chief", &history, "hi");
        assert_eq!(
            found,
            ["What chief's history says of \"hi\", page 1 of 1.\n\n── first ──\n\nThe person: Use the word HI.\n"]
        );
        assert_eq!(super::found("chief", &history, "absent"), ["Nothing in chief's history says \"absent\".\n"]);
        assert_eq!(pages("chief", &[]), ["chief has no earlier conversation: no Switch has ended one.\n"]);
    }
}
