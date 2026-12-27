use std::collections::HashMap;
use std::path::Path;

use cf_ledger::{GlobalRulesState, LedgerError, Member, NewMember, Project};
use cf_proto::board::MemberSpec;
use cf_proto::{GlobalRules, MemberRole, RoleRules};

use super::{
    refused, require_selectable_role, slug_of, Board, BoardError, Caller, ThreadStart, DESCRIPTION_MOST, NAME_MOST,
};

/// The name of a `what` ("project", "thread") as it is written down: some text on one line, at most
/// [`NAME_MOST`] characters.
fn name_checked<'a>(what: &str, name: &'a str) -> Result<&'a str, BoardError> {
    let name = name.trim();
    if name.is_empty() {
        return refused(format!("a {what}'s name is some text"));
    }
    if name.contains(['\n', '\r']) {
        return refused(format!("a {what}'s name is one line"));
    }
    if name.chars().count() > NAME_MOST {
        return refused(format!("a {what}'s name is at most {NAME_MOST} characters"));
    }
    Ok(name)
}

/// The description of a `what` as it is written down: one line, at most [`DESCRIPTION_MOST`]
/// characters; none where it is empty.
fn description_checked<'a>(what: &str, description: &'a str) -> Result<Option<&'a str>, BoardError> {
    let description = description.trim();
    if description.contains(['\n', '\r']) {
        return refused(format!("a {what}'s description is one line"));
    }
    if description.chars().count() > DESCRIPTION_MOST {
        return refused(format!("a {what}'s description is at most {DESCRIPTION_MOST} characters"));
    }
    Ok((!description.is_empty()).then_some(description))
}

/// Checks one rules block as [`cf_proto::check_rules_block`] does; `whose` names it in a refusal.
fn rules_block_checked(whose: &str, raw: &str) -> Result<String, BoardError> {
    cf_proto::check_rules_block(raw).map_err(|why| BoardError::Refused(format!("Rules for {whose}: {why}")))
}

fn shared_rules_checked(raw: &str) -> Result<String, BoardError> {
    rules_block_checked("all roles", raw)
}

fn coordinator_rules_checked(raw: &str) -> Result<String, BoardError> {
    rules_block_checked(cf_proto::CONSENSUS_COORDINATOR, raw)
}

/// Each block checked, of a role that may be selected and that is named once.
fn role_rules_checked(roles: &[RoleRules]) -> Result<Vec<RoleRules>, BoardError> {
    let mut given: Vec<RoleRules> = Vec::with_capacity(roles.len());
    for block in roles {
        require_selectable_role(block.role)?;
        let word = block.role.word();
        if given.iter().any(|earlier| earlier.role == block.role) {
            return refused(format!("{word} is named twice: give each role's rules once"));
        }
        given.push(RoleRules { role: block.role, text: rules_block_checked(word, &block.text)? });
    }
    Ok(given)
}

/// Whole rules, each block checked, in canonical form.
fn rules_checked(rules: &GlobalRules) -> Result<GlobalRules, BoardError> {
    let checked = GlobalRules {
        all: shared_rules_checked(&rules.all)?,
        roles: role_rules_checked(&rules.roles)?,
        consensus_coordinator: coordinator_rules_checked(&rules.consensus_coordinator)?,
    };
    Ok(checked.canonical())
}

/// A stored block that a save may not write over is refused in the ledger's words.
fn rules_not_saved(why: LedgerError) -> BoardError {
    match why {
        LedgerError::RulesRepairRequired(why) => BoardError::Refused(why),
        other => BoardError::Ledger(other),
    }
}

