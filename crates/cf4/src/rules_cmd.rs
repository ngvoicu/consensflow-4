//! The person's global rules on the command line (`cf4 rules`).

use cf_proto::{BoardCall, MemberRole};

use crate::args::Command;
use crate::command_line::{no_more, one, unknown_command, Line, Shape};
use crate::team_cmd::selectable_role;

/// One block of the person's global rules, as `cf4 rules` names it: `all`, for every role, a role's
/// word, or the Consensus Coordinator's.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RulesBlock {
    All,
    Role(MemberRole),
    ConsensusCoordinator,
}

impl RulesBlock {
    /// The block `word` names; refused, with every word there is, when it names none.
    pub fn from_word(word: &str) -> Result<Self, String> {
        if word == "all" {
            return Ok(Self::All);
        }
        if word == cf_proto::CONSENSUS_COORDINATOR {
            return Ok(Self::ConsensusCoordinator);
        }
        selectable_role(word, || {
            let words: Vec<&str> = MemberRole::ALL.iter().map(|role| role.word()).collect();
            format!(
                "global rules are for all or one role: all, {}, {}; not {word:?}",
                words.join(", "),
                cf_proto::CONSENSUS_COORDINATOR
            )
        })
        .map(Self::Role)
    }

    /// The word `cf4 rules` takes for it.
    pub fn word(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Role(role) => role.word(),
            Self::ConsensusCoordinator => cf_proto::CONSENSUS_COORDINATOR,
        }
    }

    /// The call that sets this block alone to `text` (empty clears it).
    pub fn set(self, text: String) -> BoardCall {
        let (mut all, mut roles, mut consensus_coordinator) = (None, Vec::new(), None);
        match self {
            Self::All => all = Some(text),
            Self::Role(role) => roles.push(cf_proto::RoleRules { role, text }),
            Self::ConsensusCoordinator => consensus_coordinator = Some(text),
        }
        BoardCall::GlobalRulesSet { all, roles, consensus_coordinator }
    }

    /// The one block `call` sets, when it sets one alone.
    pub fn set_by(call: &BoardCall) -> Option<Self> {
        let BoardCall::GlobalRulesSet { all, roles, consensus_coordinator } = call else { return None };
        match (all, roles.as_slice(), consensus_coordinator) {
            (Some(_), [], None) => Some(Self::All),
            (None, [one], None) => Some(Self::Role(one.role)),
            (None, [], Some(_)) => Some(Self::ConsensusCoordinator),
            _ => None,
        }
    }

    /// Its text in `rules`, empty when it has none.
    pub fn text_in(self, rules: &cf_proto::GlobalRules) -> &str {
        match self {
            Self::All => &rules.all,
            Self::Role(role) => rules.for_role(role).1,
            Self::ConsensusCoordinator => &rules.consensus_coordinator,
        }
    }

    /// What `cf4 rules set` sends for it, from the text as written, piped or read from a file:
    /// normalized here as the host keeps it ([`cf_proto::check_rules_block`]), so that no
    /// padding goes over the line. Refused here, as the host refuses it, when it is over what a
    /// block holds; and when nothing is left, since `clear` is how a block is emptied.
    pub fn checked_text(self, raw: &str) -> Result<String, String> {
        let whose = match self {
            Self::All => "all roles",
            Self::Role(_) | Self::ConsensusCoordinator => self.word(),
        };
        let text = cf_proto::check_rules_block(raw).map_err(|why| format!("Rules for {whose}: {why}"))?;
        if text.is_empty() {
            return Err(format!(
                "the rules' text is empty after trimming; to remove the block use: cf4 rules clear {}",
                self.word()
            ));
        }
        Ok(text)
    }
}

/// What `cf4 rules <command>` takes.
pub(crate) fn shape(verb: &[&str]) -> Shape {
    match verb {
        ["rules", "set"] => Shape { values: &["--file"], text_from: Some(3), ..Shape::default() },
        _ => Shape::default(),
    }
}

pub(crate) fn parse(line: &mut Line, verb: &[&str]) -> Result<Command, String> {
    Ok(match verb {
        ["rules"] => {
            no_more(&line.all, 1, "rules")?;
            Command::RulesShow { block: None }
        }
        ["rules", "show"] => {
            no_more(&line.all, 3, &line.written)?;
            Command::RulesShow { block: line.all.get(2).map(|word| RulesBlock::from_word(word)).transpose()? }
        }
        ["rules", "set"] => {
            let block = RulesBlock::from_word(one(&line.all, 2, "whose rules (all or a role)")?)?;
            let text = line.text_from(3, "the rules' text", false)?;
            // Piped or from a file, it is checked once it is read (`apply_text_source`).
            let text = if line.text_source.is_some() {
                text
            } else if line.all.len() > 3 {
                block.checked_text(&text)?
            } else {
                return Err("the rules' text is missing".to_owned());
            };
            Command::Call(block.set(text))
        }
        ["rules", "clear"] => {
            no_more(&line.all, 3, &line.written)?;
            let block = RulesBlock::from_word(one(&line.all, 2, "whose rules (all or a role)")?)?;
            Command::Call(block.set(String::new()))
        }
        _ => return Err(unknown_command(verb)),
    })
}
