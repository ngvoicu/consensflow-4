//! What the person sets for every project on this host: the Default rules, the Default Team and the
//! Default Counsel, with the harnesses and the models they choose from.

use super::*;
use crate::board::team::default_specs;

/// The Default rules, or a thread's, as the window and `cf4 rules` are given them, with what names
/// them, the cap on each block, the board's own built-in prompts, and any read-only Architect / Advisor
/// rules backup.
pub(super) fn rules_view(state: cf_ledger::GlobalRulesState) -> cf_proto::GlobalRulesView {
    let block_max_bytes = u32::try_from(cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES).unwrap_or(u32::MAX);
    let built_in = Some(cf_engine::text::built_in_role_prompts());
    cf_proto::GlobalRulesView {
        revision: state.revision(),
        rules: state.rules,
        block_max_bytes,
        built_in,
        architect_archive: state.architect_archive,
    }
}

impl BoardRuntime {
    /// `Harnesses`, `Models`, and the calls on the Default rules, the Default Team and the Default
    /// Counsel.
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
            // Project-less, like the specs defaults: the person's alone (the board refuses
            // any member), for every project on this host.
            BoardCall::GlobalRulesGet => {
                let state = self.board.global_rules_state(caller)?;
                Ok(BoardReply::GlobalRules { settings: rules_view(state), notified: Vec::new() })
            }
            BoardCall::GlobalRulesSet { all, roles, consensus_coordinator } => {
                // Only what a new thread begins with: no brief there is holds them, and nobody is told.
                let state = self.board.global_rules_set_state(
                    caller,
                    all.as_deref(),
                    &roles,
                    consensus_coordinator.as_deref(),
                )?;
                Ok(BoardReply::GlobalRules { settings: rules_view(state), notified: Vec::new() })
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
