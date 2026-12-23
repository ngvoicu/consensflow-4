//! The person's own settings file ([`crate::Harness::own_settings`]) as it is read for a launch.

use std::io::Read as _;
use std::path::Path;

use crate::OwnSettings;

/// The most of the person's settings file read: past it, a launch carries none of it.
const OWN_SETTINGS_MOST: u64 = 1 << 20;

/// The person's own settings as read at a launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OwnRead {
    /// No file is named, or none is there.
    None,
    Read(String),
    /// It is there and could not be read whole as text.
    Unread,
}

impl OwnRead {
    pub fn of(file: Option<&Path>) -> Self {
        let Some(file) = file else {
            return Self::None;
        };
        let opened = match std::fs::File::open(file) {
            Ok(opened) => opened,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Self::None,
            Err(_) => return Self::Unread,
        };
        let mut bytes = Vec::new();
        match opened.take(OWN_SETTINGS_MOST + 1).read_to_end(&mut bytes) {
            Ok(read) if read as u64 <= OWN_SETTINGS_MOST => {}
            _ => return Self::Unread,
        }
        String::from_utf8(bytes).map_or(Self::Unread, Self::Read)
    }

    pub fn as_own(&self) -> OwnSettings<'_> {
        match self {
            Self::None => OwnSettings::None,
            Self::Read(text) => OwnSettings::Read(text),
            Self::Unread => OwnSettings::Unread,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_persons_settings_are_read_whole_as_text_or_not_at_all() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("settings.json");
        assert_eq!(OwnRead::of(None), OwnRead::None);
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::None);
        std::fs::write(&file, r#"{"hooks":{}}"#).unwrap();
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::Read(r#"{"hooks":{}}"#.to_owned()));
        assert_eq!(OwnRead::of(Some(&file)).as_own(), OwnSettings::Read(r#"{"hooks":{}}"#));
        // Not text, past what is read, or a folder: none of it is carried.
        std::fs::write(&file, [0x7b, 0xff, 0x7d]).unwrap();
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::Unread);
        std::fs::write(&file, " ".repeat(OWN_SETTINGS_MOST as usize + 1)).unwrap();
        assert_eq!(OwnRead::of(Some(&file)), OwnRead::Unread);
        assert_eq!(OwnRead::of(Some(tmp.path())), OwnRead::Unread);
        assert_eq!(OwnRead::Unread.as_own(), OwnSettings::Unread);
    }
}
