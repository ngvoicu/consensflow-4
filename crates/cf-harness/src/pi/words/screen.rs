//! Whether lines may hold a secret, and so are withheld whole: ConsensFlow 3's rule for a
//! screen, which it applies to a program's words as well. Where any line names a secret, none
//! of them is quoted, and no guess is made of where a secret ends. What a line can do to hide a
//! secret from a test of the line alone is what this looks at:
//!
//! - **A name or a token's prefix a line end cut in two.** The lines are looked at as they
//!   stand, and joined with nothing between them: `{"api_` / `key": "red` is `api_key` at the
//!   join, and `sk-` / `abcd…` is a token's beginning, which withholds the lines whatever follows
//!   it.
//! - **A URL's user and password a line end cut in two.** `https://alder:copper` /
//!   `willow@host`: a line end in or beside the user and password of a URL withholds the lines
//!   ([`splits_url_credentials`]); a URL whole on a line is masked where it stands.
//! - **A frame.** A program that draws a box puts `│`, `┃`, `|` and the box's edges at the ends
//!   of a line; they and the blanks beside them are taken off first ([`undecorated`]).
//! - **A key with no word to say so.** Lines of base64's characters and nothing else, as narrow
//!   as a window ([`holds_a_key`]): a line of forty or more; one of twelve or more that looks
//!   encoded, has a `/` in it or is one word of letters; two in a row that look encoded; two or
//!   more of twelve each and forty together, or three or more of eight; a line of one `=` or two.
//! - **A value in groups.** Four groups or more of four characters or more of base64 or hex,
//!   parted by one blank or one `-`, in a line or over lines ([`grouped`]), all of one length or
//!   each hex or encoded-looking; groups parted by any blanks where each is hex or looks encoded;
//!   a word of its own parted by `_`, `:` or `.` on the same terms ([`parted_word`]).
//! - **Words and nothing else.** Four words of four letters or more, two to a line at least, with
//!   nothing else on the line: a passphrase typed bare ([`bare_words`]).
//! - **Text in percent signs.** What it spells is looked at as well, as far as three passes
//!   ([`percent_levels`]); and a word written in percent signs for no reason a URL has
//!   ([`escapes_plainly`]).
//!
//! What this does not close: a value with its name out of sight that is a word of eleven letters
//! or fewer, a word with digits and symbols under twelve, or one word to a line; a passphrase
//! with a word of three letters in it; one escape alone. Nothing in their shape tells them from
//! the words and paths around them. A false alarm costs a quote; a miss costs a key.

use super::mask::{begins_a_token, has_url_credentials, names_a_value_in, url_credential_spans};
use super::secret::names_a_secret;

/// A line this long, of base64's characters alone, is a token or a key's body by itself.
const LONG: usize = 40;

/// A line this long that looks encoded is a key's body cropped by a window; lines this long, two
/// or more in a row, are a key's body together once they reach [`LONG`]; and lines
/// [`NARROW_ROW`] long, three or more in a row, where the window was narrower.
const BODY_ROW: usize = 12;
const NARROW_ROW: usize = 8;

/// The groups of a value in groups: four characters or more each, four of them or more.
const GROUP: usize = 4;
const GROUPS: usize = 4;

/// What a program draws at the ends of a line: bars, in the light, heavy and double kinds, and
/// the ASCII one.
const BARS: &str = "│┃║|";

/// What a program draws at the corners and edges of a box, and as its rules.
const EDGES: &str = "┌┐└┘├┤┬┴┼╭╮╯╰╔╗╚╝╠╣╦╩╬─━═";

/// Why lines are withheld.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Withheld {
    /// They name a secret, or begin a token of a known kind.
    Secret,
    /// They hold what may be a key, or a value in groups.
    Key,
}

