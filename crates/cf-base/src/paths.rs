//! How a folder a person wrote is read: where `~` is, and where a path leads.
//!
//! A word that names a folder reaches ConsensFlow from a command line or a field in the
//! window. Read one way in one place and another way in another, it names two folders, and
//! what is done to "the project there" is done to the wrong one.

use std::path::{Component, Path, PathBuf};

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

/// A path followed to where it leads, as far as it exists: each link on the way is followed,
/// `.` and `..` are taken as they come, and what is not there is read from the last folder
/// that is. A folder that is not built yet, under a link, is under what the link leads to.
pub fn followed(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => {
                out.push(other);
                // What is there is followed; what is not stays as it is written.
                if let Ok(real) = std::fs::canonicalize(&out) {
                    out = real;
                }
            }
        }
    }
    out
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

    #[test]
    fn a_path_is_followed_as_far_as_it_exists() {
        let tmp = tempfile::tempdir().unwrap();
        let root = std::fs::canonicalize(tmp.path()).unwrap();
        std::fs::create_dir_all(root.join("a/inner")).unwrap();
        std::fs::create_dir_all(root.join("b")).unwrap();
        std::os::unix::fs::symlink(root.join("b"), root.join("a/inner/to-b")).unwrap();

        // A link is followed, and `..` after it is the parent of where it led.
        assert_eq!(followed(&root.join("a/inner/to-b")), root.join("b"));
        assert_eq!(followed(&root.join("a/inner/to-b/..")), root);
        // `..` from inside a folder is its parent, though the text begins with the folder.
        assert_eq!(followed(&root.join("a/inner/..")), root.join("a"));
        assert_eq!(followed(&root.join("a/./inner/.")), root.join("a/inner"));
        // What is not there is read from the last folder that is: under the link's end.
        assert_eq!(followed(&root.join("a/inner/to-b/not-yet/deeper")), root.join("b/not-yet/deeper"));
        assert_eq!(followed(&root.join("a/gone/../inner")), root.join("a/inner"));
        assert_eq!(followed(&root.join("nothing/at/all")), root.join("nothing/at/all"));
    }
}
