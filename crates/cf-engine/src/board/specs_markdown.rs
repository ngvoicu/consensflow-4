//! Native Spec sections and portable export: fenced code, ATX headings, and the related Markdown a
//! spec's body may end in. Under `## Related Markdown`, each file sits under
//! `### <path in the spec's folder>` with its headings three levels lower; an export writes each
//! back out as a file of its own, its headings raised back.

use std::collections::HashSet;

const SPEC_MD: &str = "SPEC.md";
const RELATED_HEADING: &str = "## Related Markdown";

#[derive(Clone, Copy)]
struct Fence {
    marker: char,
    width: usize,
    quote_depth: usize,
    content_indent: usize,
}

fn next_col(col: usize, ch: char) -> usize {
    if ch == '\t' {
        (col / 4 + 1) * 4
    } else {
        col + 1
    }
}

/// Counts leading spaces/tabs in visual columns (4-column tab stops) and returns `(cols, rest)`.
fn leading_indent(s: &str, start_col: usize) -> (usize, &str) {
    let mut col = start_col;
    let mut bytes = 0;
    for ch in s.chars() {
        if ch == ' ' || ch == '\t' {
            col = next_col(col, ch);
            bytes += ch.len_utf8();
        } else {
            break;
        }
    }
    (col - start_col, &s[bytes..])
}

/// Strips up to `max_depth` leading CommonMark blockquote markers (`>` with up to 3 leading spaces).
fn strip_blockquotes(mut s: &str, max_depth: usize) -> (usize, &str) {
    let mut depth = 0;
    while depth < max_depth {
        let (indent, rest) = leading_indent(s, 0);
        if indent > 3 || !rest.starts_with('>') {
            break;
        }
        depth += 1;
        s = &rest[1..];
        if let Some(after) = s.strip_prefix(' ') {
            s = after;
        } else if let Some(after) = s.strip_prefix('\t') {
            s = after;
        }
    }
    (depth, s)
}

/// Parses one CommonMark list-item marker (`-`, `*`, `+`, or 1–9 digits + `.`/`)`) followed by
/// whitespace or end-of-line. Returns `(content_indent_from_marker_start, rest_after_marker)`.
fn strip_list_marker(s: &str, start_col: usize) -> Option<(usize, &str)> {
    let bytes = s.as_bytes();
    let marker_len = match *bytes.first()? {
        b'-' | b'*' | b'+' => 1,
        b'0'..=b'9' => {
            let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
            if digits > 9 || !matches!(bytes.get(digits), Some(b'.' | b')')) {
                return None;
            }
            digits + 1
        }
        _ => return None,
    };
    let after_marker = &s[marker_len..];
    if after_marker.is_empty() {
        return Some((marker_len + 1, after_marker));
    }
    let first = after_marker.chars().next()?;
    if first != ' ' && first != '\t' {
        return None;
    }
    let marker_end_col = start_col + marker_len;
    let (ws_cols, rest) = leading_indent(after_marker, marker_end_col);
    // CommonMark: >4 spaces after marker starts an indented code block (content indent = marker + 1).
    let (used_cols, rest) = if rest.is_empty() || ws_cols > 4 {
        (1, after_marker.strip_prefix(' ').unwrap_or(after_marker))
    } else {
        (ws_cols, rest)
    };
    Some((marker_len + used_cols, rest))
}

fn parse_fence_opener(line: &str) -> Option<(char, usize)> {
    let trimmed = line.trim_end_matches([' ', '\t']);
    let marker @ ('`' | '~') = trimmed.chars().next()? else { return None };
    let info = trimmed.trim_start_matches(marker);
    let width = trimmed.len() - info.len();
    (width >= 3 && (marker == '~' || !info.contains('`'))).then_some((marker, width))
}

/// Shared by spec outlines, section reads and Markdown export. A fence ends at a matching
/// closer or when the line leaves the containing list item or blockquote.
#[derive(Default)]
pub(super) struct Fences {
    open: Option<Fence>,
    list_indents: Vec<usize>,
}