/// Why `lines` may not be quoted, or none where they may.
pub(super) fn withheld(lines: &[&str]) -> Option<Withheld> {
    // Every line is looked at as it stands: a value that goes on over a line keeps no name on
    // the line it ends on.
    if lines.iter().any(|line| names_a_secret(line)) {
        return Some(Withheld::Secret);
    }
    let rows: Vec<&str> = lines
        .iter()
        .map(|line| undecorated(line))
        .filter(|row| row.chars().any(char::is_alphanumeric) || is_padding(row))
        .collect();
    // The lines again as one text: a name or a prefix a line end broke is whole at the join. And
    // with a blank between them, where each line begins as it did: a token's prefix after a line
    // that ends in a letter, and a scheme and its credential (`Basic` / `YTpi`).
    let joined = rows.concat();
    let spaced = rows.join(" ");
    if names_a_secret(&joined)
        || begins_a_token(&joined)
        || begins_a_token(&spaced)
        || splits_url_credentials(&rows, &joined)
    {
        return Some(Withheld::Secret);
    }
    // Text in percent signs says nothing to the tests above: what it spells is looked at too.
    for text in [&joined, &spaced] {
        for spelled in percent_levels(text) {
            if names_a_secret(&spelled) || begins_a_token(&spelled) || has_url_credentials(&spelled) {
                return Some(Withheld::Secret);
            }
        }
    }
    if holds_a_key(&rows) || grouped(&spaced) || bare_words(&rows) || escapes_plainly(&joined) || escapes_plainly(&spaced) {
        return Some(Withheld::Key);
    }
    None
}

/// Whether the end of a line falls in a URL's user and password, or at either side of them
/// (`https://alder:copper` / `willow@host`): the masker takes them out of a line that has all of
/// them, and neither line of this has, so nothing is left to take.
fn splits_url_credentials(rows: &[&str], joined: &str) -> bool {
    let mut ends = Vec::with_capacity(rows.len());
    let mut at = 0;
    for row in rows {
        at += row.len();
        ends.push(at);
    }
    url_credential_spans(joined)
        .into_iter()
        .any(|(from, to)| ends.iter().any(|end| (from..=to).contains(end)))
}

/// `text` with its `%XX` escapes spelled out, or none where it has none.
fn percent_decoded(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut spelled: Vec<u8> = Vec::with_capacity(bytes.len());
    let mut found = false;
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' {
            if let Some(byte) = bytes.get(at + 1..at + 3).and_then(hex_byte) {
                spelled.push(byte);
                found = true;
                at += 3;
                continue;
            }
        }
        spelled.push(bytes[at]);
        at += 1;
    }
    found.then(|| String::from_utf8_lossy(&spelled).into_owned())
}

/// How many times escapes are spelled out again: `%252D` is `%2D` after one pass and `-` after
/// two. Text that needs more is not an ordinary URL.
const PERCENT_LEVELS: usize = 3;

/// `text` with its escapes spelled out, and what that spells with its escapes spelled out, as
/// far as [`PERCENT_LEVELS`]: none where it has no escape.
fn percent_levels(text: &str) -> Vec<String> {
    let mut levels: Vec<String> = Vec::new();
    while levels.len() < PERCENT_LEVELS {
        match percent_decoded(levels.last().map_or(text, String::as_str)) {
            Some(spelled) => levels.push(spelled),
            None => break,
        }
    }
    levels
}

/// Whether a word of `text` is written in percent signs for no reason a URL has: two escapes or
/// more in it, one of them for a letter, a digit or `-`, `.`, `_`, `~` (which a URL never needs
/// to escape: `cobalt%2Dviolet%2Dindigo`), or an escaped sign with a pair of hex digits after it
/// (`%252D`). `%20`, `%2F`, `%3A` and `caf%C3%A9` are what a URL has. One escape alone is a
/// printf's (`%4d`).
fn escapes_plainly(text: &str) -> bool {
    text.split_whitespace().any(|word| {
        let bytes = word.as_bytes();
        let escapes: Vec<u8> = (0..bytes.len().saturating_sub(2))
            .filter(|&at| bytes[at] == b'%')
            .filter_map(|at| hex_byte(&bytes[at + 1..at + 3]))
            .collect();
        let nested = word.contains("%25")
            && bytes
                .windows(5)
                .any(|five| &five[..3] == b"%25" && hex_byte(&five[3..5]).is_some());
        nested
            || (escapes.len() >= 2
                && escapes
                    .iter()
                    .any(|byte| byte.is_ascii_alphanumeric() || b"-._~".contains(byte)))
    })
}

/// Whether `lines` have a credential's name with a value after it, **whatever the value is**:
/// `key: abc` is a key as much as `key: abcdefghijkl` is, and a value too short for the masker to
/// take for one is not a safe one. The lines are looked at as they stand joined by line ends,
/// joined with nothing and joined with a blank, so that a name a line end cut in two is whole at
/// the join, and as what they spell where they hold escapes.
pub(super) fn names_a_value(lines: &[&str]) -> bool {
    [lines.join("\n"), lines.concat(), lines.join(" ")].iter().any(|text| {
        std::iter::once(text.clone())
            .chain(percent_levels(text))
            .any(|text| names_a_value_in(&text))
    })
}

