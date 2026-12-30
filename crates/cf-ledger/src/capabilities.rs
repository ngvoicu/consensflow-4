//! Per-host capability and quota settings in `app_settings`.
//!
//! `host_capabilities` reads use safe `ValueRef` decoding (defaulting to `Native` / `revision: 0` on missing, non-text,
//! or malformed values so host startup never fails). Writes patch atomically, preserve unknown JSON
//! fields semantically via `serde_json::Map`, refuse to clobber malformed/non-text rows with a
//! fixed no-echo error, and bump `revision` only when `browser_use` or `computer_use` actually
//! changes.

use cf_proto::{validate_quota_threshold, CapabilityMode, HostCapabilitiesSettings, QuotaThresholdRule};
use rusqlite::types::ValueRef;
use rusqlite::{params, OptionalExtension as _};
use serde_json::{Map, Value};

use crate::{Ledger, LedgerError};

const KEY: &str = "host_capabilities";
const QUOTA_THRESHOLDS_KEY: &str = "quota_thresholds";
const DESKTOP_CONTROL_ENABLED_KEY: &str = "desktop_control_enabled";
const NATIVE_MEMORY_ENABLED_KEY: &str = "native_memory_enabled";

enum StoredRow {
    Missing,
    Text(String),
    NonText,
}

fn read_raw_row_for(conn: &rusqlite::Connection, key: &str) -> Result<StoredRow, LedgerError> {
    let found = conn
        .prepare_cached("SELECT value FROM app_settings WHERE key = ?1")?
        .query_row([key], |row| {
            let cell = match row.get_ref(0)? {
                ValueRef::Text(bytes) => match std::str::from_utf8(bytes) {
                    Ok(text) => StoredRow::Text(text.to_owned()),
                    Err(_) => StoredRow::NonText,
                },
                _ => StoredRow::NonText,
            };
            Ok(cell)
        })
        .optional()?;
    Ok(found.unwrap_or(StoredRow::Missing))
}

fn read_raw_row(conn: &rusqlite::Connection) -> Result<StoredRow, LedgerError> {
    read_raw_row_for(conn, KEY)
}

fn parse_mode_lenient(obj: &Map<String, Value>, field: &str) -> CapabilityMode {
    obj.get(field).and_then(Value::as_str).and_then(CapabilityMode::from_word).unwrap_or_default()
}

fn parse_mode_strict(obj: &Map<String, Value>, field: &str) -> Result<CapabilityMode, LedgerError> {
    match obj.get(field) {
        None => Ok(CapabilityMode::default()),
        Some(Value::String(word)) => CapabilityMode::from_word(word).ok_or_else(|| {
            LedgerError::Unknown(format!(
                "app_settings.{KEY} has an invalid {field} mode (expected \"native\" or \"consensflow\"); repair the row before editing"
            ))
        }),
        Some(_) => Err(LedgerError::Unknown(format!(
            "app_settings.{KEY} has a non-string {field} mode (expected \"native\" or \"consensflow\"); repair the row before editing"
        ))),
    }
}

fn parse_revision_strict(obj: &Map<String, Value>) -> Result<u64, LedgerError> {
    match obj.get("revision") {
        None => Ok(0),
        Some(val) => val.as_u64().ok_or_else(|| {
            LedgerError::Unknown(format!(
                "app_settings.{KEY} has a malformed revision field; repair the row before editing"
            ))
        }),
    }
}

impl Ledger {
    /// Returns one rule per scope in key order. Refuse damaged rows without echoing their contents.
    pub fn quota_thresholds(&self) -> Result<Vec<QuotaThresholdRule>, LedgerError> {
        self.quota_thresholds_for_startup()?
            .ok_or_else(|| LedgerError::Unknown("app_settings.quota_thresholds contains invalid rules".into()))
    }

