//! The reason Pi's model list failed, as it may be kept and told: screened as ConsensFlow 3
//! screens a program's words.
//!
//! A reason is ConsensFlow's own description and, after [`IT_SAID`], the words of Pi, which
//! loads code of the person's (its extensions and packages): what its error stream held, or the
//! `error` of its refusal. Those words can carry what the program was given (an extension's error
//! that echoes a header, a package's URL).
//!
//! **A reason with no mark is ConsensFlow's own, and is only masked** ([`mask`]): it holds no
//! words of a program.
//!
//! **The words after the mark are screened whole, and cut after.** Line by line, a value that ran
//! over lines had its first line withheld and the rest quoted, and a cut to the last lines made
//! before the look took the line that named a credential and left the lines of its value. So the
//! block is taken as one text, **every line of it, a stack frame among them** (`at password:
//! correct (native)` is a frame by its shape and the label of the lines below it by its words),
//! and if anything in it may hold a credential, **none of it is quoted** and [`WORDS_WITHHELD`]
//! stands in its place. A frame ([`is_frame`]: `at fn (file:1:2)`, `at file:1:2`, `at fn
//! (<anonymous>)`; prose that begins with `at` is none) is set aside from what is quoted, not from
//! what is looked at; the lines that are no frame are looked at on their own as well, for a name
//! or a token a line end cut in two around a frame is whole only without it. The description
//! before the mark and the exit code in it are kept. Only a
//! block that passed is cut, to its last [`QUOTE_LINES`] lines that are no frame within
//! [`QUOTE_CHARS`] characters, and masked.
//!
//! What may hold a credential is the rule for lines as one text ([`screen::withheld`]: a word
//! that names a secret on any line, a token's beginning, a key's body, a value in groups,
//! whatever a line end does to them) and a credential's name with a value after it **whatever the
//! value is** ([`screen::names_a_value`]: `key: abc`, `"secret": "a b"`, `API_KEY=…`, `token:` and
//! the value below, in any case). The cost is the blocks that name a credential and hold none
//! (`Invalid key: expected string`, `OPENAI_API_KEY is not set`): they are left out whole, and
//! [`WORDS_WITHHELD`] says where to read them. No list of harmless hints is kept: a hint and a
//! block that holds a secret differ in where their words came from, which text does not show.
//! Nothing before the first mark can be a program's, so a forged mark among its words only makes
//! the block longer.

mod mask;
mod screen;
mod secret;

use cf_proto::models::{words_withheld, IT_SAID};

use mask::mask;

/// The most lines of the words of a program that are quoted: the last ones.
const QUOTE_LINES: usize = 4;
/// The most characters they take; the rest is cut and says so.
const QUOTE_CHARS: usize = 600;

/// Whether `line` (blanks taken off its ends) is a line of a stack, which is never quoted:
/// Node's `at name (file:line:column)`, `at file:line:column`, `at name (<anonymous>)`, `at name
/// (native)` and `at async Promise.all (index 0)`. A line that begins with `at` and is none of
/// these is prose, and is looked at with the rest: it may be the label of the value below it.
fn is_frame(line: &str) -> bool {
    let Some(rest) = line.strip_prefix("at") else {
        return false;
    };
    let mut chars = rest.chars();
    if !chars.next().is_some_and(char::is_whitespace) {
        return false;
    }
    let rest = chars.as_str();
    rest.ends_with("(<anonymous>)") || rest.ends_with("(native)") || ends_in_index(rest) || ends_in_place(rest)
}

/// The zero of each run of ten decimal digits outside ASCII, as Unicode 16 lists them: the
/// digits a frame's line and column are written in (`\d` in ConsensFlow 3's expression for a
/// frame). Each run is a zero and the nine digits after it.
const DECIMAL_ZEROS: [u32; 75] = [
    0x660, 0x6F0, 0x7C0, 0x966, 0x9E6, 0xA66, 0xAE6, 0xB66, 0xBE6, 0xC66, 0xCE6, 0xD66, 0xDE6, 0xE50, 0xED0, 0xF20,
    0x1040, 0x1090, 0x17E0, 0x1810, 0x1946, 0x19D0, 0x1A80, 0x1A90, 0x1B50, 0x1BB0, 0x1C40, 0x1C50, 0xA620, 0xA8D0,
    0xA900, 0xA9D0, 0xA9F0, 0xAA50, 0xABF0, 0xFF10, 0x104A0, 0x10D30, 0x10D40, 0x11066, 0x110F0, 0x11136, 0x111D0,
    0x112F0, 0x11450, 0x114D0, 0x11650, 0x116C0, 0x116D0, 0x116DA, 0x11730, 0x118E0, 0x11950, 0x11BF0, 0x11C50,
    0x11D50, 0x11DA0, 0x11F50, 0x16130, 0x16A60, 0x16AC0, 0x16B50, 0x16D70, 0x1CCF0, 0x1D7CE, 0x1D7D8, 0x1D7E2,
    0x1D7EC, 0x1D7F6, 0x1E140, 0x1E2F0, 0x1E4F0, 0x1E5F1, 0x1E950, 0x1FBF0,
];