/// The byte two hex digits spell.
fn hex_byte(pair: &[u8]) -> Option<u8> {
    let high = char::from(*pair.first()?).to_digit(16)?;
    let low = char::from(*pair.get(1)?).to_digit(16)?;
    u8::try_from(high * 16 + low).ok()
}

/// A line without the frame a program drew round it, and the blanks beside the frame.
fn undecorated(row: &str) -> &str {
    row.trim_matches(|c: char| c.is_whitespace() || BARS.contains(c) || EDGES.contains(c))
}

/// Whether rows (the frames taken off) hold rows that may be a key's or a token's.
fn holds_a_key(rows: &[&str]) -> bool {
    // A row of one `=` or two is a key's last row, whatever stands beside it: the row before it
    // may be a body no shape of its own gives away (`abcdefghijklmnopqrstuvw`).
    if rows.iter().any(|row| is_padding(row)) {
        return true;
    }
    let mut run: Vec<&str> = Vec::new();
    for row in rows {
        if is_base64(row) {
            run.push(row);
        } else {
            if suspect(&run) {
                return true;
            }
            run.clear();
        }
    }
    suspect(&run)
}

/// Whether a run of rows of base64's characters (adjacent rows) may be a key.
fn suspect(run: &[&str]) -> bool {
    if run.iter().any(|row| row.len() >= LONG) {
        return true;
    }
    if run.iter().any(|row| is_a_body(row)) {
        return true;
    }
    if run.windows(2).any(|pair| pair.iter().all(|row| looks_encoded(row))) {
        return true;
    }
    // The rows but the last are as long as the window was wide; the last is what is left.
    let Some((_, body)) = run.split_last() else {
        return false;
    };
    let total: usize = run.iter().map(|row| row.len()).sum();
    total >= LONG
        && ((run.len() >= 2 && body.iter().all(|row| row.len() >= BODY_ROW))
            || (run.len() >= 3 && body.iter().all(|row| row.len() >= NARROW_ROW)))
}

/// A row of the padding of base64 alone: one `=` or two. A longer row of them is a rule that
/// draws a line across, which is chrome.
fn is_padding(row: &str) -> bool {
    row == "=" || row == "=="
}

/// A row of base64's characters and nothing else.
fn is_base64(row: &str) -> bool {
    !row.is_empty() && row.chars().all(is_base64_char)
}

fn is_base64_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '='
}

/// Whether a row of base64's characters, [`BODY_ROW`] long or more, may be a key's body cropped
/// by a window: it looks encoded, or it has a `/` in it (which a path a window wrapped has as
/// well), or it is one word of letters (`redgreenblue`, a value whose name is out of sight). A
/// row of digits alone is a number.
fn is_a_body(row: &str) -> bool {
    row.len() >= BODY_ROW
        && (looks_encoded(row) || row.contains('/') || row.chars().all(|c| c.is_ascii_alphabetic()))
}

/// Whether a row of base64's characters says by them that it is not a word: it has a `+` or an
/// `=`, a digit among letters, or a capital after a small letter. Not a `/`: two rows that have
/// one each are two paths a window wrapped (`src/lib`, `tests/it`).
fn looks_encoded(row: &str) -> bool {
    if row.contains(['+', '=']) {
        return true;
    }
    let letters = row.chars().any(|c| c.is_ascii_alphabetic());
    if letters && row.chars().any(|c| c.is_ascii_digit()) {
        return true;
    }
    let chars: Vec<char> = row.chars().collect();
    chars
        .windows(2)
        .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase())
}

/// How a group of a value in groups is parted from the one before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Gap {
    /// By one blank or one `-`.
    One,
    /// By blanks that are not one blank: a tab, or two blanks or more (a column).
    Blanks,
}

