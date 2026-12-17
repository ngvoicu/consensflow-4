use std::path::Path;

use cf_ledger::{GlobalRulesState, LedgerError, Member, Project};
use cf_proto::board::MemberSpec;
use cf_proto::{MemberRole, RulesConflictChoice};

use super::{
    refused, require_selectable_role, slug_of, Board, BoardError, Caller, Runs, ARCHITECT_RULES_CONFLICT_EDIT_REFUSAL,
    DESCRIPTION_MOST, NAME_MOST,
};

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
        let base = slug_of(&name);
        let mut slug = base.clone();
        let mut n = 2;
        while self.ledger.project_by_slug(&slug)?.is_some() {
            slug = format!("{base}-{n}");
            n += 1;
        }
        Ok(self.ledger.project_add(&slug, &name, dir, self.now())?)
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
    pub fn project_start_named(
        &self,
        caller: &Caller,
        dir: &str,
        name: Option<&str>,
        members: &[MemberSpec],
        passes: &[String],
        model_names: &[Option<String>],
    ) -> Result<(Project, Vec<Member>), BoardError> {
        Self::person_only(caller, "start a project")?;
        if passes.len() != members.len() || model_names.len() != members.len() {
            return refused("a project is started with one pass for each of its team members");
        }
        // Reject retired roles across every primary and backup spec before mutating anything.
        for member in members {
            require_selectable_role(member.role)?;
        }
        // Every project has exactly one mandatory Chief (non-backup).
        let chiefs =
            members.iter().filter(|member| member.role == MemberRole::Chief && member.backup_of.is_none()).count();
        if chiefs != 1 {
            return refused("a project has one Chief");
        }
        self.ledger.atomic(|| {
            let project = self.project_added(dir, name)?;
            let mut added = Vec::with_capacity(members.len());
            for ((member, pass), model_name) in members.iter().zip(passes).zip(model_names) {
                let runs = Runs {
                    harness: &member.harness,
                    model: member.model.as_deref(),
                    effort: member.effort.as_deref(),
                    model_name: model_name.as_deref(),
                    args: &member.args,
                };
                // A backup, of a member named before it: it holds no slot.
                if let Some(of) = &member.backup_of {
                    let Some(of) = added.iter().find(|one: &&Member| one.name == *of) else {
                        return refused(format!(
                            "{} is a backup of {of}, named before it: a backup comes after its member",
                            member.name
                        ));
                    };
                    if member.role != of.role {
                        return refused(format!(
                            "{} is a backup of {}: its role is its member's ({})",
                            member.name,
                            of.name,
                            of.role.word()
                        ));
                    }
                    let of = of.clone();
                    let backup = self.member_backup(caller, &project, &of.name, Some(&member.name), &runs, pass)?;
                    added.push(backup);
                    continue;
                }
                // Each slot is checked against those added before it: a team that names one
                // slot twice is refused whole.
                let new =
                    self.member_add_runs(caller, &project, &member.name, member.role, member.tier, &runs, pass)?;
                added.push(new);
            }
            Ok((project, added))
        })
    }

    /// Gives a project another name to be shown by: some text on one line, at most 100
    /// characters. Its short name and its folder stay, so it is found as before.
    pub fn project_rename(&self, caller: &Caller, project: &Project, name: &str) -> Result<Project, BoardError> {
        Self::person_only(caller, "rename a project")?;
        let name = name.trim();
        if name.is_empty() {
            return refused("a project's name is some text");
        }
        if name.contains(['\n', '\r']) {
            return refused("a project's name is one line");
        }
        if name.chars().count() > NAME_MOST {
            return refused(format!("a project's name is at most {NAME_MOST} characters"));
        }
        self.ledger.atomic(|| {
            self.ledger.project_rename(project.id, name)?;
            self.project_again(project)
        })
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
        let description = description.trim();
        if description.contains(['\n', '\r']) {
            return refused("a project's description is one line");
        }
        if description.chars().count() > DESCRIPTION_MOST {
            return refused(format!("a project's description is at most {DESCRIPTION_MOST} characters"));
        }
        self.ledger.atomic(|| {
            self.ledger.project_describe(project.id, (!description.is_empty()).then_some(description))?;
            self.project_again(project)
        })
    }

    /// Archives a project as of now: kept whole (its team, tasks, messages and history) and out
    /// of the way, and started by nothing until it is restored. One archived already stays as of
    /// when it was. That it is closed, with none of its terminals running, is the host's to see
    /// to before. The person's alone.
    pub fn project_archive(&self, caller: &Caller, project: &Project) -> Result<Project, BoardError> {
        Self::person_only(caller, "archive a project")?;
        if project.archived {
            return Ok(project.clone());
        }
        self.ledger.atomic(|| {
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

    /// Reads the host-wide default Specmint settings. The person's alone.
    pub fn app_specs(&self, caller: &Caller) -> Result<cf_proto::AppSpecs, BoardError> {
        Self::person_only(caller, "read app specs settings")?;
        Ok(self.ledger.app_specs()?)
    }

    /// Updates the host-wide default Specmint settings after validating any custom folder.
    /// The person's alone.
    pub fn app_specs_set(
        &self,
        caller: &Caller,
        on: bool,
        folder: Option<&str>,
        variant: Option<cf_proto::SpecVariant>,
    ) -> Result<cf_proto::AppSpecs, BoardError> {
        Self::person_only(caller, "change app specs settings")?;
        let folder = match folder.map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(raw) => Some(cf_proto::check_specs_folder(raw).map_err(BoardError::Refused)?),
        };
        let next = cf_proto::AppSpecs { on, folder, variant };
        self.ledger.app_specs_set(&next)?;
        Ok(next)
    }

    /// Updates one project's Specmint overrides (`None` inherits the app-wide setting) after
    /// validating any custom folder. The person's alone.
    pub fn project_specs_set(
        &self,
        caller: &Caller,
        project: &Project,
        on: Option<bool>,
        folder: Option<&str>,
        variant: Option<cf_proto::SpecVariant>,
    ) -> Result<(Project, cf_proto::EffectiveSpecs), BoardError> {
        Self::person_only(caller, "change project specs settings")?;
        let folder = match folder.map(str::trim).filter(|s| !s.is_empty()) {
            None => None,
            Some(raw) => Some(cf_proto::check_specs_folder(raw).map_err(BoardError::Refused)?),
        };
        self.ledger.atomic(|| {
            self.ledger.project_specs_set(project.id, on, folder.as_deref(), variant)?;
            let updated = self.project_again(project)?;
            let app = self.ledger.app_specs()?;
            let effective = updated.effective_specs(&app);
            Ok((updated, effective))
        })
    }

    /// Reads the person's host-wide global rules. The person's alone.
    pub fn global_rules(&self, caller: &Caller) -> Result<cf_proto::GlobalRules, BoardError> {
        Ok(self.global_rules_state(caller)?.rules)
    }

    /// Reads the full structured state of the person's host-wide global rules (effective rules,
    /// legacy `advisor` origin, unresolved conflict, and archive). The person's alone.
    pub fn global_rules_state(&self, caller: &Caller) -> Result<GlobalRulesState, BoardError> {
        Self::person_only(caller, "read the global rules")?;
        Ok(self.ledger.global_rules_state()?)
    }

    /// Changes the person's host-wide global rules and gives them back in canonical form. A
    /// block left out (`all: None`, a role not in `roles`) stays as it is; one given is checked
    /// by [`cf_proto::check_rules_block`] and replaces it, and one empty or only whitespace
    /// clears it. A retired role (`advisor`), a role named twice, an edit of `architect` while an
    /// unresolved conflict exists, or any block over the cap refuses the whole change: nothing is
    /// written. The person's alone.
    pub fn global_rules_set(
        &self,
        caller: &Caller,
        all: Option<&str>,
        roles: &[cf_proto::RoleRules],
    ) -> Result<cf_proto::GlobalRules, BoardError> {
        Ok(self.global_rules_set_state(caller, all, roles)?.rules)
    }

    /// As [`Board::global_rules_set`], returning the full [`GlobalRulesState`].
    pub fn global_rules_set_state(
        &self,
        caller: &Caller,
        all: Option<&str>,
        roles: &[cf_proto::RoleRules],
    ) -> Result<GlobalRulesState, BoardError> {
        Self::person_only(caller, "change the global rules")?;
        let checked = |whose: &str, raw: &str| {
            cf_proto::check_rules_block(raw).map_err(|why| BoardError::Refused(format!("Rules for {whose}: {why}")))
        };
        let all = all.map(|raw| checked("all roles", raw)).transpose()?;
        let mut given: Vec<cf_proto::RoleRules> = Vec::with_capacity(roles.len());
        for block in roles {
            require_selectable_role(block.role)?;
            let word = block.role.word();
            if given.iter().any(|earlier| earlier.role == block.role) {
                return refused(format!("{word} is named twice: give each role's rules once"));
            }
            given.push(cf_proto::RoleRules { role: block.role, text: checked(word, &block.text)? });
        }
        // Only the blocks given are written; what a later build stored beside them stays.
        self.ledger.global_rules_patch_state(all.as_deref(), &given).map_err(|err| match err {
            LedgerError::RulesConflict => BoardError::Refused(ARCHITECT_RULES_CONFLICT_EDIT_REFUSAL.to_owned()),
            LedgerError::RulesRepairRequired(why) => BoardError::Refused(why),
            other => BoardError::Ledger(other),
        })
    }

    /// Explicitly resolves an unresolved Architect / Advisor global rules conflict on this host.
    /// Validates person-only access, replacement block size, active conflict, and `expected_token`
    /// atomically without modifying state on refusal.
    pub fn global_rules_resolve(
        &self,
        caller: &Caller,
        choice: &RulesConflictChoice,
        expected_token: &str,
    ) -> Result<GlobalRulesState, BoardError> {
        Self::person_only(caller, "resolve the global rules conflict")?;
        if let RulesConflictChoice::Replace { text } = choice {
            let normalized = cf_proto::check_rules_block(text)
                .map_err(|why| BoardError::Refused(format!("Rules for architect: {why}")))?;
            if normalized.is_empty() {
                return refused(
                    "replacement architect rules cannot be empty; choose Clear to remove the architect rules block",
                );
            }
        }
        self.ledger.global_rules_resolve(choice, expected_token, self.now()).map_err(|err| match err {
            LedgerError::RulesConflictNotActive => {
                BoardError::Refused("no unresolved Architect / Advisor global rules conflict exists".to_owned())
            }
            LedgerError::RulesConflictStale => BoardError::Refused(
                "the Architect / Advisor global rules conflict changed since it was read; reload Global Rules and try again"
                    .to_owned(),
            ),
            LedgerError::RulesReplaceEmpty => BoardError::Refused(
                "replacement architect rules cannot be empty; choose Clear to remove the architect rules block"
                    .to_owned(),
            ),
            LedgerError::RulesRepairRequired(why) => BoardError::Refused(why),
            LedgerError::RulesBlockTooLarge(why) => BoardError::Refused(format!("Rules for architect: {why}")),
            other => BoardError::Ledger(other),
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