    /// Missing settings mean no rules. A damaged row disables routing rules until repaired,
    /// while a database error must still fail startup. Writes always use the strict reader.
    pub fn quota_thresholds_for_startup(&self) -> Result<Option<Vec<QuotaThresholdRule>>, LedgerError> {
        let raw = match read_raw_row_for(&self.conn(), QUOTA_THRESHOLDS_KEY)? {
            StoredRow::Missing => return Ok(Some(Vec::new())),
            StoredRow::NonText => return Ok(None),
            StoredRow::Text(raw) => raw,
        };
        let Ok(mut rules) = serde_json::from_str::<Vec<QuotaThresholdRule>>(&raw) else {
            return Ok(None);
        };
        rules.sort_unstable_by(|a, b| a.scope_key.cmp(&b.scope_key));
        if rules.windows(2).any(|pair| pair[0].scope_key == pair[1].scope_key)
            || rules.iter().any(|rule| validate_quota_threshold(&rule.scope_key, rule.threshold_pct).is_err())
        {
            return Ok(None);
        }
        Ok(Some(rules))
    }

    /// Atomically replace one rule, keeping the owner's chosen percentage when disabled.
    pub fn quota_threshold_set(&self, rule: &QuotaThresholdRule) -> Result<Vec<QuotaThresholdRule>, LedgerError> {
        validate_quota_threshold(&rule.scope_key, rule.threshold_pct)
            .map_err(|why| LedgerError::Unknown(why.into()))?;
        self.atomic(|| {
            let mut rules = self.quota_thresholds()?;
            match rules.binary_search_by(|stored| stored.scope_key.cmp(&rule.scope_key)) {
                Ok(index) => rules[index] = rule.clone(),
                Err(index) => rules.insert(index, rule.clone()),
            }
            let json = serde_json::to_string(&rules)
                .map_err(|_| LedgerError::Unknown("could not encode quota thresholds".into()))?;
            self.exec(
                "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![QUOTA_THRESHOLDS_KEY, json],
            )?;
            Ok(rules)
        })
    }

    /// Reads the host-wide Browser Use / Computer Use settings from
    /// `app_settings['host_capabilities']`. Defaults to `{ Native, Native, revision: 0 }` when the
    /// row is missing, non-text, or malformed.
    pub fn host_capabilities(&self) -> Result<HostCapabilitiesSettings, LedgerError> {
        let conn = self.conn();
        let StoredRow::Text(raw) = read_raw_row(&conn)? else {
            return Ok(HostCapabilitiesSettings::default());
        };
        let Ok(Value::Object(obj)) = serde_json::from_str::<Value>(&raw) else {
            return Ok(HostCapabilitiesSettings::default());
        };
        Ok(HostCapabilitiesSettings {
            browser_use: parse_mode_lenient(&obj, "browserUse"),
            computer_use: parse_mode_lenient(&obj, "computerUse"),
            revision: obj.get("revision").and_then(Value::as_u64).unwrap_or(0),
        })
    }

    /// Atomically updates `browser_use` and/or `computer_use` in
    /// `app_settings['host_capabilities']`, preserving unknown JSON fields semantically via
    /// `serde_json::Map` and bumping `revision` ONLY when at least one mode actually changes.
    /// Refuses to overwrite a malformed or non-text stored row without echoing raw stored values.
    pub fn host_capabilities_set(
        &self,
        browser_use: Option<CapabilityMode>,
        computer_use: Option<CapabilityMode>,
    ) -> Result<HostCapabilitiesSettings, LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let (mut stored, existed) = match read_raw_row(&conn)? {
                StoredRow::Missing => (Map::from_iter([("v".to_owned(), Value::from(1))]), false),
                StoredRow::NonText => {
                    return Err(LedgerError::Unknown(format!(
                        "app_settings.{KEY} is not UTF-8 text; repair the row before editing"
                    )));
                }
                StoredRow::Text(raw) => match serde_json::from_str::<Value>(&raw) {
                    Ok(Value::Object(obj)) => (obj, true),
                    Ok(_) => {
                        return Err(LedgerError::Unknown(format!(
                            "app_settings.{KEY} is not a JSON object; repair the row before editing"
                        )));
                    }
                    Err(_) => {
                        return Err(LedgerError::Unknown(format!(
                            "app_settings.{KEY} contains invalid JSON; repair the row before editing"
                        )));
                    }
                },
            };