/// Whether `text` has a value in groups: a run of [`GROUPS`] groups or more of [`GROUP`]
/// characters or more of base64's, each parted from the next by one blank or one `-`, or by
/// blanks of any number where each group is hex or looks encoded. A run counts where its groups
/// are all of one length and parted by one character each, or where each group is hex or looks
/// encoded: the text of a sentence has neither. A word of its own parted by `_`, `:` or `.` is a
/// value in groups too ([`parted_word`]).
fn grouped(text: &str) -> bool {
    let mut run: Vec<(&str, Option<Gap>)> = Vec::new();
    for (token, parted_by) in tokens(text) {
        if token.len() < GROUP {
            run.clear();
            continue;
        }
        // A group goes on the run when one blank or `-`, or blanks, part it from the last; any
        // other gap (none at the start of the text, a word between, `_`, `, `) begins a run.
        if parted_by.is_none() {
            run.clear();
        }
        run.push((token, parted_by));
        if run.len() >= GROUPS {
            let last = &run[run.len() - GROUPS..];
            let one_each = last[1..].iter().all(|(_, gap)| *gap == Some(Gap::One));
            if last.iter().all(|(group, _)| is_grouped_value(group))
                || (one_each && last.iter().all(|(group, _)| group.len() == last[0].0.len()))
            {
                return true;
            }
        }
    }
    text.split_whitespace().any(parted_word)
}

/// Whether `word` (a run without a blank, the quotes, brackets, commas and points that stand
/// round it taken off) is a value in groups parted by `_`, `:`, `.` or `-` and nothing else:
/// [`GROUPS`] parts or more of [`GROUP`] characters or more of base64's, all of one length or
/// each hex or looking encoded (`abcd_efgh_ijkl_mnop`, `2001:0db8:85a3:0000:…`). Four short words
/// in the middle of a longer name are no run.
fn parted_word(word: &str) -> bool {
    let word = word.trim_matches(|c: char| !(is_base64_char(c) || "_:.-".contains(c)));
    let parts: Vec<&str> = word.split(['_', ':', '.', '-']).collect();
    parts.len() >= GROUPS
        && parts
            .iter()
            .all(|part| part.len() >= GROUP && part.chars().all(is_base64_char))
        && (parts.iter().all(|part| part.len() == parts[0].len()) || parts.iter().all(|part| is_grouped_value(part)))
}

/// The tokens of `text`, the longest runs of base64's characters, each with how it is parted from
/// the token before ([`Gap`]; none at the start of the text, nor where something else parts
/// them).
fn tokens(text: &str) -> Vec<(&str, Option<Gap>)> {
    let mut found = Vec::new();
    let mut open: Option<(usize, Option<Gap>)> = None;
    // The gap since the last token: how many characters, the last one, whether all are blank.
    let (mut count, mut last, mut blank) = (0usize, ' ', true);
    for (at, c) in text.char_indices() {
        if is_base64_char(c) {
            open.get_or_insert((
                at,
                match (count, last) {
                    (1, ' ' | '-') => Some(Gap::One),
                    (count, _) if count >= 1 && blank => Some(Gap::Blanks),
                    _ => None,
                },
            ));
            continue;
        }
        if let Some((from, parted_by)) = open.take() {
            found.push((&text[from..at], parted_by));
            (count, blank) = (0, true);
        }
        count += 1;
        last = c;
        blank &= c.is_whitespace();
    }
    if let Some((from, parted_by)) = open {
        found.push((&text[from..], parted_by));
    }
    found
}

/// Whether rows are words and nothing else: two words or more to a row, each of [`GROUP`]
/// letters or more and of letters alone, and [`GROUPS`] words in all over the rows in a row
/// (`correct horse` / `battery staple`). A passphrase typed bare has no name, no digit and no
/// length of its own to tell it by; a row that has a point, a comma or a word of three letters
/// in it is a sentence.
fn bare_words(rows: &[&str]) -> bool {
    let mut words = 0;
    for row in rows {
        let row_words: Vec<&str> = row.split_whitespace().collect();
        if row_words.len() >= 2
            && row_words
                .iter()
                .all(|word| word.chars().count() >= GROUP && word.chars().all(char::is_alphabetic))
        {
            words += row_words.len();
            if words >= GROUPS {
                return true;
            }
        } else {
            words = 0;
        }
    }
    false
}

/// Whether a group of a value in groups is hex, or looks encoded by a digit among letters, a `+`
/// or a capital after a small letter (not by a `/` or an `=`, which paths and `NAME=value` words
/// have).
fn is_grouped_value(group: &str) -> bool {
    if group.chars().all(|c| c.is_ascii_hexdigit()) {
        return true;
    }
    if group.contains('+') {
        return true;
    }
    let letters = group.chars().any(|c| c.is_ascii_alphabetic());
    if letters && group.chars().any(|c| c.is_ascii_digit()) {
        return true;
    }
    let chars: Vec<char> = group.chars().collect();
    chars
        .windows(2)
        .any(|pair| pair[0].is_ascii_lowercase() && pair[1].is_ascii_uppercase())
}