/// Whether `c` is a decimal digit, of any script.
fn is_decimal(c: char) -> bool {
    let code = u32::from(c);
    c.is_ascii_digit() || DECIMAL_ZEROS.iter().any(|zero| (*zero..zero + 10).contains(&code))
}

/// Whether `text` ends in digits, with `before` just before them: what is before that.
fn after_digits(text: &str, before: char) -> Option<&str> {
    let rest = text.trim_end_matches(is_decimal);
    (rest.len() < text.len()).then_some(rest)?.strip_suffix(before)
}

/// `(index 0)` at the end.
fn ends_in_index(text: &str) -> bool {
    text.strip_suffix(')').and_then(|text| after_digits(text, ' ')).is_some_and(|text| text.ends_with("(index"))
}

/// `:12:34`, or `:12:34)`, at the end.
fn ends_in_place(text: &str) -> bool {
    let text = text.strip_suffix(')').unwrap_or(text);
    after_digits(text, ':').and_then(|text| after_digits(text, ':')).is_some()
}

/// A text with what looks like a credential's value masked, and nothing else changed; a long
/// name of word and number pieces is no credential here (`mask_keeping_names`).
pub(crate) fn text_masked(text: &str) -> String {
    mask::mask_keeping_names(text).text
}

/// Whether a text, as a whole, may hold a credential.
pub(crate) fn text_may_hold_a_credential(text: &str) -> bool {
    let lines: Vec<&str> = text.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    may_hold_a_credential(&lines)
}

/// Whether `lines`, taken as one text, may hold a credential.
fn may_hold_a_credential(lines: &[&str]) -> bool {
    screen::withheld(lines).is_some() || screen::names_a_value(lines)
}

/// `reason` as it may be kept and told: masked, and where it carries the words of a program
/// after [`IT_SAID`], those screened whole and then cut (see the module). The lines of the words
/// that are quoted stand on lines of their own, joined with `\n`.
pub(crate) fn quotable(reason: &str) -> String {
    quotable_for("Pi", reason)
}

/// Same as [`quotable`], naming `display_name` when withholding words that may hold a credential (`ARCH-12`).
pub(crate) fn quotable_for(display_name: &str, reason: &str) -> String {
    let Some((own, program)) = reason.split_once(IT_SAID) else {
        return mask(reason).text;
    };
    let own = mask(own).text;
    match said(display_name, program) {
        Some(said) => format!("{own}{IT_SAID}{said}"),
        None => own,
    }
}

/// The words of a program, screened whole before they are cut: none where it said nothing that
/// is quoted, `words_withheld(display_name)` where anything it said may hold a credential, else its last
/// lines, masked.
fn said(display_name: &str, program: &str) -> Option<String> {
    let lines: Vec<&str> = program.lines().map(str::trim).filter(|line| !line.is_empty()).collect();
    // A frame is never quoted, but it is looked at: `at password: correct (native)` is the label
    // of the lines below it as much as any line.
    let quoted: Vec<&str> = lines.iter().copied().filter(|line| !is_frame(line)).collect();
    if quoted.is_empty() {
        return None;
    }
    // Looked at twice where there are frames: with them, for one may be the label of the lines
    // below it, and without them, so that a name or a token a line end cut in two around a frame
    // is whole at the join (`s` / `at load (native)` / `k-fake…`).
    let holds = may_hold_a_credential(&lines) || (quoted.len() < lines.len() && may_hold_a_credential(&quoted));
    if holds {
        return Some(words_withheld(display_name));
    }
    let kept = &quoted[quoted.len().saturating_sub(QUOTE_LINES)..];
    let joined = mask(&kept.join("\n")).text;
    Some(match joined.char_indices().nth(QUOTE_CHARS) {
        Some((cut, _)) => format!("{}…", &joined[..cut]),
        None => joined,
    })
}

#[cfg(test)]
mod tests;
