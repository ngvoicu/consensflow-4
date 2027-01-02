//! The projects of this host and their threads: looked up, begun, named, closed, archived and
//! removed.

use super::settings::rules_view;
use super::*;
use crate::board::team::fresh_pass;

impl BoardRuntime {
    /// `ProjectLookup`, `ProjectList`, `ProjectStart` and `ProjectThreadStart`.
    pub(super) fn host_project_call(
        self: &Arc<Self>,
        running: &Running<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let caller = &running.caller;
        match call {
            BoardCall::ProjectLookup { dir } => {
                let project = self.board.project_lookup(caller, &self.project_folder(&dir)?)?;
                Ok(BoardReply::Project { project: self.project_shown(&project, caller) })
            }
            BoardCall::ProjectStart { dir, name, members, sessions: _, rules } => {
                self.project_start(running, &dir, name.as_deref(), members, rules.as_ref())
            }
            BoardCall::ProjectThreadStart { name, description, fork, rules } => {
                self.thread_start(running, &name, description.as_deref(), fork, rules.as_ref(), changes)
            }
            // A team member is shown its own board alone: not the host's others, those in
            // its very folder included.
            BoardCall::ProjectList => Ok(BoardReply::Projects {
                projects: self
                    .board
                    .ledger()
                    .projects()?
                    .iter()
                    .filter(|project| match caller {
                        Caller::Person => true,
                        Caller::Member(member) => project.id == member.project_id,
                    })
                    .map(|project| self.project_shown(project, caller))
                    .collect(),
            }),
            _ => Err(misrouted("host project")),
        }
    }

    /// Begins a project in a folder with its first team, whose standing members start at once.
    fn project_start(
        self: &Arc<Self>,
        running: &Running<'_>,
        dir: &str,
        name: Option<&str>,
        members: Vec<cf_proto::board::MemberSpec>,
        rules: Option<&cf_proto::GlobalRules>,
    ) -> Result<BoardReply, BoardError> {
        let caller = &running.caller;
        let Prepared { prefetched, imports, .. } = &running.prepared;
        let dir = self.project_folder(dir)?;
        imports.check_dir(&dir)?;
        // Any board already in the folder is another one.
        let hires = self.checked_hires(&dir, None, members, prefetched)?;
        let (project, added) = self.board.project_start_with_sessions(
            caller,
            &dir,
            name,
            &hires.members,
            &hires.passes,
            &hires.model_names,
            &imports.seats,
            rules,
        )?;
        let _ = self.register_project_incarnation(&project);
        self.touched_in_the_list(&project);
        let (chief_failed, not_started) = self.start_standing(&added, imports);
        Ok(BoardReply::ProjectStarted { project: self.project_shown(&project, caller), chief_failed, not_started })
    }

    /// Begins a thread of the project the call names. Its team starts once it is committed
    /// ([`Changes::new_thread`]).
    fn thread_start(
        &self,
        running: &Running<'_>,
        name: &str,
        description: Option<&str>,
        fork: bool,
        rules: Option<&cf_proto::GlobalRules>,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let caller = &running.caller;
        let source = self.project_for(caller, running.request.project)?;
        self.project_folder(&source.dir)?;
        let team = self.board.ledger().members(source.id)?;
        let passes: Vec<String> = team.iter().map(|_| fresh_pass()).collect();
        // Two threads never share a conversation.
        let args_of = |member: &Member| match self.harnesses.get(member.harness.as_str()) {
            Some(harness) => harness.args_without_conversation(&member.args),
            None => member.args.clone(),
        };
        let asked = cf_engine::ThreadStart {
            name,
            description,
            fork,
            passes: &passes,
            args_of: &args_of,
            active_specs: running.prepared.specs_of_source.as_deref(),
            rules,
        };
        let (thread, team) = self.board.project_thread_start(caller, &source, &asked)?;
        let shown = self.project_shown(&thread, caller);
        changes.new_thread = Some((thread, team));
        Ok(BoardReply::ProjectStarted { project: shown, chief_failed: None, not_started: Vec::new() })
    }

