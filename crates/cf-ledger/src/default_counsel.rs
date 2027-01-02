//! The person's Default Counsel, one for this host: `app_settings['default_counsel']`. Only a new
//! project's form reads it, so it stands apart from the Default Team, which existing projects
//! follow.

use cf_proto::DefaultCounsel;
use rusqlite::params;

use crate::{Ledger, LedgerError};

impl Ledger {
    /// The Default Counsel saved on this host; none where none ever was. One that cannot be read is
    /// an error, and is left as it is.
    pub fn default_counsel(&self) -> Result<Option<DefaultCounsel>, LedgerError> {
        let raw: Option<String> =
            self.one("SELECT value FROM app_settings WHERE key = 'default_counsel'", [], |row| Ok(Ok(row.get(0)?)))?;
        raw.map(|json| {
            serde_json::from_str(&json)
                .map_err(|why| why.to_string())
                .and_then(|config: DefaultCounsel| config.check().map(|()| config))
                .map_err(unreadable)
        })
        .transpose()
    }

    /// Saves it. Refused, and nothing saved, where it is more than a project may have
    /// ([`DefaultCounsel::check`]).
    pub fn default_counsel_set(&self, config: &DefaultCounsel) -> Result<(), LedgerError> {
        config.check().map_err(unreadable)?;
        let json = serde_json::to_string(config).map_err(|why| unreadable(why.to_string()))?;
        self.exec(
            "INSERT INTO app_settings (key, value) VALUES ('default_counsel', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![json],
        )
    }
}

fn unreadable(why: String) -> LedgerError {
    LedgerError::Unknown(format!("app_settings.default_counsel: {why}"))
}

#[cfg(test)]
mod tests {
    use cf_proto::{DefaultCoordinatorSpec, DefaultCounselSpec};

    use super::*;
    use crate::DefaultTeam;

    fn counsel(name: &str) -> DefaultCounselSpec {
        DefaultCounselSpec {
            name: name.to_owned(),
            harness: "claude".to_owned(),
            model: Some("opus".to_owned()),
            effort: Some("high".to_owned()),
            model_name: Some("Opus".to_owned()),
            args: vec!["--x".to_owned()],
            in_consensus: true,
        }
    }

    fn full() -> DefaultCounsel {
        DefaultCounsel {
            coordinator: Some(DefaultCoordinatorSpec {
                harness: "codex".to_owned(),
                model: None,
                effort: None,
                model_name: None,
                args: Vec::new(),
            }),
            counsels: ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12"].map(counsel).to_vec(),
        }
    }

    #[test]
    fn a_saved_default_counsel_is_read_back_and_an_empty_one_is_not_none() {
        let ledger = Ledger::in_memory().unwrap();
        assert_eq!(ledger.default_counsel().unwrap(), None);
        for config in [full(), DefaultCounsel::default()] {
            ledger.default_counsel_set(&config).unwrap();
            assert_eq!(ledger.default_counsel().unwrap(), Some(config));
        }
    }

    #[test]
    fn it_and_the_default_team_leave_each_other_alone() {
        let ledger = Ledger::in_memory().unwrap();
        ledger.default_counsel_set(&full()).unwrap();
        assert_eq!(ledger.default_team().unwrap(), None);
        let team = DefaultTeam::new(Vec::new()).unwrap();
        ledger.default_team_set(&team).unwrap();
        ledger.default_counsel_set(&DefaultCounsel::default()).unwrap();
        assert_eq!(ledger.default_team().unwrap(), Some(team));
        assert_eq!(ledger.default_counsel().unwrap(), Some(DefaultCounsel::default()));
    }

    #[test]
    fn a_thirteenth_counsel_is_refused_and_what_was_saved_stays() {
        let ledger = Ledger::in_memory().unwrap();
        ledger.default_counsel_set(&full()).unwrap();
        let mut thirteen = full();
        thirteen.counsels.push(counsel("c13"));
        let why = ledger.default_counsel_set(&thirteen).unwrap_err().to_string();
        assert!(why.contains("at most 12 Counsels, not 13"), "{why}");
        assert_eq!(ledger.default_counsel().unwrap(), Some(full()));

        let stored = [serde_json::to_string(&thirteen).unwrap(), "not json".to_owned(), "7".to_owned()];
        for stored in stored {
            ledger.exec("UPDATE app_settings SET value = ?1 WHERE key = 'default_counsel'", [&stored]).unwrap();
            let why = ledger.default_counsel().unwrap_err().to_string();
            assert!(why.contains("app_settings.default_counsel"), "{why}");
            let kept: Option<String> = ledger
                .one("SELECT value FROM app_settings WHERE key = 'default_counsel'", [], |row| Ok(Ok(row.get(0)?)))
                .unwrap();
            assert_eq!(kept, Some(stored));
        }
    }
}
