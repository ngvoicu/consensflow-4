//! [`BoardRuntime`] bridge for `BoardCall::DesktopRun`, `DesktopStatus`, and `DesktopDone`
//! (`[BCU-09]` — Stream A seam).
//!
//! `board/dispatch.rs` delegates all desktop calls here outside `self.turn` so Stream A owns all
//! desktop authorization, lease acquisition, revocation, and adapter dispatch inside
//! `crates/cf-host/src/desktop/` without touching `dispatch.rs`.

use cf_engine::{BoardError, Caller};
use cf_ledger::Project;
use cf_proto::{BoardCall, BoardReply, HarnessEffectiveIntegration};

use crate::board::BoardRuntime;

impl BoardRuntime {
    /// Handles `BoardCall::DesktopRun`, `DesktopStatus`, and `DesktopDone` delegated from
    /// `board/dispatch.rs` outside `self.turn`.
    pub(crate) fn handle_desktop(
        &self,
        caller: &Caller,
        validated_run_gen: Option<i64>,
        project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        let Some(project_incarnation) = self.lookup_live_project_incarnation(project) else {
            return Err(BoardError::NotFound(format!("unknown project {:?}", project.slug)));
        };

        match caller {
            Caller::Person => {
                return Err(BoardError::NotAllowed(
                    "desktop tool calls require an authenticated local team member terminal; use desktop control status/stop instead"
                        .to_owned(),
                ));
            }
            Caller::Member(member) => {
                if member.role.is_counsel() {
                    return Err(BoardError::NotAllowed(
                        "Counsel is read-only and cannot invoke desktop tools".to_owned(),
                    ));
                }
                let Some(grant_run_gen) = validated_run_gen else {
                    return Err(BoardError::NotAllowed(
                        "a team member must invoke desktop tools with a live terminal run grant".to_owned(),
                    ));
                };
                let effective_and_gen = self.caller_effective_computer_with_run(member.id, member.scope);
                let live_effective = match effective_and_gen {
                    Some((effective, live_gen)) if live_gen == grant_run_gen => Some(effective),
                    Some(_) => {
                        return Err(BoardError::Refused(format!(
                            "{}'s previous terminal run is gone: desktop call refused",
                            member.name
                        )));
                    }
                    None => None,
                };
                if live_effective != Some(HarnessEffectiveIntegration::ConsensFlow) {
                    return Err(BoardError::Refused(
                        "ConsensFlow Computer Use is not enabled for this terminal session".to_owned(),
                    ));
                }
            }
        }

        if !self.is_project_incarnation_live(project.id, project_incarnation) {
            return Err(BoardError::NotFound(format!("unknown project {:?}", project.slug)));
        }

        self.desktop().seed_host_env(self.env());
        self.desktop().handle_board_call(caller, project, call)
    }
}
