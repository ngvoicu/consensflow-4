//! The Markdown a portable export reads: fenced code, ATX headings, and the related Markdown a
//! spec's body may end in. Under `## Related Markdown`, each file sits under
//! `### <path in the spec's folder>` with its headings three levels lower; an export writes each
//! back out as a file of its own, its headings raised back.

use std::collections::HashSet;

const SPEC_MD: &str = "SPEC.md";
const RELATED_HEADING: &str = "## Related Markdown";

/// Whether each line, read in order, is inside a fenced code block (fence lines included), as
/// CommonMark reads fences: three or more backticks or tildes open one (backticks with no
/// backtick after them), and only a run of the same character at least as long, with nothing
/// after it and indented at most three more than the opening fence, closes it. A fence indented
/// four or more sits in a list item, so a line indented less ends that item and its code.
#[derive(Default)]
pub(super) struct Fences(Option<Fence>);

/// An open fence: its character, its length and its indent.
#[derive(Clone, Copy)]
struct Fence {
    ch: char,
    len: usize,
    indent: usize,
}

impl Fences {
    pub(super) fn in_code(&mut self, line: &str) -> bool {
        let trimmed = line.trim_start();
        let indent = line.len() - trimmed.len();
        let run = trimmed.chars().next().filter(|ch| matches!(ch, '`' | '~')).and_then(|ch| {
            let rest = trimmed.trim_start_matches(ch);
            let len = trimmed.len() - rest.len();
            (len >= 3).then_some((ch, len, rest))
        });
        if let Some(open) = self.0 {
            let closes = run.is_some_and(|(ch, len, rest)| {
                ch == open.ch && len >= open.len && rest.trim().is_empty() && indent <= open.indent + 3
            });
            if closes {
                self.0 = None;
                return true;
            }
            if open.indent < 4 || trimmed.is_empty() || indent >= open.indent {
                return true;
            }
            // Out of the list item: this line is read afresh.
            self.0 = None;
        }
        match run {
            Some((ch, len, info)) if ch == '~' || !info.contains('`') => {
                self.0 = Some(Fence { ch, len, indent });
                true
            }
            _ => false,
        }
    }

    /// The line that closes the block still open, if any.
    fn closer(&self) -> Option<String> {
        self.0.map(|open| format!("{}{}", " ".repeat(open.indent), open.ch.to_string().repeat(open.len)))
    }
}

/// `markdown` with a fence still open at its end closed, so nothing after it reads as code.
pub(super) fn close_open_fence(markdown: &mut String) {
    let mut fences = Fences::default();
    for line in markdown.lines() {
        fences.in_code(line);
    }
    if let Some(closer) = fences.closer() {
        markdown.push('\n');
        markdown.push_str(&closer);
    }
}

/// An ATX heading line: `#` to `######` after at most three spaces, then a space, a tab or the
/// end of the line. Whether it is in code is for the caller to tell.
struct Heading<'a> {
    indent: usize,
    level: usize,
    /// What follows the `#`s, its leading space included.
    text: &'a str,
}

fn atx_heading(line: &str) -> Option<Heading<'_>> {
    let rest = line.trim_start_matches(' ');
    let indent = line.len() - rest.len();
    let text = rest.trim_start_matches('#');
    let level = rest.len() - text.len();
    let heading = indent <= 3 && (1..=6).contains(&level) && (text.is_empty() || text.starts_with([' ', '\t']));
    heading.then_some(Heading { indent, level, text })
}

/// `markdown` with each ATX heading outside code `by` levels lower (negative: higher), kept
/// within `#` to `######`; every other line as it is.
fn shift_headings(markdown: &str, by: isize) -> String {
    let mut fences = Fences::default();
    let mut out: Vec<String> = Vec::new();
    for line in markdown.lines() {
        let heading = if fences.in_code(line) { None } else { atx_heading(line) };
        match heading {
            Some(Heading { indent, level, text }) => {
                let level = level.saturating_add_signed(by).clamp(1, 6);
                out.push(format!("{}{}{text}", " ".repeat(indent), "#".repeat(level)));
            }
            None => out.push(line.to_owned()),
        }
    }
    out.join("\n")
}

/// `text` without the blank lines at its start and the white space at its end; the indent of
/// its first line kept, so an indented line never becomes a heading.
fn trim_blank_lines(text: &str) -> &str {
    let mut rest = text;
    while let Some((first, after)) = rest.split_once('\n') {
        if !first.trim().is_empty() {
            break;
        }
        rest = after;
    }
    if rest.trim().is_empty() {
        ""
    } else {
        rest.trim_end()
    }
}

/// Why `path` cannot name a file of a portable bundle, or `None` for a relative `/`-separated
/// path of plain segments that Windows can hold too.
fn bundle_path_problem(path: &str) -> Option<&'static str> {
    if path.is_empty() {
        return Some("the path is empty");
    }
    if path.starts_with('/') {
        return Some("the path is absolute");
    }
    if path.contains('\\') {
        return Some("the path uses a backslash");
    }
    if path.contains(':') {
        return Some("the path holds a colon (a drive letter or stream name)");
    }
    if path.chars().any(char::is_control) {
        return Some("the path holds a control character");
    }
    for segment in path.split('/') {
        match segment {
            "" => return Some("the path has an empty segment"),
            "." | ".." => return Some("the path has a `.` or `..` segment"),
            _ if is_windows_device_name(segment) => return Some("the path uses a reserved Windows device name"),
            _ => {}
        }
    }
    None
}

