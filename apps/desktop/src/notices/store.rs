//! Per-home notice history, independent of the update channel and installation directory.

use std::collections::BTreeMap;
use std::fs::File;
use std::io::{ErrorKind, Read, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::rules::LOCAL_NETWORK;
use crate::updates::prefs::{load_prefs, write_private_atomic, MAX_PREFS_BYTES};

const SCHEMA: u32 = 1;
const FILE: &str = "app/notices.json";

#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Entry {
    #[serde(skip_serializing_if = "Option::is_none")]
    seen_version: Option<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    dismissed_forever: bool,
}

#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct History {
    schema: u32,
    notices: BTreeMap<String, Entry>,
}

impl Default for History {
    fn default() -> Self {
        Self { schema: SCHEMA, notices: BTreeMap::new() }
    }
}

impl History {
    fn read(home: &Path) -> Result<Self, String> {
        let file = match File::open(home.join(FILE)) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Self::default()),
            Err(e) => return Err(format!("Could not open notices.json: {e}")),
        };
        let mut bytes = Vec::new();
        file.take(MAX_PREFS_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("Could not read notices.json: {e}"))?;
        if bytes.len() as u64 > MAX_PREFS_BYTES {
            return Err("notices.json exceeds 64 KiB.".into());
        }
        let history: Self = serde_json::from_slice(&bytes).map_err(|e| format!("Invalid notices.json: {e}"))?;
        if history.schema != SCHEMA {
            return Err(format!("Unknown notices.json schema {}.", history.schema));
        }
        Ok(history)
    }

    pub fn load(home: &Path, version: &str) -> Self {
        let mut history = Self::read(home).unwrap_or_else(|why| {
            let _ = writeln!(std::io::stderr(), "consensflow4: {why}");
            Self::default()
        });
        if !history.notices.contains_key(LOCAL_NETWORK) {
            if let Some(seen) = load_prefs(home, version).prefs.local_network_notice_seen_version {
                history.mark(LOCAL_NETWORK, &seen, false);
            }
        }
        history
    }

    pub fn dismissed(&self, id: &str, version: &str, once_ever: bool) -> bool {
        self.notices.get(id).is_some_and(|entry| {
            entry.dismissed_forever || entry.seen_version.as_deref().is_some_and(|seen| once_ever || seen == version)
        })
    }

    pub fn mark(&mut self, id: &str, version: &str, forever: bool) {
        let entry = self.notices.entry(id.to_owned()).or_default();
        entry.seen_version = Some(version.to_owned());
        entry.dismissed_forever |= forever;
    }

    /// Re-read before every write so a damaged file or a newer schema is never replaced with
    /// defaults, even if it appeared after startup. Preserve other notices saved by another window.
    pub fn save_dismissal(home: &Path, id: &str, version: &str, forever: bool) -> Result<(), String> {
        let mut history = Self::read(home)?;
        history.mark(id, version, forever);
        let mut bytes = serde_json::to_vec_pretty(&history).map_err(|e| format!("Could not encode notices: {e}"))?;
        bytes.push(b'\n');
        if bytes.len() as u64 > MAX_PREFS_BYTES {
            return Err("Saving would exceed the 64 KiB limit for notices.json.".into());
        }
        write_private_atomic(&home.join(FILE), &bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::notices::{rules::RIPGREP, tests::Home};
    use std::fs;

    #[test]
    fn history_is_private_and_retains_independent_dismissals() {
        let home = Home::new();
        let path = home.0.join(FILE);
        assert!(!History::load(&home.0, "v1").dismissed(RIPGREP, "v1", false));
        assert!(!path.exists());
        History::save_dismissal(&home.0, RIPGREP, "v1", true).unwrap();
        History::save_dismissal(&home.0, LOCAL_NETWORK, "v1", false).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        assert_eq!(
            json,
            serde_json::json!({
                "schema": 1,
                "notices": {
                    "ripgrep-recommended": {"seenVersion":"v1","dismissedForever":true},
                    "macos-local-network": {"seenVersion":"v1"}
                }
            })
        );
        let history = History::load(&home.0, "v2");
        assert!(history.dismissed(RIPGREP, "v2", false));
        assert!(history.dismissed(LOCAL_NETWORK, "v1", false));
        assert!(!history.dismissed(LOCAL_NETWORK, "v2", false));
        assert_eq!(fs::read_dir(home.0.join("app")).unwrap().count(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(path).unwrap().permissions().mode() & 0o777, 0o600);
            assert_eq!(fs::metadata(home.0.join("app")).unwrap().permissions().mode() & 0o777, 0o700);
        }
    }

    #[test]
    fn legacy_seen_version_is_read_only_and_an_explicit_entry_wins() {
        let home = Home::new();
        let prefs = home.0.join("app/updates.json");
        fs::create_dir(home.0.join("app")).unwrap();
        let bytes = br#"{"schema":1,"channel":"alpha","localNetworkNoticeSeenVersion":"v1"}"#;
        fs::write(&prefs, bytes).unwrap();
        let history = History::load(&home.0, "v1");
        assert!(history.dismissed(LOCAL_NETWORK, "v1", false));
        assert!(!history.dismissed(LOCAL_NETWORK, "v2", false));
        assert!(!home.0.join(FILE).exists());
        History::save_dismissal(&home.0, RIPGREP, "v1", false).unwrap();
        assert!(History::load(&home.0, "v1").dismissed(LOCAL_NETWORK, "v1", false));
        History::save_dismissal(&home.0, LOCAL_NETWORK, "v2", false).unwrap();
        let history = History::load(&home.0, "v1");
        assert!(!history.dismissed(LOCAL_NETWORK, "v1", false));
        assert!(history.dismissed(LOCAL_NETWORK, "v2", false));
        assert_eq!(fs::read(prefs).unwrap(), bytes);
    }

    #[test]
    fn corrupt_legacy_preferences_never_block_a_new_notice_or_get_repaired() {
        let home = Home::new();
        fs::create_dir(home.0.join("app")).unwrap();
        let prefs = home.0.join("app/updates.json");
        fs::write(&prefs, b"broken").unwrap();
        assert!(!History::load(&home.0, "v1").dismissed(LOCAL_NETWORK, "v1", false));
        History::save_dismissal(&home.0, LOCAL_NETWORK, "v1", false).unwrap();
        assert_eq!(fs::read(prefs).unwrap(), b"broken");
    }

    #[test]
    fn corrupt_future_or_oversized_history_cannot_be_overwritten() {
        let home = Home::new();
        fs::create_dir(home.0.join("app")).unwrap();
        let path = home.0.join(FILE);
        let mut oversized = br#"{"schema":1,"notices":{}}"#.to_vec();
        oversized.resize(MAX_PREFS_BYTES as usize + 1, b' ');
        for bytes in [
            b"{bad".to_vec(),
            br#"{"schema":2,"notices":{}}"#.to_vec(),
            br#"{"schema":1,"notices":{"x":{"seenVersion":false}}}"#.to_vec(),
            oversized,
        ] {
            fs::write(&path, &bytes).unwrap();
            assert!(History::read(&home.0).is_err());
            assert!(History::save_dismissal(&home.0, RIPGREP, "v1", true).is_err());
            assert_eq!(fs::read(&path).unwrap(), bytes);
        }
    }
}