impl Board {
    /// The project a call is about: a member's own; for the person, the one named by its short
    /// name or by a folder that is the project's or lies inside it. Of the projects that hold the
    /// folder, the innermost is meant; where several share that one folder, none is guessed: the
    /// call is refused before anything is done, naming each, to be named by its short name.
    ///
    /// When `named` is an absolute path, the host canonicalizes it and passes `resolved_dir`
    /// (`Some(path)` iff it resolves to an existing directory) so `cf-engine` stays pure with
    /// zero filesystem calls (`ARCH-24`).
    pub fn project_for(
        &self,
        caller: &Caller,
        named: Option<&str>,
        resolved_dir: Option<&Path>,
    ) -> Result<Project, BoardError> {
        if let Caller::Member(member) = caller {
            return self
                .ledger
                .project(member.project_id)?
                .ok_or_else(|| BoardError::NotFound("this team member's project is gone".to_owned()));
        }
        let Some(named) = named else {
            return Err(BoardError::NotFound("no project was named".to_owned()));
        };
        // A short name first, as it was given: a folder of that name, wherever, is not it.
        if let Some(project) = self.ledger.project_by_slug(named)? {
            return Ok(project);
        }
        // Else a folder, by its whole path: whoever asks says where they are, and nothing
        // is looked for among the folders of the place the host happens to run in.
        let asked = Path::new(named);
        if !asked.is_absolute() {
            return Err(BoardError::NotFound(format!(
                "no project has the short name {named}; see them with: cf4 project list. A \
                 folder is named by its path."
            )));
        }
        let Some(leads_to) = resolved_dir else {
            return Err(BoardError::NotFound(format!(
                "no folder is at {named}. A project is named by its short name (see them \
                 with: cf4 project list) or by a folder that is there."
            )));
        };
        let holding: Vec<Project> =
            self.ledger.projects()?.into_iter().filter(|project| leads_to.starts_with(&project.dir)).collect();
        let Some(innermost_len) = holding.iter().map(|project| project.dir.len()).max() else {
            return Err(BoardError::NotFound(format!("no project is at {named}; add one with: cf4 project add")));
        };
        let mut innermost: Vec<Project> =
            holding.into_iter().filter(|project| project.dir.len() == innermost_len).collect();
        if innermost.len() == 1 {
            return Ok(innermost.remove(0));
        }
        refused(format!(
            "multiple projects share {}: {} — name one with --project <slug>",
            innermost[0].dir,
            slugs_of(&innermost)
        ))
    }

    /// Resuming and closing a project are the person's alone.
    pub fn may_resume_or_close(caller: &Caller, doing: &str) -> Result<(), BoardError> {
        Self::person_only(caller, doing)
    }

    // Setting a project up

    /// The one project in the folder `dir`, as the host resolved it. Only looks: not found where
    /// the folder holds none, and refused, naming each, where several share it. The person's alone.
    pub fn project_lookup(&self, caller: &Caller, dir: &str) -> Result<Project, BoardError> {
        Self::person_only(caller, "look up a project")?;
        let mut there: Vec<Project> =
            self.ledger.projects()?.into_iter().filter(|project| project.dir == dir).collect();
        match there.len() {
            0 => Err(BoardError::NotFound(format!(
                "no project is in {dir}; a new project requires a Chief: pass --harness <harness>"
            ))),
            1 => Ok(there.remove(0)),
            _ => refused(format!(
                "multiple projects already share {dir}: {} — pass --new --harness <harness> to create another \
                 project here, or use --project <slug>",
                slugs_of(&there)
            )),
        }
    }

    /// Writes a project down in `dir`, whatever is there already: a board of its own, under a
    /// short name of its own, made from `name` (the folder's, when none is given).
    fn project_added(&self, dir: &str, name: Option<&str>) -> Result<Project, BoardError> {
        let folder = Path::new(dir).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        let name = name.map_or(folder, str::to_owned);
        Ok(self.ledger.project_add(&self.free_slug(&name)?, &name, dir, self.now())?)
    }

    /// The short name made from `name` that no project has yet.
    fn free_slug(&self, name: &str) -> Result<String, BoardError> {
        let base = slug_of(name);
        let mut slug = base.clone();
        let mut n = 2;
        while self.ledger.project_by_slug(&slug)?.is_some() {
            slug = format!("{base}-{n}");
            n += 1;
        }
        Ok(slug)
    }