    /// Starts the terminals of a new project's Chief and Counsels, so that the person can brief them at
    /// once. Gives why the Chief's did not start, and which others did not.
    pub(super) fn start_standing(
        self: &Arc<Self>,
        team: &[Member],
        imports: &external_sessions::Imports,
    ) -> (Option<String>, Vec<cf_proto::board::NotStarted>) {
        let mut chief_failed = None;
        let mut not_started = Vec::new();
        for member in team.iter().filter(|member| member.standing()) {
            self.start_added(member, imports);
            let failed = self
                .slots()
                .get(&PaneKey::own(member.id))
                .filter(|slot| slot.live.is_none())
                .map(|slot| slot.start_error.clone().unwrap_or_else(|| "terminal failed to start".to_owned()));
            match (member.role, failed) {
                (MemberRole::Chief, failed) => chief_failed = failed,
                (_, Some(why)) => not_started.push(cf_proto::board::NotStarted { member: member.name.clone(), why }),
                (_, None) => {}
            }
        }
        (chief_failed, not_started)
    }

    /// `ProjectRename`, `ProjectDescribe`, `ProjectAutoQuotaRecovery`, `ProjectClose`,
    /// `ProjectResume`, `ProjectArchive`, `ProjectRestore`, `ProjectRemove`, `ThreadRulesGet` and
    /// `ThreadRulesSet`.
    pub(super) fn project_call(
        self: &Arc<Self>,
        on: &OnProject<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        match call {
            BoardCall::ProjectRename { name, workspace: true } => {
                // Every thread of it is shown under the name. The one named is announced with the call.
                for thread in board.workspace_rename(caller, project, &name)? {
                    if let Some(sibling) = board.ledger().project(thread)?.filter(|one| one.id != project.id) {
                        self.touched_in_the_list(&sibling);
                    }
                }
                Ok(BoardReply::ProjectRenamed {
                    project: self.project_shown(&self.project_for(caller, Some(&project.slug))?, caller),
                    was: project.workspace_name.clone(),
                })
            }
            BoardCall::ProjectRename { name, workspace: false } => Ok(BoardReply::ProjectRenamed {
                project: self.project_shown(&board.project_rename(caller, project, &name)?, caller),
                was: project.name.clone(),
            }),
            BoardCall::ProjectAutoQuotaRecovery { enabled } => {
                let updated = board.project_auto_quota_recovery(caller, project, enabled)?;
                Ok(BoardReply::Project { project: self.project_shown(&updated, caller) })
            }
            BoardCall::ProjectDescribe { description } => Ok(BoardReply::ProjectDescribed {
                project: self.project_shown(&board.project_describe(caller, project, &description)?, caller),
            }),
            BoardCall::ProjectRemove { expected_store_id, allow_delete_store } => {
                self.project_remove(on, expected_store_id, allow_delete_store, changes)
            }
            BoardCall::ProjectResume => self.project_resume(on),
            BoardCall::ProjectClose => self.project_close(on, changes),
            BoardCall::ProjectArchive => self.project_archive(on),
            BoardCall::ProjectRestore => Ok(BoardReply::ProjectRestored {
                project: self.project_shown(&board.project_restore(caller, project)?, caller),
            }),
            BoardCall::ThreadRulesGet => {
                let state = board.thread_rules(caller, project)?;
                Ok(BoardReply::ThreadRules { settings: rules_view(state), notified: Vec::new() })
            }
            BoardCall::ThreadRulesSet { expected_revision, all, roles, consensus_coordinator } => {
                let rules = cf_proto::GlobalRules { all, roles, consensus_coordinator };
                self.thread_rules_save(on, expected_revision.as_deref(), &rules, changes)
            }
            _ => Err(misrouted("project")),
        }
    }

