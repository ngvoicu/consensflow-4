//! What the person sets for every project on this host: the rule sets, the Default Team and the
//! Default Counsel, with the harnesses and the models they choose from.

use super::*;
use crate::board::team::default_specs;

/// The most one block of rules may hold, as the window and `cf4 rules` are told it.
fn block_max_bytes() -> u32 {
    u32::try_from(cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES).unwrap_or(u32::MAX)
}

/// A thread's rules as the window and `cf4 rules` are given them, with what names them, the cap on
/// each block, the board's own built-in prompts, and any read-only Architect / Advisor rules backup.
pub(super) fn rules_view(state: cf_ledger::GlobalRulesState) -> cf_proto::GlobalRulesView {
    cf_proto::GlobalRulesView {
        revision: state.revision(),
        rules: state.rules,
        block_max_bytes: block_max_bytes(),
        built_in: Some(text::built_in_role_prompts()),
        architect_archive: state.architect_archive,
    }
}

impl BoardRuntime {
    /// `Harnesses`, `Models`, and the calls on the rule sets, the Default Team and the Default Counsel.
    pub(super) fn settings_call(
        &self,
        running: &Running<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let caller = &running.caller;
        match call {
            BoardCall::Harnesses => {
                let mut harnesses: Vec<HarnessView> = self
                    .harnesses
                    .values()
                    .map(|harness| {
                        let meta = harness.meta();
                        let probe = crate::readiness::probe_harness(&self.cfg.env, meta.program);
                        HarnessView {
                            id: meta.id.to_owned(),
                            display_name: meta.display_name.to_owned(),
                            installed: probe.installed,
                            supports_mcp: meta.capabilities.supports_mcp,
                            can_generate_images: meta.capabilities.can_generate_images,
                            can_generate_videos: meta.capabilities.can_generate_videos,
                            version: probe.version,
                            readiness: Some(probe.readiness),
                            detail: probe.detail,
                        }
                    })
                    .collect();
                harnesses.sort_by(|a, b| a.id.cmp(&b.id));
                Ok(BoardReply::Harnesses { harnesses })
            }
            BoardCall::Models { harness, refresh } => {
                self.known_harness(&harness)?;
                let (listing, read) = self.models_of(&harness, refresh);
                Ok(BoardReply::Models { harness, listing, read })
            }
            BoardCall::RuleSetsList => Ok(BoardReply::RuleSets {
                sets: self.board.rule_sets(caller)?,
                block_max_bytes: block_max_bytes(),
                built_in: Some(text::built_in_role_prompts()),
            }),
            // No thread there is holds a set, only a copy of one: nobody is told.
            BoardCall::RuleSetSave { id, expected_revision, name, rules } => {
                let (set, sets) =
                    self.board.rule_set_save(caller, id.as_deref(), expected_revision.as_deref(), &name, &rules)?;
                Ok(BoardReply::RuleSetSaved {
                    set,
                    sets,
                    block_max_bytes: block_max_bytes(),
                    built_in: Some(text::built_in_role_prompts()),
                })
            }
            BoardCall::RuleSetDelete { id, expected_revision } => {
                let sets = self.board.rule_set_delete(caller, &id, &expected_revision)?;
                Ok(BoardReply::RuleSetDeleted {
                    id,
                    sets,
                    block_max_bytes: block_max_bytes(),
                    built_in: Some(text::built_in_role_prompts()),
                })
            }
            BoardCall::DefaultTeamGet => {
                let team = self.board.default_team(caller)?;
                Ok(BoardReply::DefaultTeam {
                    members: team.as_ref().map(default_specs),
                    revision: team.as_ref().map(cf_ledger::DefaultTeam::revision),
                })
            }
            BoardCall::DefaultTeamSet { expected_revision, members } => self.default_team_save(
                caller,
                expected_revision.as_deref(),
                &members,
                &running.prepared.prefetched,
                changes,
            ),
            BoardCall::DefaultCounselGet => {
                Ok(BoardReply::DefaultCounsel { config: self.board.default_counsel(caller)? })
            }
            BoardCall::DefaultCounselSet { config } => self.default_counsel_save(caller, config),
            _ => Err(misrouted("settings")),
        }
    }
}
