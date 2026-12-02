//! The image files an image designer's result names, each said as it is in the project's
//! folder: its kind, its size in pixels where the file says it plainly, and its size on disk
//! (ConsensFlow 3 adds such a line for each). Only the file's first bytes are read.

use std::io::Read as _;
use std::path::{Path, PathBuf};

const KINDS: [&str; 6] = [".png", ".jpg", ".jpeg", ".webp", ".gif", ".svg"];

/// Where the image extension at `at` (of `ext`'s length) ends a word: the line's end, a blank, or
/// a mark that closes a word.
fn ends_a_word(line: &str, end: usize) -> bool {
    line[end..]
        .chars()
        .next()
        .is_none_or(|c| c.is_whitespace() || matches!(c, '.' | ',' | ';' | ':' | ')' | '"' | '\'' | '`' | '>' | ']'))
}

/// The image extensions in `line`, by where each ends.
fn extension_ends(line: &str) -> Vec<usize> {
    let lower = line.to_lowercase();
    let mut ends = Vec::new();
    for kind in KINDS {
        let mut from = 0;
        while let Some(at) = lower[from..].find(kind) {
            let end = from + at + kind.len();
            if lower.len() == line.len() && line.is_char_boundary(end) && ends_a_word(line, end) {
                ends.push(end);
            }
            from = from + at + 1;
            while !lower.is_char_boundary(from) {
                from += 1;
            }
        }
    }
    ends.sort_unstable();
    ends.dedup();
    ends
}

/// A word as a path: what a list or a sentence puts before and around it taken off.
fn bare(word: &str) -> &str {
    let word = word.trim().trim_start_matches(['-', '*', '•', '(', '<', '[']).trim();
    word.trim_matches(|c: char| matches!(c, '"' | '\'' | '`'))
}

fn path_of(dir: &Path, word: &str) -> PathBuf {
    if Path::new(word).is_absolute() {
        PathBuf::from(word)
    } else {
        dir.join(word)
    }
}

/// The paths a result names that end as an image's, each whole though it holds spaces: one in
/// quotes as it is quoted; else, of what ends with an image's extension on its line, the
/// longest stretch that names a file in the folder (written from the top, or from the
/// project's folder), else the whole line where it holds the path alone, else the last word
/// before the extension; either is said not to be there.
fn named(dir: &Path, result: &str) -> Vec<(String, PathBuf)> {
    let mut seen: Vec<(String, PathBuf)> = Vec::new();
    let mut add = |word: &str| {
        let path = path_of(dir, word);
        if !word.is_empty() && !seen.iter().any(|(_, was)| *was == path) {
            seen.push((word.to_owned(), path));
        }
    };
    for line in result.lines() {
        // Quoted paths first; what they hold is not looked at again.
        let mut taken: Vec<(usize, usize)> = Vec::new();
        for quote in ['"', '`', '\''] {
            let mut from = 0;
            while let Some(open) = line[from..].find(quote).map(|at| from + at) {
                let Some(close) = line[open + 1..].find(quote).map(|at| open + 1 + at) else { break };
                let inner = &line[open + 1..close];
                if KINDS.iter().any(|kind| inner.to_lowercase().ends_with(kind))
                    && !taken.iter().any(|(a, b)| open < *b && close > *a)
                {
                    taken.push((open, close + 1));
                    add(inner);
                }
                from = close + 1;
            }
        }
        let mut after = 0;
        for end in extension_ends(line) {
            if end <= after || taken.iter().any(|(a, b)| end > *a && end <= *b) {
                continue;
            }
            // Where a path may begin: past what was taken before it, at a word's start.
            let floor = taken.iter().filter(|(_, b)| *b <= end).map(|(_, b)| *b).max().unwrap_or(0).max(after);
            let mut starts: Vec<usize> = vec![floor];
            starts.extend(
                line[floor..end]
                    .char_indices()
                    .filter(|(_, c)| c.is_whitespace() || *c == ':')
                    .map(|(at, c)| floor + at + c.len_utf8()),
            );
            let words: Vec<&str> =
                starts.iter().map(|start| bare(&line[*start..end])).filter(|word| !word.is_empty()).collect();
            // None there: a line that holds the path alone is taken whole, else its last word.
            let alone = words.first().filter(|_| floor == 0 && line[end..].trim().trim_end_matches('.').is_empty());
            let found = words.iter().find(|word| path_of(dir, word).is_file()).or(alone).or_else(|| words.last());
            if let Some(word) = found {
                add(word);
            }
            after = end;
        }
    }
    seen
}