    /// Adds a project with its staff, one Chief among them, all of it or nothing: the one way a
    /// project is made. `dir` is the project's folder as the host resolved it; `passes` are the
    /// fresh passes the host made, one for each member. A folder that holds a project already gets
    /// another beside it, never more staff for it.
    pub fn project_start(
        &self,
        caller: &Caller,
        dir: &str,
        name: Option<&str>,
        members: &[MemberSpec],
        passes: &[String],
    ) -> Result<(Project, Vec<Member>), BoardError> {
        let names = vec![None; members.len()];
        self.project_start_named(caller, dir, name, members, passes, &names)
    }

    /// As [`Board::project_start`], with each member's model as its harness's list names it,
    /// where it was checked against one (`model_names`, one for each member).
    pub(crate) fn project_start_named(
        &self,
        caller: &Caller,
        dir: &str,
        name: Option<&str>,
        members: &[MemberSpec],
        passes: &[String],
        model_names: &[Option<String>],
    ) -> Result<(Project, Vec<Member>), BoardError> {
        self.project_start_with_sessions(caller, dir, name, members, passes, model_names, &[], None)
    }

    /// The host has verified the sessions. Recheck ownership and bind each seat before
    /// committing any part of the project, even when the last seat conflicts. `rules`: those its thread
    /// begins with; none for the Default rules.
    #[allow(clippy::too_many_arguments)]
    pub fn project_start_with_sessions(
        &self,
        caller: &Caller,
        dir: &str,
        name: Option<&str>,
        members: &[MemberSpec],
        passes: &[String],
        model_names: &[Option<String>],
        sessions: &[(String, cf_ledger::ExternalSession)],
        rules: Option<&GlobalRules>,
    ) -> Result<(Project, Vec<Member>), BoardError> {
        Self::person_only(caller, "start a project")?;
        let rules = rules.map(rules_checked).transpose()?;
        let mut imports = HashMap::new();
        for (seat, session) in sessions {
            if imports.insert(seat.as_str(), session).is_some() {
                return refused("a member may continue only one session");
            }
        }
        // Reject retired roles across all members before mutating anything.
        for member in members {
            require_selectable_role(member.role)?;
        }
        // Every project has exactly one mandatory Chief.
        let chiefs = members.iter().filter(|member| member.role == MemberRole::Chief).count();
        if chiefs != 1 {
            return refused("a project has one Chief");
        }
        self.ledger.atomic(|| {
            let project = self.project_added(dir, name)?;
            self.rules_begun(project.id, rules.as_ref())?;
            let added = self.members_hire(caller, &project, members, passes, model_names)?;
            for new in &added {
                if let Some(session) = imports.remove(new.name.as_str()) {
                    self.bind_external_session(new, session)?;
                }
            }
            if !imports.is_empty() {
                return refused("a session ID names an unknown team member");
            }
            Ok((project, added))
        })
    }

    /// Gives a thread just written down the rules it begins with: `rules`, or a copy of the Default rules.
    fn rules_begun(&self, thread_id: i64, rules: Option<&GlobalRules>) -> Result<(), LedgerError> {
        match rules {
            Some(rules) => self.ledger.project_rules_set(thread_id, rules).map(drop),
            None => self.ledger.project_rules_from_default(thread_id),
        }
    }

