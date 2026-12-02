//! The image files an image designer's result names, each said as it is in the project's
//! folder: its kind, its size in pixels where the file says it plainly, and its size on disk
//! (ConsensFlow 3 adds such a line for each). Only the file's first bytes are read.

use std::io::Read as _;
use std::path::{Path, PathBuf};

const KINDS: [&str; 6] = [".png", ".jpg", ".jpeg", ".webp", ".gif", ".svg"];

/// The paths a result names that end as an image's: written whole, in quotes or not, from the
/// top or from the project's folder.
fn named(dir: &Path, result: &str) -> Vec<(String, PathBuf)> {
    let mut seen: Vec<(String, PathBuf)> = Vec::new();
    for word in result.split_whitespace() {
        let word = word.trim_matches(|c: char| matches!(c, '"' | '\'' | '`' | ',' | ';' | ':' | '(' | ')' | '<' | '>'));
        let word = word.strip_suffix('.').unwrap_or(word);
        if !KINDS.iter().any(|kind| word.to_lowercase().ends_with(kind)) {
            continue;
        }
        let path = if Path::new(word).is_absolute() { PathBuf::from(word) } else { dir.join(word) };
        if !seen.iter().any(|(_, was)| *was == path) {
            seen.push((word.to_owned(), path));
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
    if bytes < 1024 { format!("{bytes} bytes") } else if bytes < 1024 * 1024 { format!("{} KB", bytes.div_ceil(1024)) } else { format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0)) }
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
        let result = format!("Saved:\n`images/logo.png`\n{}/icon.svg.\nimages/missing.jpg\nimages/logo.png again", tmp.path().display());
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
}