/// What a file's first bytes say it is, and its width and height where they say them.
fn kind_of(head: &[u8]) -> (&'static str, Option<(u32, u32)>) {
    let be = |at: usize| head.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]));
    let le16 = |at: usize| head.get(at..at + 2).map(|b| u32::from(u16::from_le_bytes([b[0], b[1]])));
    if head.starts_with(b"\x89PNG\r\n\x1a\n") {
        return ("a PNG image", be(16).zip(be(20)));
    }
    if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
        return ("a JPEG image", None);
    }
    if head.starts_with(b"GIF8") {
        return ("a GIF image", le16(6).zip(le16(8)));
    }
    if head.starts_with(b"RIFF") && head.get(8..12) == Some(b"WEBP") {
        return ("a WebP image", None);
    }
    let text = String::from_utf8_lossy(head);
    if text.contains("<svg") {
        return ("an SVG image", None);
    }
    ("not an image ConsensFlow knows", None)
}

fn size_words(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} bytes")
    } else if bytes < 1024 * 1024 {
        format!("{} KB", bytes.div_ceil(1024))
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// A line for each image file `result` names, as it is under `dir`.
pub fn described(dir: &Path, result: &str) -> Vec<String> {
    named(dir, result)
        .into_iter()
        .map(|(word, path)| {
            let Ok(meta) = std::fs::metadata(&path) else {
                return format!("· {word}: not found in the project's folder");
            };
            let mut head = vec![0; 512];
            let read = std::fs::File::open(&path).and_then(|mut file| file.read(&mut head)).unwrap_or(0);
            head.truncate(read);
            let (kind, pixels) = kind_of(&head);
            let pixels = pixels.map(|(w, h)| format!(", {w} × {h}")).unwrap_or_default();
            format!("· {word}: {kind}{pixels}, {}", size_words(meta.len()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_image_a_result_names_is_said_as_it_is_in_the_folder() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("images")).unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(512u32.to_be_bytes());
        png.extend(256u32.to_be_bytes());
        png.resize(2048, 0);
        std::fs::write(tmp.path().join("images/logo.png"), &png).unwrap();
        std::fs::write(tmp.path().join("icon.svg"), "<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap();
        let result = format!(
            "Saved:\n`images/logo.png`\n{}/icon.svg.\nimages/missing.jpg\nimages/logo.png again",
            tmp.path().display()
        );
        assert_eq!(
            described(tmp.path(), &result),
            [
                "· images/logo.png: a PNG image, 512 × 256, 2 KB".to_owned(),
                format!("· {}/icon.svg: an SVG image, 41 bytes", tmp.path().display()),
                "· images/missing.jpg: not found in the project's folder".to_owned(),
            ]
        );
        assert!(described(tmp.path(), "No image here.").is_empty());
    }

    #[test]
    fn a_path_with_spaces_is_found_whole_on_its_line_in_quotes_or_not() {
        let tmp = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(tmp.path().join("my images")).unwrap();
        let mut png = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();
        png.extend(64u32.to_be_bytes());
        png.extend(32u32.to_be_bytes());
        std::fs::write(tmp.path().join("my images/the logo.png"), &png).unwrap();
        std::fs::write(tmp.path().join("my images/an icon.svg"), "<svg/>").unwrap();
        std::fs::write(tmp.path().join("plain.png"), &png).unwrap();
        let absolute = tmp.path().join("my images/an icon.svg");
        let result = format!(
            "Saved:\n- my images/the logo.png\n\"{}\"\nAlso plain.png and `my images/the logo.png` again.\nmy images/not there.jpg",
            absolute.display()
        );
        assert_eq!(
            described(tmp.path(), &result),
            [
                "· my images/the logo.png: a PNG image, 64 × 32, 24 bytes".to_owned(),
                format!("· {}: an SVG image, 6 bytes", absolute.display()),
                "· plain.png: a PNG image, 64 × 32, 24 bytes".to_owned(),
                "· my images/not there.jpg: not found in the project's folder".to_owned(),
            ]
        );
    }
}