    /// Saves the rules of one thread. A running standing member of its team whose own rules changed
    /// (the two blocks its brief holds, `all` and its own) is given them with its next turn or inbox
    /// read, and the reply names it, `<project-slug>/@<member>`: nobody is written to or woken. A
    /// task's terminal keeps the rules it was started with; the next one is started with these.
    fn thread_rules_save(
        &self,
        on: &OnProject<'_>,
        expected: Option<&str>,
        rules: &cf_proto::GlobalRules,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let (was, now) = self.board.thread_rules_set(caller, project, expected, rules)?;
        let changed = |role: text::BriefRole| role.rules(&was.rules) != role.rules(&now.rules);
        let owed = self.owed_new_rules(project, changed, &mut changes.role_files)?;
        let notified = owed.into_iter().map(|name| format!("{}/@{name}", project.slug)).collect();
        Ok(BoardReply::ThreadRules { settings: rules_view(now), notified })
    }

    fn project_remove(
        &self,
        on: &OnProject<'_>,
        expected_store_id: Option<i64>,
        allow_delete_store: Option<bool>,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        Board::may_resume_or_close(caller, "remove a project")?;
        // What the person confirmed must hold still, looked at before anything is ended.
        if expected_store_id.is_some_and(|expected| expected != project.store_id) {
            return Err(refused(
                "This thread changed since you opened the dialog. Close this dialog and review the project before \
                 removing it.",
            ));
        }
        if allow_delete_store == Some(false) && !board.ledger().store_has_other_threads(project.id)? {
            return Err(refused(
                "The memory and specs would now be removed too. Close this dialog and review the project before \
                 removing it.",
            ));
        }
        // Pause first so the delivery loop starts nothing while terminals are being ended.
        self.set_paused(project.id, true);
        changes.desktop_revocations.push(self.desktop.fence_project(project.id, "project removed"));
        let now = self.board.now();
        let (mut ended, mut all_ended) = (Vec::new(), true);
        let members = board.ledger().members(project.id)?;
        for member in &members {
            warn_err(
                "revoke_member_grants_remove_project",
                board.ledger().run_grant_revoke_all_for_member(member.id, now),
            );
            let (had_pane, gone) = self.end_panes_of(member.id);
            all_ended &= gone;
            if had_pane {
                ended.push(member.name.clone());
            }
            let keys: Vec<PaneKey> = self.slots().keys().filter(|key| key.member == member.id).copied().collect();
            for key in keys {
                self.forget_slot(key);
            }
        }
        let shown = self.project_shown(project, caller);
        board.project_remove(caller, project)?;
        // Retire the deleted project's monotonic in-memory incarnation token and stop/drain
        // ONLY the disposable and diagnostic sessions and the CF4 browser tabs of that deleted
        // project incarnation — never another project's, and never the CF4 browser itself or its
        // remote viewer, which belong to the owner (`m-5229`).
        if let Some(incarnation) = self.retire_project_incarnation(project.id) {
            self.browser.invalidate_project_incarnation(incarnation);
        }
        self.browser.remove_login_requesters_for_project(project.id);
        self.set_paused(project.id, false);
        // Clean up only the host's per-project launch directory — never `project.dir`.
        let project_launches = self.cfg.launches_root.join(&project.slug);
        if project_launches.exists() {
            warn_err("remove_project_launches", std::fs::remove_dir_all(&project_launches));
        }
        Ok(BoardReply::ProjectRemoved { project: shown, ended, all_ended })
    }

