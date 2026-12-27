//! The person's rules on the command line (`cf4 rules`): a thread's, or the Default ones a new
//! thread begins with.

use cf_proto::{BoardCall, GlobalRulesView, MemberRole};

use crate::args::Command;
use crate::command_line::{no_more, one, unknown_command, Line, Shape};
use crate::team_cmd::selectable_role;

/// Whose rules a `cf4 rules` command is about, as its line says.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RulesOf {
    /// `--project <slug>`: that thread's own.
    Thread,
    /// `--default`: those a new thread begins with a copy of.
    Default,
}

impl RulesOf {
    /// The one the line names; refused, with both ways, when it names none or both.
    fn named(default: bool, project: bool) -> Result<Self, String> {
        match (default, project) {
            (true, false) => Ok(Self::Default),
            (false, true) => Ok(Self::Thread),
            (false, false) => Err("each thread has rules of its own. Say whose: cf4 rules --project <slug> for one \
                                   thread's, or cf4 rules --default for those a new project or thread begins with"
                .to_owned()),
            (true, true) => Err("give --project <slug> or --default, not both: a change of the Default rules \
                                 changes no thread there is"
                .to_owned()),
        }
    }

    /// What says it on the line.
    pub fn option(self) -> &'static str {
        match self {
            Self::Thread => "--project <slug>",
            Self::Default => "--default",
        }
    }

    /// The call that reads them.
    pub fn read(self) -> BoardCall {
        match self {
            Self::Thread => BoardCall::ThreadRulesGet,
            Self::Default => BoardCall::GlobalRulesGet,
        }
    }
}

/// One block of the person's rules, as `cf4 rules` names it: `all`, for every role, a role's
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
                "rules are for all or one role: all, {}, {}; not {word:?}",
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

    /// The call that sets this block of the Default rules to `text` (empty clears it).
    pub fn set_default(self, text: String) -> BoardCall {
        let (mut all, mut roles, mut consensus_coordinator) = (None, Vec::new(), None);
        match self {
            Self::All => all = Some(text),
            Self::Role(role) => roles.push(cf_proto::RoleRules { role, text }),
            Self::ConsensusCoordinator => consensus_coordinator = Some(text),
        }
        BoardCall::GlobalRulesSet { all, roles, consensus_coordinator }
    }

    /// The call that sets this block to `text` in a thread's rules, read as `now`. The host is given
    /// them whole: every other block goes as it was read, and is refused where they changed since.
    pub fn set_in_thread(self, now: GlobalRulesView, text: String) -> BoardCall {
        let cf_proto::GlobalRules { mut all, mut roles, mut consensus_coordinator } = now.rules;
        match self {
            Self::All => all = text,
            Self::Role(role) => {
                roles.retain(|block| block.role != role);
                roles.push(cf_proto::RoleRules { role, text });
            }
            Self::ConsensusCoordinator => consensus_coordinator = text,
        }
        BoardCall::ThreadRulesSet { expected_revision: now.revision, all, roles, consensus_coordinator }
    }

    /// Its text in `rules`, empty when it has none.
    pub fn text_in(self, rules: &cf_proto::GlobalRules) -> &str {
        match self {
            Self::All => &rules.all,
            Self::Role(role) => rules.for_role(role).1,
            Self::ConsensusCoordinator => &rules.consensus_coordinator,
        }
    }

    /// What `cf4 rules set` sends for it of the rules `of`, from the text as written, piped or read from a file:
    /// normalized here as the host keeps it ([`cf_proto::check_rules_block`]), so that no
    /// padding goes over the line. Refused here, as the host refuses it, when it is over what a
    /// block holds; and when nothing is left, since `clear` is how a block is emptied.
    pub fn checked_text(self, of: RulesOf, raw: &str) -> Result<String, String> {
        let whose = match self {
            Self::All => "all roles",
            Self::Role(_) | Self::ConsensusCoordinator => self.word(),
        };
        let text = cf_proto::check_rules_block(raw).map_err(|why| format!("Rules for {whose}: {why}"))?;
        if text.is_empty() {
            return Err(format!(
                "the rules' text is empty after trimming; to remove the block use: cf4 rules {} clear {}",
                of.option(),
                self.word()
            ));
        }
        Ok(text)
    }
}

/// What `cf4 rules <command>` takes.
pub(crate) fn shape(verb: &[&str]) -> Shape {
    let switches = &["--default"];
    match verb {
        ["rules", "set"] => Shape { switches, values: &["--file"], text_from: Some(3), ..Shape::default() },
        _ => Shape { switches, ..Shape::default() },
    }
}

/// `project`: whether the line names one (`--project`).
pub(crate) fn parse(line: &mut Line, verb: &[&str], project: bool) -> Result<Command, String> {
    let of = RulesOf::named(line.switch("--default"), project);
    Ok(match verb {
        ["rules"] => {
            no_more(&line.all, 1, "rules")?;
            Command::RulesShow { of: of?, block: None }
        }
        ["rules", "show"] => {
            no_more(&line.all, 3, &line.written)?;
            let block = line.all.get(2).map(|word| RulesBlock::from_word(word)).transpose()?;
            Command::RulesShow { of: of?, block }
        }
        ["rules", "set"] => {
            let (of, block) = (of?, block_named(line)?);
            let text = line.text_from(3, "the rules' text", false)?;
            // Piped or from a file, it is checked once it is read (`apply_text_source`).
            let text = if line.text_source.is_some() {
                text
            } else if line.all.len() > 3 {
                block.checked_text(of, &text)?
            } else {
                return Err("the rules' text is missing".to_owned());
            };
            Command::RulesSet { of, block, text }
        }
        ["rules", "clear"] => {
            no_more(&line.all, 3, &line.written)?;
            Command::RulesSet { of: of?, block: block_named(line)?, text: String::new() }
        }
        _ => return Err(unknown_command(verb)),
    })
}

fn block_named(line: &Line) -> Result<RulesBlock, String> {
    RulesBlock::from_word(one(&line.all, 2, "whose rules (all or a role)")?)
}
