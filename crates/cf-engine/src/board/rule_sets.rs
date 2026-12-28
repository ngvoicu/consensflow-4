//! The rule sets of this host: those ConsensFlow offers ([`built_in_rule_sets`]), then the person's
//! own. A thread is given a copy of one's rules; what becomes of the set later is nothing to it.

use cf_ledger::{LedgerError, RuleSet};
use cf_proto::{GlobalRules, RuleSetView};

use super::projects::{name_checked, rules_checked};
use super::{refused, Board, BoardError, Caller};
use crate::text::built_in_rule_sets;

/// The most rule sets the person may have of their own.
pub const MAX_CUSTOM_RULE_SETS: usize = 25;

/// What no set is called, as it says that a thread is given none.
const NO_RULES: [&str; 2] = ["none", "No rules"];

fn same_name(one: &str, other: &str) -> bool {
    one.to_lowercase() == other.to_lowercase()
}

/// Where in `own` the set `id` is, if it is the person's own and just as `expected` names it.
fn found(own: &[RuleSet], id: &str, expected: Option<&str>) -> Result<usize, BoardError> {
    if let Some(offered) = built_in_rule_sets().into_iter().find(|set| set.id == id) {
        return refused(format!(
            "{} comes with ConsensFlow and stays as it is: make a rule set of your own from it, and change that",
            offered.name
        ));
    }
    let Some(at) = own.iter().position(|set| set.id == id) else {
        return Err(BoardError::NotFound("this rule set is not there any more".to_owned()));
    };
    if Some(own[at].revision().as_str()) != expected {
        return refused("this rule set was changed since you opened it: open it again, then save or delete it");
    }
    Ok(at)
}

fn own_shown(set: &RuleSet) -> RuleSetView {
    RuleSetView {
        id: set.id.clone(),
        name: set.name.clone(),
        about: None,
        built_in: false,
        revision: Some(set.revision()),
        rules: set.rules.clone(),
    }
}

fn all_shown(own: &[RuleSet]) -> Vec<RuleSetView> {
    built_in_rule_sets().into_iter().chain(own.iter().map(own_shown)).collect()
}

impl Board {
    /// Every rule set of this host. Where the person's own cannot be read, which the ledger logs, those
    /// ConsensFlow offers are given alone, so that a project can be started all the same.
    pub fn rule_sets(&self, caller: &Caller) -> Result<Vec<RuleSetView>, BoardError> {
        Self::person_only(caller, "use the rule sets")?;
        match self.ledger.rule_sets() {
            Err(LedgerError::RuleSetsUnreadable(_)) => Ok(built_in_rule_sets()),
            own => Ok(all_shown(&own?)),
        }
    }

    /// Makes a rule set of the person's own (`id`: none), or changes and renames the one `id` names,
    /// every block of it. Refused where that one is not as `expected` names it
    /// ([`RuleSetView::revision`]), so that no change made meanwhile is lost. Returns it and every set.
    pub fn rule_set_save(
        &self,
        caller: &Caller,
        id: Option<&str>,
        expected: Option<&str>,
        name: &str,
        rules: &GlobalRules,
    ) -> Result<(RuleSetView, Vec<RuleSetView>), BoardError> {
        Self::person_only(caller, "use the rule sets")?;
        let name = name_checked("rule set", name)?;
        if NO_RULES.iter().any(|none| same_name(none, name)) {
            return refused(format!("{name:?} says that a thread has no rules: give the rule set another name"));
        }
        let rules = rules_checked(rules)?;
        self.ledger.atomic(|| {
            let mut own = self.ledger.rule_sets().map_err(unreadable)?;
            let at = match id {
                Some(id) => Some(found(&own, id, expected)?),
                None if expected.is_some() => {
                    return refused("a new rule set has no revision: say which one it changes")
                }
                None if own.len() >= MAX_CUSTOM_RULE_SETS => {
                    return refused(format!(
                        "you have {MAX_CUSTOM_RULE_SETS} rule sets of your own, the most there may be: delete one first"
                    ));
                }
                None => None,
            };
            let id = at.map_or_else(|| self.ledger.rule_set_id(), |at| Ok(own[at].id.clone()))?;
            // `cf4` takes the name of a set and its id alike: no name is the id of another.
            let mut others = all_shown(&own).into_iter().filter(|set| set.id != id);
            if others.any(|set| same_name(&set.name, name) || same_name(&set.id, name)) {
                return refused(format!("there is a rule set called {name:?} already: give this one another name"));
            }
            let saved = RuleSet { id, name: name.to_owned(), rules };
            let shown = own_shown(&saved);
            match at {
                Some(at) => own[at] = saved,
                None => own.push(saved),
            }
            let all = all_shown(&own);
            self.ledger.rule_sets_set(own)?;
            Ok((shown, all))
        })
    }

    /// Deletes a rule set of the person's own, refused as [`Board::rule_set_save`] refuses to change it.
    /// Returns every set that is left.
    pub fn rule_set_delete(&self, caller: &Caller, id: &str, expected: &str) -> Result<Vec<RuleSetView>, BoardError> {
        Self::person_only(caller, "use the rule sets")?;
        self.ledger.atomic(|| {
            let mut own = self.ledger.rule_sets().map_err(unreadable)?;
            own.remove(found(&own, id, Some(expected))?);
            let all = all_shown(&own);
            self.ledger.rule_sets_set(own)?;
            Ok(all)
        })
    }
}

/// Sets that cannot be read are written over by no save: it is refused in the ledger's words.
fn unreadable(why: LedgerError) -> BoardError {
    match why {
        LedgerError::RuleSetsUnreadable(_) => BoardError::Refused(why.to_string()),
        other => BoardError::Ledger(other),
    }
}
