//! The person's own rule sets on this host: `app_settings['rule_sets']`. A thread is given a copy of
//! one, so no row of a thread's names a set. Which names and how many there may be is `cf-engine`'s.

use cf_proto::GlobalRules;
use rusqlite::params;
use rusqlite::types::ValueRef;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Ledger, LedgerError};

/// The form they are stored in; one of another is not read.
const VERSION: u32 = 1;

/// One rule set of the person's own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RuleSet {
    /// Given once ([`Ledger::rule_set_id`]), and kept however the set is renamed.
    pub id: String,
    pub name: String,
    pub rules: GlobalRules,
}

impl RuleSet {
    /// What names this very name and these very rules: a save says which it was made from.
    pub fn revision(&self) -> String {
        let named = serde_json::json!({ "name": self.name, "rules": self.rules }).to_string();
        Sha256::digest(named).iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

#[derive(Serialize, Deserialize)]
struct Stored {
    v: u32,
    sets: Vec<RuleSet>,
}

impl Ledger {
    /// The person's own rule sets, in the order they were made; none where none ever was. What is
    /// stored and cannot be read is said in the log, is [`LedgerError::RuleSetsUnreadable`], and is
    /// left as it is.
    pub fn rule_sets(&self) -> Result<Vec<RuleSet>, LedgerError> {
        let raw: Option<Option<String>> =
            self.one("SELECT value FROM app_settings WHERE key = 'rule_sets'", [], |row| {
                Ok(Ok(match row.get_ref(0)? {
                    ValueRef::Text(bytes) => std::str::from_utf8(bytes).ok().map(str::to_owned),
                    _ => None,
                }))
            })?;
        let Some(raw) = raw else { return Ok(Vec::new()) };
        let read = match raw {
            None => Err("it is not text".to_owned()),
            // Said by its place alone: the words of the error may hold some of the rules.
            Some(json) => serde_json::from_str(&json)
                .map_err(|why| format!("it cannot be read at line {}, column {}", why.line(), why.column()))
                .and_then(|stored: Stored| match stored.v {
                    VERSION => Ok(stored.sets),
                    other => Err(format!("it is of version {other}, and this build reads {VERSION}")),
                }),
        };
        read.map_err(|why| {
            tracing::warn!(why, "app_settings.rule_sets cannot be read: it is left as it is");
            LedgerError::RuleSetsUnreadable(why)
        })
    }

    /// Makes `sets` the person's own rule sets.
    pub fn rule_sets_set(&self, sets: Vec<RuleSet>) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO app_settings (key, value) VALUES ('rule_sets', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![serde_json::json!(Stored { v: VERSION, sets }).to_string()],
        )
    }

    /// An id for a new rule set, which no other has or had.
    pub fn rule_set_id(&self) -> Result<String, LedgerError> {
        Ok(self.conn().query_row("SELECT lower(hex(randomblob(8)))", [], |row| row.get(0))?)
    }
}

#[cfg(test)]
mod tests {
    use cf_proto::{MemberRole, RoleRules};

    use super::*;

    fn set(id: &str, name: &str, all: &str) -> RuleSet {
        let rules = GlobalRules {
            all: all.to_owned(),
            roles: vec![RoleRules { role: MemberRole::Worker, text: "Test it.".to_owned() }],
            consensus_coordinator: "Say who agreed.".to_owned(),
        };
        RuleSet { id: id.to_owned(), name: name.to_owned(), rules }
    }

    #[test]
    fn rule_sets_are_kept_whole_and_in_order_across_a_reopen() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let sets = vec![set("b", "House", "Be brief."), set("a", "Client", "Ünïcödé ✓\n\"quoted\"")];
        {
            let ledger = Ledger::open(&path).unwrap();
            assert_eq!(ledger.rule_sets().unwrap(), []);
            ledger.rule_sets_set(sets.clone()).unwrap();
        }
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.rule_sets().unwrap(), sets);
        ledger.rule_sets_set(Vec::new()).unwrap();
        assert_eq!(ledger.rule_sets().unwrap(), []);
    }

    #[test]
    fn a_revision_is_of_the_name_and_every_block_and_not_of_the_id() {
        let house = set("a", "House", "Be brief.");
        assert_eq!(house.revision().len(), 64);
        assert_eq!(set("b", "House", "Be brief.").revision(), house.revision());
        let mut others = vec![set("a", "house", "Be brief."), set("a", "House", "Be brief")];
        others.push(RuleSet { rules: GlobalRules { roles: Vec::new(), ..house.rules.clone() }, ..house.clone() });
        let coordinator = String::new();
        others.push(RuleSet {
            rules: GlobalRules { consensus_coordinator: coordinator, ..house.rules.clone() },
            ..house.clone()
        });
        for other in others {
            assert_ne!(other.revision(), house.revision(), "{other:?}");
        }
    }

    #[test]
    fn rule_sets_that_cannot_be_read_are_an_error_that_holds_none_of_them_and_stay_as_they_are() {
        let ledger = Ledger::in_memory().unwrap();
        ledger.rule_sets_set(Vec::new()).unwrap();
        for stored in [
            "'not json SECRET'",
            "'[]'",
            r#"'{"v":1}'"#,
            r#"'{"v":2,"sets":[]}'"#,
            r#"'{"v":1,"sets":[{"id":"a","name":"SECRET"}]}'"#,
            r#"'{"v":1,"sets":["SECRET"]}'"#,
            "CAST(x'FF' AS TEXT)",
            "x'7B7D'",
        ] {
            ledger.exec(&format!("UPDATE app_settings SET value = {stored} WHERE key = 'rule_sets'"), []).unwrap();
            let why = ledger.rule_sets().unwrap_err();
            assert!(matches!(why, LedgerError::RuleSetsUnreadable(_)), "{stored}: {why:?}");
            assert!(!why.to_string().contains("SECRET"), "{why}");
            let kept = ledger
                .one(&format!("SELECT value = {stored} FROM app_settings WHERE key = 'rule_sets'"), [], |row| {
                    Ok(Ok(row.get::<_, bool>(0)?))
                })
                .unwrap();
            assert_eq!(kept, Some(true), "{stored}");
        }
    }

    #[test]
    fn each_new_id_is_another() {
        let ledger = Ledger::in_memory().unwrap();
        let (one, other) = (ledger.rule_set_id().unwrap(), ledger.rule_set_id().unwrap());
        assert_eq!((one.len(), one == other), (16, false));
    }
}