    /// Starts another thread beside `source`: a board of its own in the same workspace and folder, with
    /// `source`'s settings and a copy of each member on its team, all of it or nothing. `source` stays
    /// as it is, whether it is active, paused or closed; an archived one is restored first.
    ///
    /// A fork is given `source`'s rules, memory, specs and routines too, as they are now, and its Chief and
    /// Counsels are told where they are ([`Self::send_fork_handovers`]). What `source`'s members are in
    /// the middle of stays theirs: their conversations, tasks, messages, stops and limits.
    ///
    /// The team is written down as it is, not hired: one above what a role may hold today is copied
    /// whole. The person's alone.
    pub fn project_thread_start(
        &self,
        caller: &Caller,
        source: &Project,
        asked: &ThreadStart<'_>,
    ) -> Result<(Project, Vec<Member>), BoardError> {
        Self::person_only(caller, "start a thread")?;
        let name = name_checked("thread", asked.name)?;
        let description = description_checked("thread", asked.description.unwrap_or_default())?;
        if asked.fork && asked.rules.is_some() {
            return refused("a fork has the rules of the thread it is made from: change them once it is there");
        }
        let rules = asked.rules.map(rules_checked).transpose()?;
        self.ledger.atomic(|| {
            let source = self.project_again(source)?;
            if source.archived {
                return refused(format!(
                    "{} is archived; restore it first before starting a thread from it (cf4 project restore)",
                    source.said()
                ));
            }
            let team = self.ledger.members(source.id)?;
            if asked.passes.len() != team.len() {
                return refused("each team member is added with a pass of its own");
            }
            let now = self.now();
            let slug = if name == source.workspace_name {
                self.free_slug(name)?
            } else {
                self.free_slug(&format!("{} {name}", source.workspace_name))?
            };
            let forked_from = asked.fork.then_some(source.id);
            let thread = self.ledger.project_add_in_workspace(
                source.workspace_id,
                forked_from,
                &slug,
                name,
                &source.dir,
                now,
            )?;
            self.ledger.project_describe(thread.id, description)?;
            self.ledger.project_auto_quota_recovery(thread.id, source.auto_quota_recovery)?;
            self.ledger.project_specs_set(thread.id, source.specs_on, source.specs_folder.as_deref())?;
            let copied = team
                .into_iter()
                .zip(asked.passes)
                .map(|(member, pass)| {
                    let copy = self.member_copied(&member, thread.id, &(asked.args_of)(&member), pass, now)?;
                    Ok((member, copy))
                })
                .collect::<Result<Vec<_>, BoardError>>()?;
            if asked.fork {
                self.ledger.project_rules_copy(source.id, thread.id)?;
                let copy_of: HashMap<i64, i64> = copied.iter().map(|(member, copy)| (member.id, copy.id)).collect();
                self.ledger.memory_clone_project(source.id, thread.id)?;
                self.ledger.specs_clone_project(source.id, thread.id)?;
                self.ledger.routines_clone_project(source.id, thread.id, &copy_of, now)?;
                self.send_fork_handovers(&source, &copied, asked.active_specs, now)?;
            } else {
                self.rules_begun(thread.id, rules.as_ref())?;
            }
            Ok((self.project_again(&thread)?, copied.into_iter().map(|(_, copy)| copy).collect()))
        })
    }

    /// Writes `member` down again in the thread `thread_id`, on `args` and a pass of its own: who it is
    /// and what it runs on, and nothing of what it did.
    fn member_copied(
        &self,
        member: &Member,
        thread_id: i64,
        args: &[String],
        pass: &str,
        now: u64,
    ) -> Result<Member, BoardError> {
        let role = member.role.effective();
        let copy = self.ledger.member_add(
            &NewMember {
                project_id: thread_id,
                name: &member.name,
                role,
                harness: &member.harness,
                model: member.model.as_deref(),
                effort: member.effort.as_deref(),
                model_name: member.model_name.as_deref(),
                args,
                pass,
                tier: member.tier,
                roles: &[role],
            },
            now,
        )?;
        self.ledger.member_set_consensus(copy.id, member.is_consensus_coordinator, member.in_consensus)?;
        self.ledger.member(copy.id)?.ok_or_else(|| BoardError::NotFound("the team member is gone".to_owned()))
    }

    /// Gives a thread (`project` row) another name to be shown by: some text on one line, at most
    /// 100 characters. Its short name, its folder, and its workspace's name stay as they are (even
    /// when it is the workspace's only thread).
    pub fn project_rename(&self, caller: &Caller, project: &Project, name: &str) -> Result<Project, BoardError> {
        Self::person_only(caller, "rename a project")?;
        let name = name_checked("project", name)?;
        self.ledger.atomic(|| {
            self.ledger.project_rename(project.id, name)?;
            self.project_again(project)
        })
    }

    /// Gives the workspace `project` is a thread of another name, and updates each of its threads
    /// whose name still matched the old workspace name (leaving custom thread names untouched).
    /// Gives back every thread of the workspace: each is shown under that workspace name.
    /// The person's alone.
    pub fn workspace_rename(&self, caller: &Caller, project: &Project, name: &str) -> Result<Vec<i64>, BoardError> {
        Self::person_only(caller, "rename a project")?;
        Ok(self.ledger.workspace_rename(project.workspace_id, name_checked("project", name)?)?)
    }