/// `con`, `prn`, `aux`, `nul`, `com1`-`com9` or `lpt1`-`lpt9`, in any case, with or without an
/// extension: names Windows keeps for devices.
fn is_windows_device_name(segment: &str) -> bool {
    let stem = segment.split('.').next().unwrap_or_default().trim_end().to_ascii_lowercase();
    match stem.as_bytes() {
        b"con" | b"prn" | b"aux" | b"nul" => true,
        [b'c', b'o', b'm', digit] | [b'l', b'p', b't', digit] => (b'1'..=b'9').contains(digit),
        _ => false,
    }
}

/// Whether `path` names a Markdown (`.md`) file.
fn is_markdown(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("md"))
}

/// Whether `path` may name a related file of a spec's folder: a Markdown file other than its
/// `SPEC.md`, by a path a portable bundle can hold.
fn is_related_path(path: &str) -> bool {
    bundle_path_problem(path).is_none() && is_markdown(path) && !path.eq_ignore_ascii_case(SPEC_MD)
}

/// A spec's body as its `SPEC.md` carries it, and the related Markdown its body ends in under
/// `## Related Markdown`: each file by its path in the spec's folder, its headings raised back.
/// `None` when the body does not end in such a section of well-formed, distinct files.
pub(super) fn split_related_markdown(body_md: &str) -> Option<(&str, Vec<(&str, String)>)> {
    // The last heading of level 1 or 2 outside code opens the section.
    let mut fences = Fences::default();
    let mut section_at = None;
    let mut at = 0;
    for line in body_md.split_inclusive('\n') {
        let bare = line.trim_end_matches(['\n', '\r']);
        if !fences.in_code(bare) && atx_heading(bare).is_some_and(|heading| heading.level <= 2) {
            section_at = Some(at);
        }
        at += line.len();
    }
    if fences.closer().is_some() {
        return None;
    }
    let (primary, section) = body_md.split_at(section_at?);
    let mut lines = section.lines();
    if lines.next()? != RELATED_HEADING {
        return None;
    }
    let mut files: Vec<(&str, Vec<&str>)> = Vec::new();
    let mut seen = HashSet::new();
    let mut fences = Fences::default();
    for line in lines {
        let heading = if fences.in_code(line) { None } else { atx_heading(line) };
        match heading {
            Some(heading) if heading.level == 3 => {
                let path = line
                    .strip_prefix("### ")
                    .filter(|path| is_related_path(path) && seen.insert(path.to_lowercase()))?;
                files.push((path, Vec::new()));
            }
            _ => match files.last_mut() {
                Some((_, text)) => text.push(line),
                None if line.trim().is_empty() => {}
                None => return None,
            },
        }
    }
    if files.is_empty() {
        return None;
    }
    let files = files.into_iter().map(|(path, text)| (path, shift_headings(trim_blank_lines(&text.join("\n")), -3)));
    Some((primary.trim_end(), files.collect()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn related_markdown_splits_out_with_its_headings_raised_back() {
        let body = "Body.\n\n```\nleft open\n```\n\n## Related Markdown\n\n### a.md\n\n    ### evil.md\n\n   #### Spaced\n\n\
                    #### Back\n\n```\n### in code\n```\n\n### sub/b.md\n\n###### Four\n\n####### seven is no heading\n\n[up](../SPEC.md)";
        let (primary, files) = split_related_markdown(body).unwrap();
        assert_eq!(primary, "Body.\n\n```\nleft open\n```");
        assert_eq!(
            files,
            [
                ("a.md", "    ### evil.md\n\n   # Spaced\n\n# Back\n\n```\n### in code\n```".to_owned()),
                ("sub/b.md", "### Four\n\n####### seven is no heading\n\n[up](../SPEC.md)".to_owned()),
            ]
        );

        // A body not ending in a well-formed section of distinct files is no related Markdown.
        for body in [
            "Body.",
            "## Related Markdown\n\n### a.md\n\nA\n\n## Later\n\nB",
            "## Related Markdown\n\nprose first\n\n### a.md\n\nA",
            "## Related Markdown\n\n### Notes\n\nA",
            "## Related Markdown\n\n### SPEC.md\n\nA",
            "## Related Markdown\n\n### ../a.md\n\nA",
            "## Related Markdown\n\n### /tmp/a.md\n\nA",
            "## Related Markdown\n\n### c:/a.md\n\nA",
            "## Related Markdown\n\n### con.md\n\nA",
            "## Related Markdown\n\n### a.md\n\nA\n\n### A.md\n\nB",
            "## Related Markdown\n\n  ### a.md\n\nA",
            "## Related Markdown\n\n### a.md\n\n```\nopen",
            "## Related Markdown",
        ] {
            assert_eq!(split_related_markdown(body), None, "{body:?}");
        }
    }
}
