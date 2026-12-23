//! The person's Default Team, one for this host: `app_settings['default_team']`.

use cf_proto::{MemberRole, TeamSlot, Tier};
use rusqlite::params;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Ledger, LedgerError};

/// One member of the Default Team: the slot it fills and what it runs on, checked. It has no name:
/// each project gives it one of its own.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DefaultMember {
    pub role: MemberRole,
    pub tier: Tier,
    pub harness: String,
    /// What its launch passes.
    pub model: Option<String>,
    /// Its model as its harness's list names it, where it was checked against one.
    pub model_name: Option<String>,
    pub effort: Option<String>,
    pub args: Vec<String>,
}

impl DefaultMember {
    pub fn slot(&self) -> TeamSlot {
        TeamSlot { role: self.role, tier: self.tier }
    }

    /// Its model as the person picks it, and as it is compared.
    pub fn listed_model(&self) -> Option<&str> {
        self.model_name.as_deref().or(self.model.as_deref())
    }
}

/// The Default Team in its one stored form: its members in order, whatever order they came in, so
/// that the same team always has the same revision.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DefaultTeam {
    members: Vec<DefaultMember>,
    json: String,
}

impl DefaultTeam {
    /// Refuses a role that takes no tasks and a slot with more members than a project's may have.
    pub fn new(mut members: Vec<DefaultMember>) -> Result<Self, String> {
        for member in &mut members {
            member.role = member.role.effective();
            Self::may_hold(member.role)?;
        }
        members.sort_unstable();
        for slot in members.chunk_by(|one, next| one.slot() == next.slot()) {
            let (TeamSlot { role, tier }, most) = (slot[0].slot(), slot[0].role.slot_cap());
            if slot.len() > most {
                return Err(format!(
                    "the {} {} slot takes at most {most} team members, not {}",
                    tier.word(),
                    role.name(),
                    slot.len()
                ));
            }
        }
        let json = serde_json::to_string(&members).map_err(|why| why.to_string())?;
        Ok(Self { members, json })
    }

    /// Refuses a role that takes no tasks.
    pub fn may_hold(role: MemberRole) -> Result<(), String> {
        if role.takes_tasks() {
            return Ok(());
        }
        let taking = MemberRole::taking_words();
        Err(format!("the Default Team is of the roles that take tasks ({taking}), not of the Chief or Counsel"))
    }

    pub fn members(&self) -> &[DefaultMember] {
        &self.members
    }

    /// The members of one slot.
    pub fn in_slot(&self, slot: TeamSlot) -> Vec<&DefaultMember> {
        self.members.iter().filter(|member| member.slot() == slot).collect()
    }

    /// What names this very team: a save says which one it was made from.
    pub fn revision(&self) -> String {
        Sha256::digest(self.json.as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
    }
}

impl Ledger {
    /// The Default Team saved on this host; none where none ever was. One that cannot be read is an
    /// error, and is left as it is.
    pub fn default_team(&self) -> Result<Option<DefaultTeam>, LedgerError> {
        let raw: Option<String> =
            self.one("SELECT value FROM app_settings WHERE key = 'default_team'", [], |row| Ok(Ok(row.get(0)?)))?;
        raw.map(|json| {
            serde_json::from_str(&json)
                .map_err(|why| why.to_string())
                .and_then(DefaultTeam::new)
                .map_err(|why| LedgerError::Unknown(format!("app_settings.default_team: {why}")))
        })
        .transpose()
    }