    /// What the person writes of a project, for themselves: one line of at most 200
    /// characters. Left empty, it is taken away. No member is told it.
    pub fn project_describe(
        &self,
        caller: &Caller,
        project: &Project,
        description: &str,
    ) -> Result<Project, BoardError> {
        Self::person_only(caller, "describe a project")?;
        let description = description_checked("project", description)?;
        self.ledger.atomic(|| {
            self.ledger.project_describe(project.id, description)?;
            self.project_again(project)
        })
    }

    pub fn project_auto_quota_recovery(
        &self,
        caller: &Caller,
        project: &Project,
        enabled: bool,
    ) -> Result<Project, BoardError> {
        Self::person_only(caller, "change automatic quota recovery")?;
        self.ledger.atomic(|| {
            self.ledger.project_auto_quota_recovery(project.id, enabled)?;
            self.dispatch_all_free_slots(project.id)?;
            self.project_again(project)
        })
    }

    /// Closes a project: its routines rest until it is resumed, and a run of one under way ends. That
    /// its terminals end is the host's to see to. The person's alone.
    pub fn project_close(&self, caller: &Caller, project: &Project) -> Result<Project, BoardError> {
        Self::may_resume_or_close(caller, "close a project")?;
        self.ledger.atomic(|| {
            self.close(project, "the project was closed")?;
            self.project_again(project)
        })
    }

    /// One closed already stays as of when it was.
    fn close(&self, project: &Project, why: &str) -> Result<(), BoardError> {
        if project.closed_at_ms.is_none() {
            self.ledger.project_set_closed_at(project.id, Some(self.now()))?;
        }
        self.routines_cancel(project, why)
    }

    /// Opens a project the person closed: its routines go on from now. One that was not closed, though
    /// its terminals ended with their host, stays as it is. The person's alone.
    pub fn project_resume(&self, caller: &Caller, project: &Project) -> Result<Project, BoardError> {
        Self::may_resume_or_close(caller, "resume a project")?;
        if project.closed_at_ms.is_none() {
            return Ok(project.clone());
        }
        self.ledger.atomic(|| {
            self.ledger.project_set_closed_at(project.id, None)?;
            self.routines_go_on(project.id)?;
            self.project_again(project)
        })
    }

    /// Archives a project as of now: kept whole (its team, tasks, messages and history) and out
    /// of the way, and started by nothing until it is restored. One archived already stays as of
    /// when it was. That none of its terminals runs is the host's to see to before. It is closed
    /// from then on, also once restored. The person's alone.
    pub fn project_archive(&self, caller: &Caller, project: &Project) -> Result<Project, BoardError> {
        Self::person_only(caller, "archive a project")?;
        if project.archived {
            return Ok(project.clone());
        }
        self.ledger.atomic(|| {
            self.close(project, "the project was archived")?;
            self.ledger.project_set_archived(project.id, Some(self.now()))?;
            self.project_again(project)
        })
    }

    /// Restores an archived project: it is closed again, and nothing of it is started. One not
    /// archived stays as it is. The person's alone.
    pub fn project_restore(&self, caller: &Caller, project: &Project) -> Result<Project, BoardError> {
        Self::person_only(caller, "restore a project")?;
        if !project.archived {
            return Ok(project.clone());
        }
        self.ledger.atomic(|| {
            self.ledger.project_set_archived(project.id, None)?;
            self.project_again(project)
        })
    }

    /// Removes a project from the board store. The person's alone; never touches `project.dir`.
    pub fn project_remove(&self, caller: &Caller, project: &Project) -> Result<(), BoardError> {
        Self::person_only(caller, "remove a project")?;
        self.ledger.project_remove(project.id)?;
        Ok(())
    }

    /// The folder of specs that a project's viewer reads, as it was saved. The person's alone.
    pub fn project_specs(&self, caller: &Caller, project: &Project) -> Result<cf_proto::EffectiveSpecs, BoardError> {
        Self::person_only(caller, "read the project's specs folder")?;
        Ok(self.ledger.effective_specs(project)?)
    }

