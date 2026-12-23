//! The person's Default Counsel on this host: what a new project's form starts with. No project
//! follows it, unlike the Default Team.

use cf_proto::DefaultCounsel;

use super::{check_member_name, refused, Board, BoardError, Caller};

impl Board {
    /// The person's Default Counsel; none where none was ever saved.
    pub fn default_counsel(&self, caller: &Caller) -> Result<Option<DefaultCounsel>, BoardError> {
        Self::person_only(caller, "use the Default Counsel")?;
        Ok(self.ledger.default_counsel()?)
    }

    /// Saves the Default Counsel. Refused where a project could not be made with it.
    pub fn default_counsel_set(&self, caller: &Caller, config: &DefaultCounsel) -> Result<(), BoardError> {
        Self::person_only(caller, "use the Default Counsel")?;
        config.check().or_else(refused)?;
        for counsel in &config.counsels {
            check_member_name(&counsel.name)?;
        }
        Ok(self.ledger.default_counsel_set(config)?)
    }
}