    pub fn default_team_set(&self, team: &DefaultTeam) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO app_settings (key, value) VALUES ('default_team', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![team.json],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn on(role: MemberRole, tier: Tier, harness: &str) -> DefaultMember {
        let harness = harness.to_owned();
        DefaultMember { role, tier, harness, model: None, model_name: None, effort: None, args: Vec::new() }
    }

    #[test]
    fn a_saved_default_team_is_read_back_and_an_empty_one_is_not_none() {
        let ledger = Ledger::in_memory().unwrap();
        assert_eq!(ledger.default_team().unwrap(), None);
        let mut devin = on(MemberRole::Reviewer, Tier::Critical, "devin");
        devin.model = Some("swe-low".to_owned());
        devin.model_name = Some("swe".to_owned());
        devin.effort = Some("low".to_owned());
        devin.args = vec!["--x".to_owned()];
        assert_eq!(devin.listed_model(), Some("swe"));
        for members in [vec![devin, on(MemberRole::Worker, Tier::Light, "pi")], Vec::new()] {
            let team = DefaultTeam::new(members).unwrap();
            ledger.default_team_set(&team).unwrap();
            assert_eq!(ledger.default_team().unwrap(), Some(team));
        }
    }

    /// The order it came in and the role Advisor, which is Architect now, make it no other team;
    /// anything a member runs on does.
    #[test]
    fn a_default_team_has_one_revision_however_it_is_written() {
        let worker = on(MemberRole::Worker, Tier::Standard, "pi");
        let team = |members: &[DefaultMember]| DefaultTeam::new(members.to_vec()).unwrap();
        let one = team(&[worker.clone(), on(MemberRole::Architect, Tier::Light, "claude")]);
        let same = team(&[on(MemberRole::Advisor, Tier::Light, "claude"), worker.clone()]);
        assert_eq!((one.members(), one.revision()), (same.members(), same.revision()));
        assert_eq!(one.revision().len(), 64);
        let changed: [fn(&mut DefaultMember); 6] = [
            |one| one.role = MemberRole::Tester,
            |one| one.tier = Tier::Light,
            |one| one.harness = "codex".to_owned(),
            |one| one.model = Some("m-1".to_owned()),
            |one| one.effort = Some("high".to_owned()),
            |one| one.args = vec!["--x".to_owned()],
        ];
        let alone = DefaultTeam::new(vec![worker.clone()]).unwrap().revision();
        for change in changed {
            let mut other = worker.clone();
            change(&mut other);
            assert_ne!(DefaultTeam::new(vec![other.clone()]).unwrap().revision(), alone, "{other:?}");
        }
    }

    #[test]
    fn a_default_team_holds_the_roles_that_take_tasks_and_five_to_a_slot() {
        for role in [MemberRole::Chief, MemberRole::Counsel] {
            let why = DefaultTeam::new(vec![on(role, Tier::Standard, "pi")]).unwrap_err();
            assert!(why.contains("not of the Chief or Counsel"), "{why}");
        }
        for role in MemberRole::TAKING {
            let slot = |many| vec![on(role, Tier::Complex, "pi"); many];
            assert_eq!(DefaultTeam::new(slot(5)).unwrap().members().len(), 5);
            let why = DefaultTeam::new(slot(6)).unwrap_err();
            assert!(why.contains("at most 5 team members, not 6"), "{why}");
        }
    }

    #[test]
    fn a_default_team_that_cannot_be_read_is_an_error_and_stays_as_it_is() {
        let ledger = Ledger::in_memory().unwrap();
        ledger.default_team_set(&DefaultTeam::new(Vec::new()).unwrap()).unwrap();
        let chief = serde_json::to_string(&[on(MemberRole::Chief, Tier::Light, "pi")]).unwrap();
        for stored in ["not json", "{}", r#"[{"role":"worker"}]"#, &chief] {
            ledger.exec("UPDATE app_settings SET value = ?1 WHERE key = 'default_team'", [stored]).unwrap();
            let why = ledger.default_team().unwrap_err().to_string();
            assert!(why.contains("app_settings.default_team"), "{why}");
            let kept: Option<String> = ledger
                .one("SELECT value FROM app_settings WHERE key = 'default_team'", [], |row| Ok(Ok(row.get(0)?)))
                .unwrap();
            assert_eq!(kept.as_deref(), Some(stored));
        }
    }
}
