//! The person's rules on the command line (`cf4 rules`): a thread's, and the rule sets a thread is
//! given a copy of.

use cf_proto::{BoardCall, BoardReply, GlobalRules, GlobalRulesView, MemberRole, RuleSetView};

use crate::args::Command;
use crate::catalog::CatalogError;
use crate::command_line::{no_more, one, unknown_command, Line, Shape};
use crate::team_cmd::selectable_role;
use crate::{render, CallError, TransportKind};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RulesCommand {
    /// `cf4 rules (--project <slug>|--set <set>) [show [<all|role>]]`: every block, or one.
    Show { of: RulesOf, block: Option<RulesBlock> },
    /// `cf4 rules (--project <slug>|--set <set>) set|clear <all|role>`: one block's text, none to clear it.
    Set { of: RulesOf, block: RulesBlock, text: String },
    /// `cf4 rules --project <slug> apply <set>|none`: every block of a thread's rules made the set's.
    Apply { set: String },
    /// `cf4 rules create "<name>" [--from <set>]`: a set of the person's own, empty or a copy of another.
    Create { name: String, from: Option<String> },
    /// `cf4 rules rename <set> "<name>"`.
    Rename { set: String, name: String },
    /// `cf4 rules delete <set>`.
    Delete { set: String },
}

/// Whose rules a `cf4 rules` command is about, as its line says.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RulesOf {
    /// `--project <slug>`: that thread's own.
    Thread,
    /// `--set <set>`: those of the rule set of this id or name.
    Set(String),
}

impl RulesOf {
    /// The one the line names; refused, with both ways, when it names none or both.
    fn named(set: Option<String>, project: bool) -> Result<Self, String> {
        match (set, project) {
            (Some(set), false) => Ok(Self::Set(set)),
            (None, true) => Ok(Self::Thread),
            (None, false) => Err("each thread has rules of its own. Say whose: cf4 rules --project <slug> for one \
                                  thread's, or cf4 rules --set \"<name>\" for those of a rule set (cf4 rules sets \
                                  lists them)"
                .to_owned()),
            (Some(_), true) => Err("give --project <slug> or --set \"<name>\", not both: a change of a rule set \
                                    changes no thread there is"
                .to_owned()),
        }
    }