    /// Reads the person's Default rules, which a new thread is given a copy of. The person's alone.
    pub fn global_rules(&self, caller: &Caller) -> Result<GlobalRules, BoardError> {
        Ok(self.global_rules_state(caller)?.rules)
    }

    /// Reads the full structured state of the person's Default rules (effective rules and any
    /// read-only backup of transitioned legacy Architect / Advisor rules). The person's alone.
    pub fn global_rules_state(&self, caller: &Caller) -> Result<GlobalRulesState, BoardError> {
        Self::person_only(caller, "read the Default rules")?;
        Ok(self.ledger.global_rules_state()?)
    }

    /// Changes the person's Default rules and gives them back in canonical form; no thread there is
    /// has them changed. A block left out (`all: None`, a role not in `roles`) stays as it is; one
    /// given is checked by [`cf_proto::check_rules_block`] and replaces it, and one empty or only
    /// whitespace clears it. A retired role (`advisor`), a role named twice, or any block over the cap
    /// refuses the whole change: nothing is written. The person's alone.
    pub fn global_rules_set(
        &self,
        caller: &Caller,
        all: Option<&str>,
        roles: &[RoleRules],
    ) -> Result<GlobalRules, BoardError> {
        Ok(self.global_rules_set_state(caller, all, roles, None)?.rules)
    }

    /// As [`Board::global_rules_set`], with the Consensus Coordinator's block, returning the full
    /// [`GlobalRulesState`].
    pub fn global_rules_set_state(
        &self,
        caller: &Caller,
        all: Option<&str>,
        roles: &[RoleRules],
        consensus_coordinator: Option<&str>,
    ) -> Result<GlobalRulesState, BoardError> {
        Self::person_only(caller, "change the Default rules")?;
        let all = all.map(shared_rules_checked).transpose()?;
        let consensus_coordinator = consensus_coordinator.map(coordinator_rules_checked).transpose()?;
        let roles = role_rules_checked(roles)?;
        // Only the blocks given are written; what a later build stored beside them stays.
        self.ledger
            .global_rules_patch_state(all.as_deref(), &roles, consensus_coordinator.as_deref())
            .map_err(rules_not_saved)
    }

    /// Reads the rules of the thread `project`. The person's alone.
    pub fn thread_rules(&self, caller: &Caller, project: &Project) -> Result<GlobalRulesState, BoardError> {
        Self::person_only(caller, "read a thread's rules")?;
        Ok(self.ledger.project_rules_state(project.id)?)
    }

    /// Makes `rules` those of the thread `project`, every block of them: one left out or empty is
    /// cleared. Each is checked as [`Board::global_rules_set`] checks it. Refused where the thread's
    /// rules are not those `expected` names ([`GlobalRulesState::revision`]; none: it had none), so that
    /// no change made meanwhile is lost. Returns them as they were and as they are. The person's alone.
    pub fn thread_rules_set(
        &self,
        caller: &Caller,
        project: &Project,
        expected: Option<&str>,
        rules: &GlobalRules,
    ) -> Result<(GlobalRulesState, GlobalRulesState), BoardError> {
        Self::person_only(caller, "change a thread's rules")?;
        let rules = rules_checked(rules)?;
        self.ledger.atomic(|| {
            let was = self.ledger.project_rules_state(project.id)?;
            if was.revision().as_deref() != expected {
                return refused("this thread's rules were changed since you opened them: open them again, then save");
            }
            let now = self.ledger.project_rules_set(project.id, &rules).map_err(rules_not_saved)?;
            Ok((was, now))
        })
    }

    fn project_again(&self, project: &Project) -> Result<Project, BoardError> {
        self.ledger.project(project.id)?.ok_or_else(|| BoardError::NotFound("the project is gone".to_owned()))
    }
}

/// The projects' short names, sorted, as a refusal lists them.
fn slugs_of(projects: &[Project]) -> String {
    let mut slugs: Vec<&str> = projects.iter().map(|project| project.slug.as_str()).collect();
    slugs.sort_unstable();
    slugs.join(", ")
}
