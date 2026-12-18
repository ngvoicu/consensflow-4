//! [`BoardRuntime`] bridge for `BoardCall::DesktopRun`, `DesktopStatus`, and `DesktopDone`
//! (`[BCU-09]` — Stream A).
//!
//! `server.rs` routes local-peer desktop calls directly to [`BoardRuntime::call_for_desktop`]
//! outside `self.turn` so OS peer-ancestry verification, live-turn revalidation, OS session
//! readiness, lease admission, adapter execution, disconnect cancellation, and `DesktopDone`
//! teardown never hold `self.turn` during waits or I/O.

use std::sync::Arc;

use cf_engine::{BoardError, Caller};
use cf_ledger::Project;
use cf_proto::{BoardCall, BoardReply};
use tokio::sync::watch;

use crate::board::BoardRuntime;
use crate::desktop::{DesktopCallContext, DesktopCallOutcome};

/// Initialized caller/project metadata resolved under a brief `self.turn` snapshot before the OS
/// peer-ancestry walk runs (`[BCU-09]`, Blocker #1).
pub(crate) struct DesktopCallInit {
    pub project_id: i64,
    pub project_slug: String,
    pub project_incarnation: u64,
    pub member_id: i64,
    pub member_name: String,
    pub task_db_id: Option<i64>,
    pub grant_run_gen: i64,
}

/// Verified live terminal pane ID and turn epoch captured at enqueue and re-verified before
/// adapter dispatch (`[BCU-09]`, Blocker #1).
#[derive(Debug, Clone)]
pub(crate) struct DesktopLiveAuth {
    pub pane_id: String,
    pub turn_epoch: u64,
}

impl BoardRuntime {
    /// Async entry point called by `HostServer` for `BoardCall::DesktopRun`, `DesktopStatus`, and
    /// `DesktopDone` with the OS-verified `peer_pid` and per-connection disconnect watch
    /// (`[BCU-09]`, Blockers #1 & #7).
    pub(crate) async fn call_for_desktop(
        self: &Arc<Self>,
        peer_pid: Option<u32>,
        pass: Option<&str>,
        project: Option<&str>,
        call: BoardCall,
        mut conn_closed: Option<watch::Receiver<bool>>,
    ) -> Result<DesktopCallOutcome, BoardError> {
        let Some(peer_pid) = peer_pid else {
            return Err(BoardError::NotAllowed(
                "desktop tool calls require an authenticated local peer PID inside a team member terminal".to_owned(),
            ));
        };
        let Some(grant_token) = pass.map(str::to_owned) else {
            return Err(BoardError::NotAllowed(
                "a team member must invoke desktop tools with a live terminal run grant".to_owned(),
            ));
        };
        if conn_closed.as_ref().is_some_and(|r| *r.borrow()) {
            return Err(BoardError::Refused("desktop caller disconnected".to_owned()));
        }

        // Resolve caller/project/blind gate + enqueue-time peer-ancestry and live-turn proof off
        // Tokio async workers (`spawn_blocking`), raced against connection disconnect.
        let rt_init = Arc::clone(self);
        let init_token = grant_token.clone();
        let init_project = project.map(str::to_owned);
        let init_call = call.clone();
        let init_task =
            tokio::task::spawn_blocking(move || -> Result<(DesktopCallInit, DesktopLiveAuth), BoardError> {
                let init = rt_init.resolve_desktop_call_init(&init_token, init_project.as_deref(), &init_call)?;
                let auth = rt_init.verify_desktop_peer_and_live_turn(
                    init.project_id,
                    &init.project_slug,
                    init.project_incarnation,
                    init.member_id,
                    &init.member_name,
                    init.task_db_id,
                    init.grant_run_gen,
                    &init_token,
                    peer_pid,
                    None,
                    None,
                )?;
                Ok((init, auth))
            });

        let (init, auth) = tokio::select! {
            biased;
            _ = async {
                match conn_closed.as_mut() {
                    Some(rx) => {
                        let _ = rx.wait_for(|&closed| closed).await;
                    }
                    None => std::future::pending::<()>().await,
                }
            } => {
                return Err(BoardError::Refused("desktop caller disconnected".to_owned()));
            }
            res = init_task => {
                res.map_err(|_| BoardError::Refused("desktop authorization check failed".to_owned()))??
            }
        };

        let ctx = self.build_desktop_call_context(init, auth, grant_token, peer_pid);
        self.desktop().seed_host_env(self.env());
        self.desktop().handle_call_with_disconnect(ctx, call, conn_closed).await
    }