    /// What says it on the line.
    pub fn option(&self) -> String {
        match self {
            Self::Thread => "--project <slug>".to_owned(),
            Self::Set(set) => format!("--set {set:?}"),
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

    /// Makes `text` this block of `rules` (empty clears it).
    fn put_in(self, rules: &mut GlobalRules, text: String) {
        match self {
            Self::All => rules.all = text,
            Self::Role(role) => {
                rules.roles.retain(|block| block.role != role);
                rules.roles.push(cf_proto::RoleRules { role, text });
            }
            Self::ConsensusCoordinator => rules.consensus_coordinator = text,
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

    /// What `cf4 rules set` sends for it of the rules `of`, from the text as written, piped or read from a file:
    /// normalized here as the host keeps it ([`cf_proto::check_rules_block`]), so that no
    /// padding goes over the line. Refused here, as the host refuses it, when it is over what a
    /// block holds; and when nothing is left, since `clear` is how a block is emptied.
    pub fn checked_text(self, of: &RulesOf, raw: &str) -> Result<String, String> {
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
    // Taken only to say what stands in its place.
    let switches = &["--default"];
    match verb {
        ["rules", "set"] => Shape { switches, values: &["--set", "--file"], text_from: Some(3), ..Shape::default() },
        ["rules", "create"] => Shape { switches, values: &["--from"], ..Shape::default() },
        ["rules", "sets" | "list" | "apply" | "rename" | "delete"] => Shape { switches, ..Shape::default() },
        _ => Shape { switches, values: &["--set"], ..Shape::default() },
    }
}

/// `project`: whether the line names one (`--project`).
pub(crate) fn parse(line: &mut Line, verb: &[&str], project: bool) -> Result<Command, String> {
    if line.switch("--default") {
        return Err(
            "there are no Default rules any more: a new project begins with the rules you give it (cf4 project \
                    add … --rules \"<set>\"), and a new thread with a copy of its source's. Keep rules to use again in \
                    a rule set: cf4 rules sets lists them, and cf4 rules --set \"<name>\" shows or changes one"
                .to_owned(),
        );
    }
    let of = RulesOf::named(line.option("--set"), project);
    let command = match verb {
        ["rules"] => {
            no_more(&line.all, 1, "rules")?;
            RulesCommand::Show { of: of?, block: None }
        }
        ["rules", "show"] => {
            no_more(&line.all, 3, &line.written)?;
            let block = line.all.get(2).map(|word| RulesBlock::from_word(word)).transpose()?;
            RulesCommand::Show { of: of?, block }
        }
        ["rules", "set"] => {
            let (of, block) = (of?, block_named(line)?);
            let text = line.text_from(3, "the rules' text", false)?;
            // Piped or from a file, it is checked once it is read (`apply_text_source`).
            let text = if line.text_source.is_some() {
                text
            } else if line.all.len() > 3 {
                block.checked_text(&of, &text)?
            } else {
                return Err("the rules' text is missing".to_owned());
            };
            RulesCommand::Set { of, block, text }
        }
        ["rules", "clear"] => {
            no_more(&line.all, 3, &line.written)?;
            RulesCommand::Set { of: of?, block: block_named(line)?, text: String::new() }
        }
        ["rules", "apply"] => {
            no_more(&line.all, 3, &line.written)?;
            if !project {
                return Err(
                    "say which thread is given the rules: cf4 rules --project <slug> apply \"<set>\"".to_owned()
                );
            }
            RulesCommand::Apply { set: set_named(line)? }
        }
        ["rules", "sets" | "list"] => {
            no_more(&line.all, 2, &line.written)?;
            host_only(project)?;
            return Ok(Command::Call(BoardCall::RuleSetsList));
        }
        ["rules", "create"] => {
            no_more(&line.all, 3, &line.written)?;
            host_only(project)?;
            let name = one(&line.all, 2, "the new rule set's name")?.to_owned();
            RulesCommand::Create { name, from: line.option("--from") }
        }
        ["rules", "rename"] => {
            no_more(&line.all, 4, &line.written)?;
            host_only(project)?;
            RulesCommand::Rename { set: set_named(line)?, name: one(&line.all, 3, "its new name")?.to_owned() }
        }
        ["rules", "delete"] => {
            no_more(&line.all, 3, &line.written)?;
            host_only(project)?;
            RulesCommand::Delete { set: set_named(line)? }
        }
        _ => return Err(unknown_command(verb)),
    };
    Ok(Command::Rules(command))
}

fn host_only(project: bool) -> Result<(), String> {
    if project {
        return Err("rule sets belong to the host, not to one thread: leave out --project".to_owned());
    }
    Ok(())
}

fn block_named(line: &Line) -> Result<RulesBlock, String> {
    RulesBlock::from_word(one(&line.all, 2, "whose rules (all or a role)")?)
}

fn set_named(line: &Line) -> Result<String, String> {
    one(&line.all, 2, "which rule set (its name or id)").map(str::to_owned)
}

/// Asks the host one call.
pub(crate) type Ask<'a> = &'a mut dyn FnMut(BoardCall) -> Result<BoardReply, CallError>;

fn unreadable() -> CallError {
    CallError::transport(TransportKind::Protocol, "the host's answer could not be read")
}

/// Carries `command` out: what is printed of it, a reply no words here are for as `show` has it.
pub(crate) fn run(
    command: RulesCommand,
    json: bool,
    ask: Ask<'_>,
    show: &dyn Fn(&BoardCall, &BoardReply) -> String,
) -> Result<String, CallError> {
    match command {
        RulesCommand::Show { of: RulesOf::Thread, block } => {
            let call = BoardCall::ThreadRulesGet;
            let reply = ask(call.clone())?;
            Ok(match (&reply, block) {
                (BoardReply::ThreadRules { settings, .. }, Some(block)) if json => {
                    render::rules_block_json(settings, block)
                }
                (BoardReply::ThreadRules { settings, .. }, _) if !json => render::rules(settings, None, block),
                _ => show(&call, &reply),
            })
        }
        RulesCommand::Show { of: RulesOf::Set(named), block } => {
            let (sets, block_max_bytes) = rule_sets(ask)?;
            let set = find_set(&sets, &named)?;
            let view = set_view(&set, block_max_bytes);
            Ok(match block {
                Some(block) if json => render::rules_block_json(&view, block),
                None if json => serde_json::to_string_pretty(&set).unwrap_or_default() + "\n",
                _ => render::rules(&view, Some(&set), block),
            })
        }
        RulesCommand::Set { of: RulesOf::Thread, block, text } => {
            let now = thread_rules(ask)?;
            let mut rules = now.rules;
            block.put_in(&mut rules, text);
            let call = thread_rules_set(now.revision, rules);
            let reply = ask(call.clone())?;
            Ok(match &reply {
                BoardReply::ThreadRules { settings, notified } if !json => {
                    render::rules_set(settings, None, block, notified)
                }
                _ => show(&call, &reply),
            })
        }
        RulesCommand::Set { of: RulesOf::Set(named), block, text } => {
            let RuleSetView { id, revision, name, mut rules, .. } = own_set(ask, &named)?;
            block.put_in(&mut rules, text);
            let call = BoardCall::RuleSetSave { id: Some(id), expected_revision: revision, name, rules };
            let reply = ask(call.clone())?;
            Ok(match &reply {
                BoardReply::RuleSetSaved { set, block_max_bytes, .. } if !json => {
                    render::rules_set(&set_view(set, *block_max_bytes), Some(set), block, &[])
                }
                _ => show(&call, &reply),
            })
        }
        RulesCommand::Apply { set } => {
            let set = set_or_none(ask, &set)?;
            let rules = set.as_ref().map(|set| set.rules.clone()).unwrap_or_default();
            let call = thread_rules_set(thread_rules(ask)?.revision, rules);
            let reply = ask(call.clone())?;
            Ok(match &reply {
                BoardReply::ThreadRules { notified, .. } if !json => render::rules_applied(set.as_ref(), notified),
                _ => show(&call, &reply),
            })
        }
        RulesCommand::Create { name, from } => {
            let rules = from.map(|set| rules_of_set(ask, &set)).transpose()?.unwrap_or_default();
            let call = BoardCall::RuleSetSave { id: None, expected_revision: None, name, rules };
            ask(call.clone()).map(|reply| show(&call, &reply))
        }
        RulesCommand::Rename { set, name } => {
            let RuleSetView { id, revision, rules, .. } = own_set(ask, &set)?;
            let call = BoardCall::RuleSetSave { id: Some(id), expected_revision: revision, name, rules };
            ask(call.clone()).map(|reply| show(&call, &reply))
        }
        RulesCommand::Delete { set } => {
            let RuleSetView { id, revision, .. } = own_set(ask, &set)?;
            let call = BoardCall::RuleSetDelete { id, expected_revision: revision.unwrap_or_default() };
            ask(call.clone()).map(|reply| show(&call, &reply))
        }
    }
}

/// The rules of the set `named`, by its id or its name; none for `none`. A new project or thread is given
/// them too (`--rules`).
pub(crate) fn rules_of_set(ask: Ask<'_>, named: &str) -> Result<GlobalRules, CallError> {
    Ok(set_or_none(ask, named)?.map(|set| set.rules).unwrap_or_default())
}

fn set_or_none(ask: Ask<'_>, named: &str) -> Result<Option<RuleSetView>, CallError> {
    if named.eq_ignore_ascii_case("none") {
        return Ok(None);
    }
    find_set(&rule_sets(ask)?.0, named).map(Some)
}

/// The set of the person's own `named`: one ConsensFlow offers is not theirs to change.
fn own_set(ask: Ask<'_>, named: &str) -> Result<RuleSetView, CallError> {
    let set = find_set(&rule_sets(ask)?.0, named)?;
    if set.built_in {
        let why = format!("{} comes with ConsensFlow and stays as it is. {}", set.name, render::copy_of_set(&set));
        return Err(CallError::local(CatalogError::BOARD_REFUSED, why));
    }
    Ok(set)
}

/// The set of the id `named`, or of that name in whatever case.
fn find_set(sets: &[RuleSetView], named: &str) -> Result<RuleSetView, CallError> {
    let called = named.trim().to_lowercase();
    let found =
        sets.iter().find(|set| set.id == named).or_else(|| sets.iter().find(|set| set.name.to_lowercase() == called));
    found.cloned().ok_or_else(|| {
        let names: Vec<String> = sets.iter().map(|set| format!("{:?}", set.name)).collect();
        let why = format!("there is no rule set {named:?}. There are: {}", names.join(", "));
        CallError::local(CatalogError::BOARD_REFUSED, why)
    })
}

/// Every rule set, and the most one block may hold.
fn rule_sets(ask: Ask<'_>) -> Result<(Vec<RuleSetView>, u32), CallError> {
    match ask(BoardCall::RuleSetsList)? {
        BoardReply::RuleSets { sets, block_max_bytes, .. } => Ok((sets, block_max_bytes)),
        _ => Err(unreadable()),
    }
}

fn thread_rules(ask: Ask<'_>) -> Result<GlobalRulesView, CallError> {
    match ask(BoardCall::ThreadRulesGet)? {
        BoardReply::ThreadRules { settings, .. } => Ok(settings),
        _ => Err(unreadable()),
    }
}

/// The call that makes `rules` a thread's, which had those `expected_revision` names. The host is given
/// them whole, and refuses them where the thread's changed since.
fn thread_rules_set(expected_revision: Option<String>, rules: GlobalRules) -> BoardCall {
    let GlobalRules { all, roles, consensus_coordinator } = rules;
    BoardCall::ThreadRulesSet { expected_revision, all, roles, consensus_coordinator }
}

/// The rules of `set` as a thread's are shown.
fn set_view(set: &RuleSetView, block_max_bytes: u32) -> GlobalRulesView {
    GlobalRulesView {
        revision: set.revision.clone(),
        rules: set.rules.clone(),
        block_max_bytes,
        built_in: None,
        architect_archive: None,
    }
}

#[cfg(test)]
mod tests {
    use cf_proto::RoleRules;

    use super::*;

    fn block(role: MemberRole, text: &str) -> RoleRules {
        RoleRules { role, text: text.to_owned() }
    }

    fn full() -> GlobalRules {
        GlobalRules {
            all: "Be brief.".to_owned(),
            roles: vec![block(MemberRole::Chief, "Plan first."), block(MemberRole::Worker, "Test first.")],
            consensus_coordinator: "Say who agreed.".to_owned(),
        }
    }

    fn sets() -> Vec<RuleSetView> {
        let set = |id: &str, name: &str, revision: Option<&str>, rules| RuleSetView {
            id: id.to_owned(),
            name: name.to_owned(),
            about: None,
            built_in: revision.is_none(),
            revision: revision.map(str::to_owned),
            rules,
        };
        let marketing = GlobalRules { all: "Be warm.".to_owned(), ..GlobalRules::default() };
        vec![set("marketing", "Marketing", None, marketing), set("a1", "Élan", Some("rev-1"), full())]
    }

    /// Runs `command` against a host whose thread has [`full`] rules: what it is asked besides the reads,
    /// and what is printed.
    fn carried_out(command: RulesCommand) -> (Vec<BoardCall>, Result<String, String>) {
        let mut changes = Vec::new();
        let (block_max_bytes, built_in) = (2_500, None);
        let mut ask = |call: BoardCall| {
            let settings = |rules| GlobalRulesView {
                revision: Some("rev-t".to_owned()),
                rules,
                block_max_bytes,
                built_in: None,
                architect_archive: None,
            };
            Ok(match call.clone() {
                BoardCall::RuleSetsList => {
                    return Ok(BoardReply::RuleSets { sets: sets(), block_max_bytes, built_in: built_in.clone() })
                }
                BoardCall::ThreadRulesGet => {
                    return Ok(BoardReply::ThreadRules { settings: settings(full()), notified: Vec::new() })
                }
                BoardCall::ThreadRulesSet { all, roles, consensus_coordinator, .. } => {
                    changes.push(call);
                    let rules = GlobalRules { all, roles, consensus_coordinator };
                    BoardReply::ThreadRules { settings: settings(rules), notified: Vec::new() }
                }
                BoardCall::RuleSetSave { name, rules, .. } => {
                    changes.push(call);
                    let set = RuleSetView { name, rules, ..sets().remove(1) };
                    BoardReply::RuleSetSaved { set, sets: Vec::new(), block_max_bytes, built_in: built_in.clone() }
                }
                BoardCall::RuleSetDelete { id, .. } => {
                    changes.push(call);
                    BoardReply::RuleSetDeleted { id, sets: Vec::new(), block_max_bytes, built_in: built_in.clone() }
                }
                other => panic!("unexpected call: {other:?}"),
            })
        };
        let said = run(command, false, &mut ask, &|_, reply| format!("{reply:?}"));
        (changes, said.map_err(|why| why.message().to_owned()))
    }

    fn set(of: RulesOf, block: RulesBlock, text: &str) -> RulesCommand {
        RulesCommand::Set { of, block, text: text.to_owned() }
    }

    fn save(id: Option<&str>, name: &str, rules: GlobalRules) -> BoardCall {
        let expected_revision = id.map(|_| "rev-1".to_owned());
        BoardCall::RuleSetSave { id: id.map(str::to_owned), expected_revision, name: name.to_owned(), rules }
    }

    /// Rules are sent whole, as they were read with the one block changed, and named by the revision
    /// read: a thread's, and those of a set of the person's own.
    #[test]
    fn a_set_block_leaves_every_other_as_it_was() {
        let changed = [
            (RulesBlock::All, "", GlobalRules { all: String::new(), ..full() }),
            (
                RulesBlock::Role(MemberRole::Worker),
                "Run the tests.",
                GlobalRules {
                    roles: vec![block(MemberRole::Chief, "Plan first."), block(MemberRole::Worker, "Run the tests.")],
                    ..full()
                },
            ),
            (
                RulesBlock::ConsensusCoordinator,
                "Name each.",
                GlobalRules { consensus_coordinator: "Name each.".to_owned(), ..full() },
            ),
        ];
        for (block, text, rules) in changed {
            let (asked, said) = carried_out(set(RulesOf::Thread, block, text));
            assert_eq!(asked, [thread_rules_set(Some("rev-t".to_owned()), rules.clone())]);
            assert!(said.unwrap().starts_with("Rules for "));
            // Its name in whatever case, or its id.
            for named in ["Élan", "éLAN", "a1"] {
                let (asked, said) = carried_out(set(RulesOf::Set(named.to_owned()), block, text));
                assert_eq!(asked, [save(Some("a1"), "Élan", rules.clone())]);
                assert!(said.unwrap().starts_with("Rules of the set \"Élan\" for "));
            }
        }
    }

    /// A set takes the place of every block a thread has, those it leaves empty too; `none` leaves none.
    #[test]
    fn a_thread_is_given_a_whole_set_or_none() {
        let apply = |set: &str| carried_out(RulesCommand::Apply { set: set.to_owned() });
        for (named, rules) in [("Marketing", sets().remove(0).rules), ("a1", full()), ("None", GlobalRules::default())]
        {
            let (asked, said) = apply(named);
            assert_eq!(asked, [thread_rules_set(Some("rev-t".to_owned()), rules)], "{named}");
            assert!(said.unwrap().starts_with("The thread has "), "{named}");
        }
        let (asked, said) = apply("House");
        assert!(asked.is_empty());
        assert_eq!(said.unwrap_err(), "there is no rule set \"House\". There are: \"Marketing\", \"Élan\"");
    }

    #[test]
    fn a_set_is_made_renamed_and_deleted_and_an_offered_one_is_only_copied() {
        let word = |word: &str| word.to_owned();
        let create = |from: Option<&str>| {
            carried_out(RulesCommand::Create { name: word("House"), from: from.map(str::to_owned) }).0
        };
        assert_eq!(create(None), [save(None, "House", GlobalRules::default())]);
        assert_eq!(create(Some("marketing")), [save(None, "House", sets().remove(0).rules)]);
        let rename = RulesCommand::Rename { set: word("élan"), name: word("Home") };
        assert_eq!(carried_out(rename).0, [save(Some("a1"), "Home", full())]);
        let delete = BoardCall::RuleSetDelete { id: word("a1"), expected_revision: word("rev-1") };
        assert_eq!(carried_out(RulesCommand::Delete { set: word("Élan") }).0, [delete]);

        for command in [
            set(RulesOf::Set(word("Marketing")), RulesBlock::All, "Mine."),
            set(RulesOf::Set(word("marketing")), RulesBlock::All, ""),
            RulesCommand::Rename { set: word("Marketing"), name: word("Mine") },
            RulesCommand::Delete { set: word("Marketing") },
        ] {
            let (asked, said) = carried_out(command);
            assert!(asked.is_empty(), "{asked:?}");
            let why = said.unwrap_err();
            assert!(why.starts_with("Marketing comes with ConsensFlow and stays as it is."), "{why}");
            assert!(why.contains("cf4 rules create \"<name>\" --from \"Marketing\""), "{why}");
        }
    }
}