    fn project_resume(self: &Arc<Self>, on: &OnProject<'_>) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let pre_convs = &on.prepared.pre_convs;
        Board::may_resume_or_close(caller, "resume a project")?;
        // Archived, it stays closed: only a Restore brings it back, to closed.
        if project.archived {
            return Err(refused(format!(
                "{} is archived; restore it first before resuming (cf4 project restore)",
                project.said()
            )));
        }
        // Routes freed while this project was closed (for instance after a cooldown
        // expired) dispatch now so eligible slots start immediately on resume.
        self.set_paused(project.id, false);
        let resumed = board.give_project_in_line(project.id).and_then(|_| board.project_resume(caller, project));
        let project = &resumed.inspect_err(|_| self.set_paused(project.id, true))?;
        let mut members = board.ledger().members(project.id)?;
        members.sort_by_key(|member| member.role != MemberRole::Chief);
        let (mut started, mut not_started) = (Vec::new(), Vec::new());
        for member in members {
            if member.stopped || !self.has_place(&member) {
                continue;
            }
            let mut failures = Vec::new();
            for key in self.keys_of(&member) {
                if let Some(why) = self.start_by_the_person(
                    &member,
                    key,
                    pre_convs.get(&key).cloned().unwrap_or_default(),
                    lifecycle::StartRequest::ProjectResume,
                )? {
                    failures.push(why);
                }
            }
            if failures.is_empty() {
                started.push(member.name);
            } else {
                not_started.push(cf_proto::board::NotStarted { member: member.name, why: failures.join("; ") });
            }
        }
        self.wake.notify_one();
        Ok(BoardReply::ProjectResumed { project: self.project_shown(project, caller), started, not_started })
    }

    fn project_close(&self, on: &OnProject<'_>, changes: &mut Changes) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let project = &board.project_close(caller, project)?;
        // Paused first, with nobody awake for a routine: nothing is started again for what is
        // unread while its terminals are being ended.
        self.wake_awaited();
        self.set_paused(project.id, true);
        changes.desktop_revocations.push(self.desktop.fence_project(project.id, "project closed"));
        let now = self.board.now();
        let (mut ended, mut all_ended) = (Vec::new(), true);
        let mut recheck_runs = Vec::new();
        for member in board.ledger().members(project.id)? {
            warn_err("revoke_member_grants_close", board.ledger().run_grant_revoke_all_for_member(member.id, now));
            // Ended with everything they started, as a Stop ends them; the member is
            // not marked as stopped, and comes back with the project. Named once,
            // however many terminals it had.
            let (had_pane, gone) = self.close_panes_of(member.id);
            recheck_runs.extend(self.unconfirmed_protected_runs_of(member.id));
            all_ended &= gone;
            if had_pane {
                ended.push(member.name);
            }
        }
        if !recheck_runs.is_empty() {
            changes.unconfirmed_recheck =
                Some(lifecycle::UnconfirmedRecheck { project_id: project.id, member_id: None, runs: recheck_runs });
        }
        self.browser.remove_login_requesters_for_project(project.id);
        Ok(BoardReply::ProjectClosed { project: self.project_shown(project, caller), ended, all_ended })
    }

    /// Only a closed project is archived: one whose terminals all ended. Archived, it stays
    /// closed, as nothing resumes it or starts a member of it; restored, it is closed still.
    fn project_archive(&self, on: &OnProject<'_>) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        Board::may_resume_or_close(caller, "archive a project")?;
        let team: HashSet<i64> =
            board.ledger().all_members_in_project(project.id)?.iter().map(|member| member.id).collect();
        let runs = self.slots().iter().any(|(key, slot)| team.contains(&key.member) && slot.live.is_some());
        if runs || !self.is_paused(project.id) {
            return Err(refused(format!(
                "{} is active; close it first before archiving (cf4 project close)",
                project.said()
            )));
        }
        let archived = board.project_archive(caller, project)?;
        // Nothing of a terminal that ended before is kept to start it again: no start on
        // a new conversation still owed, and no ended pane an exit could still take for
        // its own. One a stop still awaits the end of keeps it: that stop's proof is of it.
        let mut ended = Vec::new();
        for (_, slot) in self.slots().iter_mut().filter(|(key, _)| team.contains(&key.member)) {
            if std::mem::take(&mut slot.start_as_new) {
                slot.note = None;
            }
            if slot.stop_guard.is_none() {
                ended.extend(slot.ended_pane.take());
            }
        }
        for pane_id in ended {
            self.drop_ended_pane(Some(pane_id));
        }
        self.browser.remove_login_requesters_for_project(project.id);
        Ok(BoardReply::ProjectArchived { project: self.project_shown(&archived, caller) })
    }
}