    /// Synchronous entry point called from `board/dispatch.rs` outside `self.turn`.
    /// Fails closed whenever `peer_pid` is `None` so no caller without OS peer-ancestry proof can
    /// invoke desktop tools (`[BCU-09]`, Blocker #1).
    pub(crate) fn handle_desktop(
        self: &Arc<Self>,
        caller: &Caller,
        pass: Option<&str>,
        validated_run_gen: Option<i64>,
        peer_pid: Option<u32>,
        project: &Project,
        call: BoardCall,
    ) -> Result<BoardReply, BoardError> {
        let Some(peer_pid) = peer_pid else {
            return Err(BoardError::NotAllowed(
                "desktop tool calls require an authenticated local peer PID inside a team member terminal".to_owned(),
            ));
        };
        let Some(project_incarnation) = self.lookup_live_project_incarnation(project) else {
            return Err(BoardError::NotFound(format!("unknown project {:?}", project.slug)));
        };

        let member = match caller {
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
                member
            }
        };

        let Some(grant_run_gen) = validated_run_gen else {
            return Err(BoardError::NotAllowed(
                "a team member must invoke desktop tools with a live terminal run grant".to_owned(),
            ));
        };
        let Some(grant_token) = pass.map(str::to_owned) else {
            return Err(BoardError::NotAllowed(
                "a team member must invoke desktop tools with a live terminal run grant".to_owned(),
            ));
        };

        let init = DesktopCallInit {
            project_id: project.id,
            project_slug: project.slug.clone(),
            project_incarnation,
            member_id: member.id,
            member_name: member.name.clone(),
            task_db_id: member.scope,
            grant_run_gen,
        };
        let auth = self.verify_desktop_peer_and_live_turn(
            init.project_id,
            &init.project_slug,
            init.project_incarnation,
            init.member_id,
            &init.member_name,
            init.task_db_id,
            init.grant_run_gen,
            &grant_token,
            peer_pid,
            None,
            None,
        )?;
        let ctx = self.build_desktop_call_context(init, auth, grant_token, peer_pid);
        self.desktop().seed_host_env(self.env());
        self.desktop().handle_board_call_sync(self.rt_handle(), ctx, call)
    }

    fn build_desktop_call_context(
        self: &Arc<Self>,
        init: DesktopCallInit,
        auth: DesktopLiveAuth,
        grant_token: String,
        peer_pid: u32,
    ) -> DesktopCallContext {
        let project_id = init.project_id;
        let project_slug = init.project_slug;
        let project_incarnation = init.project_incarnation;
        let member_id = init.member_id;
        let member_name = init.member_name;
        let task_db_id = init.task_db_id;
        let task_label = task_db_id.map(cf_proto::board::task_label);
        let grant_run_gen = init.grant_run_gen;
        let pinned_pane_id = auth.pane_id;
        let turn_epoch = auth.turn_epoch;

        let rt = Arc::clone(self);
        let revalidate_slug = project_slug.clone();
        let revalidate_member = member_name.clone();
        let revalidate = Arc::new(move || -> Result<(), BoardError> {
            rt.verify_desktop_peer_and_live_turn(
                project_id,
                &revalidate_slug,
                project_incarnation,
                member_id,
                &revalidate_member,
                task_db_id,
                grant_run_gen,
                &grant_token,
                peer_pid,
                Some(&pinned_pane_id),
                Some(turn_epoch),
            )
            .map(|_| ())
        });

        DesktopCallContext {
            project_id,
            project_incarnation,
            project_slug,
            member_id,
            member_name,
            task_db_id,
            task_label,
            run_gen: grant_run_gen,
            turn_epoch,
            revalidate,
        }
    }
}