            let current_browser = parse_mode_strict(&stored, "browserUse")?;
            let current_computer = parse_mode_strict(&stored, "computerUse")?;
            let current_revision = parse_revision_strict(&stored)?;

            let next_browser = browser_use.unwrap_or(current_browser);
            let next_computer = computer_use.unwrap_or(current_computer);
            let changed = next_browser != current_browser || next_computer != current_computer;
            let next_revision = if changed { current_revision.saturating_add(1) } else { current_revision };

            if changed || !existed {
                stored.entry("v".to_owned()).or_insert_with(|| Value::from(1));
                stored.insert("browserUse".to_owned(), Value::from(next_browser.word()));
                stored.insert("computerUse".to_owned(), Value::from(next_computer.word()));
                stored.insert("revision".to_owned(), Value::from(next_revision));
                let json = Value::Object(stored).to_string();
                conn.prepare_cached(
                    "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                )?
                .execute(params![KEY, json])?;
                // Atomically clear persisted Computer Use enable consent in the SAME SQLite
                // transaction whenever `computer_use` switches away from `ConsensFlow`, so a
                // crash or later write failure can never leave `Native` + `enabled = true`
                // (`m-6098`). Switching TO `ConsensFlow` NEVER enables desktop control.
                if next_computer != current_computer && next_computer != CapabilityMode::ConsensFlow {
                    conn.prepare_cached(
                        "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
                         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    )?
                    .execute(params![DESKTOP_CONTROL_ENABLED_KEY, "false"])?;
                }
            }

            Ok(HostCapabilitiesSettings {
                browser_use: next_browser,
                computer_use: next_computer,
                revision: next_revision,
            })
        })
    }

    /// Reads the saved per-host Computer Use enable/disable choice from
    /// `app_settings['desktop_control_enabled']` (`m-6098`). Fails closed to `false` when the row
    /// is missing, non-text, or malformed so host startup never fails or grants implicit access.
    pub fn desktop_control_enabled(&self) -> Result<bool, LedgerError> {
        self.enabled_setting(DESKTOP_CONTROL_ENABLED_KEY)
    }

    /// Persists the per-host Computer Use enable/disable choice in
    /// `app_settings['desktop_control_enabled']` (`m-6098`). Always overwrites cleanly (including
    /// any malformed prior value) so explicit Disable/Stop can never be blocked by a corrupt row.
    pub fn desktop_control_enabled_set(&self, enabled: bool) -> Result<(), LedgerError> {
        self.set_enabled_setting(DESKTOP_CONTROL_ENABLED_KEY, enabled)
    }

    /// Native harness memory is off unless this host explicitly opted in.
    pub fn native_memory_enabled(&self) -> Result<bool, LedgerError> {
        self.enabled_setting(NATIVE_MEMORY_ENABLED_KEY)
    }

    /// Independent of browser and computer modes and their verification revision.
    pub fn native_memory_enabled_set(&self, enabled: bool) -> Result<(), LedgerError> {
        self.set_enabled_setting(NATIVE_MEMORY_ENABLED_KEY, enabled)
    }

    fn enabled_setting(&self, key: &str) -> Result<bool, LedgerError> {
        Ok(matches!(read_raw_row_for(&self.conn(), key)?, StoredRow::Text(raw) if raw.trim() == "true"))
    }

    fn set_enabled_setting(&self, key: &str, enabled: bool) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO app_settings (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, if enabled { "true" } else { "false" }],
        )
    }
}
