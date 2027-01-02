//! The person's Default Counsel on this host: the Counsels and the Consensus Coordinator a new
//! project's form starts with. It fills in that form and nothing else: no project there is
//! changes with it, unlike the Default Team ([`crate::BoardCall::DefaultTeamSet`]).

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::board::MemberRole;

/// What the Consensus Coordinator of a new project runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DefaultCoordinatorSpec {
    pub harness: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Its model as its harness's list names it, where it was picked from one.
    #[serde(default)]
    pub model_name: Option<String>,
    /// The person's own arguments for the harness, each as one argument.
    #[serde(default)]
    pub args: Vec<String>,
}

/// One Counsel of a new project.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DefaultCounselSpec {
    pub name: String,
    pub harness: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub effort: Option<String>,
    /// Its model as its harness's list names it, where it was picked from one.
    #[serde(default)]
    pub model_name: Option<String>,
    /// The person's own arguments for the harness, each as one argument.
    #[serde(default)]
    pub args: Vec<String>,
    /// Whether it takes part in the Consensus Group.
    #[serde(default)]
    pub in_consensus: bool,
}

/// The Default Counsel: at most one Consensus Coordinator, and as many Counsels as a project has
/// places for ([`MemberRole::slot_cap`]).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DefaultCounsel {
    #[serde(default)]
    pub coordinator: Option<DefaultCoordinatorSpec>,
    #[serde(default)]
    pub counsels: Vec<DefaultCounselSpec>,
}

impl DefaultCounsel {
    /// Refuses more Counsels than a project may have, and two of one name.
    pub fn check(&self) -> Result<(), String> {
        let most = MemberRole::Counsel.slot_cap();
        if self.counsels.len() > most {
            return Err(format!("the Default Counsel holds at most {most} Counsels, not {}", self.counsels.len()));
        }
        for (at, one) in self.counsels.iter().enumerate() {
            if self.counsels[..at].iter().any(|before| before.name == one.name) {
                return Err(format!("the Default Counsel names @{} twice", one.name));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_holds_twelve_counsels_beside_the_coordinator_and_no_thirteenth() {
        let counsel = |n: usize| DefaultCounselSpec {
            name: format!("c{n}"),
            harness: "claude".to_owned(),
            model: None,
            effort: None,
            model_name: None,
            args: Vec::new(),
            in_consensus: true,
        };
        let coordinator = DefaultCoordinatorSpec {
            harness: "claude".to_owned(),
            model: None,
            effort: None,
            model_name: None,
            args: Vec::new(),
        };
        let mut config = DefaultCounsel { coordinator: Some(coordinator), counsels: (1..=12).map(counsel).collect() };
        assert_eq!(config.check(), Ok(()));
        config.counsels.push(counsel(13));
        assert_eq!(config.check(), Err("the Default Counsel holds at most 12 Counsels, not 13".to_owned()));
    }
}
