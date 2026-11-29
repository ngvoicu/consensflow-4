//! How a folder a person wrote is read: where `~` is.
//!
//! A word that names a folder reaches ConsensFlow from a command line or a field in the
//! window. Read one way in one place and another way in another, it names two folders, and
//! what is done to "the project there" is done to the wrong one. Where a path leads is the
//! system's to say, of a folder that is there; one that is not is refused, never guessed at.

use std::path::{Path, PathBuf};

/// A folder written from the person's home: `~`, or `~/` and what follows. `None` for any
/// other word, and when no home is known. However many slashes follow the `~`, what comes
/// after them is under the home: taken as it stands, `~//work` would be `/work`.
pub fn from_home(text: &str, home: Option<&Path>) -> Option<PathBuf> {
    let home = home?;
    if text == "~" {
        return Some(home.to_path_buf());
    }
    let rest = text.strip_prefix("~/")?;
    Some(home.join(rest.trim_start_matches('/')))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_folder_from_home_is_under_the_home_however_many_slashes_follow() {
        let home = Path::new("/Users/me");
        assert_eq!(from_home("~", Some(home)), Some(PathBuf::from("/Users/me")));
        assert_eq!(from_home("~/work/x", Some(home)), Some(PathBuf::from("/Users/me/work/x")));
        assert_eq!(from_home("~//work", Some(home)), Some(PathBuf::from("/Users/me/work")));
        assert_eq!(from_home("~///", Some(home)), Some(PathBuf::from("/Users/me")));
        assert_eq!(from_home("~/Team Docs", Some(home)), Some(PathBuf::from("/Users/me/Team Docs")));
        // Not from home: another person's, a word with `~` inside it, a plain path.
        for other in ["~someone/x", "a~/b", "/work/x", "work", ""] {
            assert_eq!(from_home(other, Some(home)), None, "{other:?}");
        }
        assert_eq!(from_home("~/x", None), None);
    }
}