impl Fences {
    pub(super) fn in_code(&mut self, line: &str) -> bool {
        if let Some(active) = self.open {
            // A literal '>' in code must not change the depth of the enclosing quote.
            let (depth, after_quotes) = strip_blockquotes(line, active.quote_depth);
            let (indent, rest) = leading_indent(after_quotes, 0);
            if depth == active.quote_depth && (rest.is_empty() || indent >= active.content_indent) {
                let candidate = rest.trim_end_matches([' ', '\t']);
                if indent <= active.content_indent + 3
                    && candidate.len() >= active.width
                    && candidate.bytes().all(|b| b == active.marker as u8)
                {
                    self.open = None;
                }
                return true;
            }
            self.open = None;
        }

        let (quote_depth, after_quotes) = strip_blockquotes(line, usize::MAX);
        let (mut col, mut rest) = leading_indent(after_quotes, 0);
        if quote_depth == 0 && rest.is_empty() {
            return false;
        }
        // The indentation before '>' determines which outer lists continue. Inside the
        // quote, fence indentation is relative to the quote marker instead.
        let outer_indent = if quote_depth == 0 { col } else { leading_indent(line, 0).0 };
        while self.list_indents.last().is_some_and(|&required| outer_indent < required) {
            self.list_indents.pop();
        }
        let mut content_indent = if quote_depth == 0 { self.list_indents.last().copied().unwrap_or(0) } else { 0 };
        while col <= content_indent + 3 {
            let Some((marker_cols, after_marker)) = strip_list_marker(rest, col) else {
                if let Some((marker, width)) = parse_fence_opener(rest) {
                    self.open = Some(Fence { marker, width, quote_depth, content_indent });
                    return true;
                }
                break;
            };
            content_indent = col + marker_cols;
            if quote_depth == 0 {
                self.list_indents.push(content_indent);
            }
            let (spaces, after_spaces) = leading_indent(after_marker, content_indent);
            col = content_indent + spaces;
            rest = after_spaces;
        }
        false
    }

    fn closer(&self) -> Option<String> {
        self.open.map(|open| {
            format!(
                "{}{}{}",
                "> ".repeat(open.quote_depth),
                " ".repeat(open.content_indent),
                open.marker.to_string().repeat(open.width)
            )
        })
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

/// A searchable heading and its section's byte range in the original spec body.
pub struct Section<'a> {
    pub level: usize,
    pub title: &'a str,
    pub start: usize,
    pub end: usize,
}

/// A new heading closes all open sections at its level or deeper.
pub fn headings(body: &str) -> Vec<Section<'_>> {
    let mut headings: Vec<Section<'_>> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    let mut fences = Fences::default();
    let mut offset = 0;
    for raw in body.split_inclusive('\n') {
        let start = offset;
        offset += raw.len();
        let line = raw.trim_end_matches(['\n', '\r']);
        if fences.in_code(line) {
            continue;
        }
        let Some(Heading { level, text, .. }) = atx_heading(line) else { continue };
        let text = text.trim_end_matches([' ', '\t']);
        // Closing hashes are optional and require whitespace before them.
        let without_hashes = text.trim_end_matches('#');
        let title = if without_hashes.ends_with([' ', '\t']) { without_hashes } else { text }.trim();
        while let Some(&index) = open.last() {
            if headings[index].level < level {
                break;
            }
            headings[index].end = start;
            open.pop();
        }
        open.push(headings.len());
        headings.push(Section { level, title, start, end: body.len() });
    }
    headings
}

/// Prefer second-level sections under the spec title, otherwise the shallowest headings.
pub fn outline_level(headings: &[Section<'_>]) -> usize {
    if headings.iter().any(|h| h.level == 2) {
        2
    } else {
        headings.iter().map(|h| h.level).min().unwrap_or(1)
    }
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
