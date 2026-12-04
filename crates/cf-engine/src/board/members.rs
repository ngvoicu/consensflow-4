use cf_ledger::{Member, NewMember, NewMessage, Party, Project};
use cf_proto::board::{task_label, BOARD, PERSON};
use cf_proto::{MemberRole, MessageKind, TaskState, Tier};

use super::{
    image_designer_runs, member_name_is_plain, refused, slot_taken, Board, BoardError, Caller, Runs, MOST_LEADS,
};
use crate::text;

impl Board {
    /// The member the person asks to stop or to start again, and whether they may: it is
    /// theirs alone to do, and the member must be on this board.
    pub fn member_to_stop_or_start(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        doing: &str,
    ) -> Result<Member, BoardError> {
        Self::person_only(caller, doing)?;
        match self.ledger.member_by_name(project.id, name)? {
            Some(member) => Ok(member),
            None => refused(format!("no team member named {name} is on this board")),
        }
    }

    /// What a member runs on from its next start. Who it is stays: its name, its role, its
    /// pass, and what it holds.
    pub fn member_change(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        harness: &str,
        model: Option<&str>,
        args: &[String],
    ) -> Result<Member, BoardError> {
        let runs = Runs { harness, model, effort: None, model_name: None, args };
        self.member_change_runs(caller, project, name, &runs)
    }

    /// As [`Board::member_change`], with the model's effort and listed name.
    pub fn member_change_runs(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        runs: &Runs<'_>,
    ) -> Result<Member, BoardError> {
        Self::person_only(caller, "change a team member")?;
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if member.role == MemberRole::Designer {
                image_designer_runs(runs.harness, runs.model, runs.effort)?;
            }
            self.ledger.member_change(member.id, runs.harness, runs.model, runs.effort, runs.model_name, runs.args)?;
            // On another harness it starts afresh: a conversation of the harness it ran before is
            // not taken up on the one it runs next. Within its harness, its conversations go on
            // with the model and effort it is given now (a flag wins over the conversation's own
            // model: ConsensFlow 3's probe), and a Save that changed nothing loses none.
            if member.harness != runs.harness {
                self.ledger.conversations_forget_for_member(member.id)?;
            }
            self.ledger
                .member(member.id)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))
        })
    }

    /// The Chief or a lead the person asks to switch: by its name. A member that takes tasks
    /// is not switched: what it runs on is changed in Project settings.
    pub fn member_to_switch(&self, caller: &Caller, project: &Project, name: &str) -> Result<Member, BoardError> {
        Self::person_only(caller, "switch a Chief or a lead")?;
        let member = self
            .ledger
            .member_by_name(project.id, name)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
        if !member.role.coordinates() {
            return Err(BoardError::Refused(format!(
                "only the Chief or a lead is switched; {name} takes tasks: change what it runs on in Project settings \
                 (cf4 team change {name} …)"
            )));
        }
        Ok(member)
    }

    /// A member the person started again is given what waits in line for it: in its role and
    /// tier's line (given while each of them was stopped), or in a line of its own.
    pub fn member_started(&self, member_id: i64) -> Result<(), BoardError> {
        self.ledger.atomic(|| self.give_next_in_line(member_id))
    }

    /// A member's work tier, changed by the person: what it is given from now. Each of its roles
    /// at the new tier must be a slot nobody else holds. A task waiting for a slot it takes goes
    /// to it at once; one waiting for a slot it leaves waits there for a member added to it, or
    /// goes to the nearest held one.
    pub fn member_tier(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        tier: Tier,
    ) -> Result<Member, BoardError> {
        Self::person_only(caller, "change a team member's tier")?;
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if !member.role.has_tier() {
                return refused(format!(
                    "a {} has no work tier: a tier is a member's that takes tasks ({}), but an image designer's",
                    member.role.name(),
                    MemberRole::taking_words()
                ));
            }
            if member.backup_of.is_some() {
                return refused(format!("{name} is a backup: its tier is its member's"));
            }
            self.require_free(project.id, Some(member.id), &member.roles, Some(tier))?;
            self.ledger.member_set_tier(member.id, tier)?;
            self.give_next_in_line(member.id)?;
            self.ledger
                .member(member.id)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))
        })
    }

    /// Adds a member, of the standard tier when it takes tasks. `pass` is the fresh pass the
    /// host made for it.
    #[allow(clippy::too_many_arguments)]
    pub fn member_add(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        role: MemberRole,
        harness: &str,
        model: Option<&str>,
        args: &[String],
        pass: &str,
    ) -> Result<Member, BoardError> {
        self.member_add_tiered(caller, project, name, role, None, harness, model, args, pass)
    }

    /// Adds a member of a tier: one that takes tasks has one (standard when none is named), a
    /// Chief or a lead none. A task that waits in the line of its role and tier goes to it at
    /// once.
    #[allow(clippy::too_many_arguments)]
    pub fn member_add_tiered(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        role: MemberRole,
        tier: Option<Tier>,
        harness: &str,
        model: Option<&str>,
        args: &[String],
        pass: &str,
    ) -> Result<Member, BoardError> {
        let runs = Runs { harness, model, effort: None, model_name: None, args };
        self.member_add_runs(caller, project, name, role, tier, &runs, pass)
    }

    /// As [`Board::member_add_tiered`], with the model's effort and listed name.
    #[allow(clippy::too_many_arguments)]
    pub fn member_add_runs(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        role: MemberRole,
        tier: Option<Tier>,
        runs: &Runs<'_>,
        pass: &str,
    ) -> Result<Member, BoardError> {
        self.member_add_roles(caller, project, name, &[role], tier, runs, pass)
    }

    /// Adds a member that holds `roles` (its first its role): a member that takes tasks holds
    /// each at its one tier, a slot each, and is refused a slot another member holds, naming
    /// whose (Add never merges: another role for a member on the team is
    /// [`Board::member_roles`]). A task waiting for a slot it takes goes to it at once.
    #[allow(clippy::too_many_arguments)]
    pub fn member_add_roles(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        roles: &[MemberRole],
        tier: Option<Tier>,
        runs: &Runs<'_>,
        pass: &str,
    ) -> Result<Member, BoardError> {
        let Runs { harness, model, effort, model_name, args } = *runs;
        Self::person_only(caller, "add a team member")?;
        let Some(&role) = roles.first() else {
            return refused("a team member holds a role");
        };
        if roles.len() > 1 {
            Self::roles_held_together(roles)?;
        }
        if !role.has_tier() && tier.is_some() {
            return refused(format!(
                "a {} has no work tier: a tier is a member's that takes tasks ({}), but an image designer's",
                role.name(),
                MemberRole::taking_words()
            ));
        }
        if role == MemberRole::Designer {
            image_designer_runs(harness, model, effort)?;
        }
        let tier = role.has_tier().then(|| tier.unwrap_or_default());
        if !member_name_is_plain(name) {
            return refused(format!(
                "a team member's name is lowercase letters, digits and dashes, and not {PERSON:?} or \
                 {BOARD:?}: {name:?}"
            ));
        }
        let member = NewMember {
            project_id: project.id,
            name,
            role,
            harness,
            model,
            effort,
            model_name,
            args,
            pass,
            tier,
            roles,
            backup_of: None,
        };
        self.ledger.atomic(|| {
            if self.ledger.member_by_name(project.id, name)?.is_some() {
                return refused(format!("a team member named {name} is already on this board"));
            }
            if role == MemberRole::Chief && self.ledger.chief(project.id)?.is_some() {
                return refused("this project already has a Chief");
            }
            let leads =
                self.ledger.members(project.id)?.iter().filter(|member| member.role == MemberRole::Lead).count();
            if role == MemberRole::Lead && leads >= MOST_LEADS {
                return refused(format!("a project has at most three leads; this one has {leads}"));
            }
            self.require_free(project.id, None, roles, tier)?;
            let member = self.ledger.member_add(&member, self.now())?;
            self.give_next_in_line(member.id)?;
            Ok(member)
        })
    }

    /// Several roles held by one member: each takes tasks at a tier, and none twice. The Chief,
    /// a lead and the image designer hold their one role.
    fn roles_held_together(roles: &[MemberRole]) -> Result<(), BoardError> {
        if let Some(one) = roles.iter().find(|role| !role.has_tier()) {
            return refused(format!(
                "a {} holds its one role: a member holds several only of those that take tasks at a tier",
                one.name()
            ));
        }
        for (at, role) in roles.iter().enumerate() {
            if roles[..at].contains(role) {
                return refused(format!("a team member holds a role once: {} is named twice", role.name()));
            }
        }
        Ok(())
    }

    /// The members that hold `role` at `tier` (the image designer's slot at any), the earliest
    /// added first: one by the slot rule; more only from a store of before it. A backup, and a
    /// member that left, hold none.
    pub(super) fn holders(
        &self,
        project_id: i64,
        role: MemberRole,
        tier: Option<Tier>,
    ) -> Result<Vec<Member>, BoardError> {
        let tier = role.has_tier().then(|| tier.unwrap_or_default());
        Ok(self.ledger.members(project_id)?.into_iter().filter(|member| member.holds(role, tier)).collect())
    }

    /// Refuses a slot another member holds, naming whose: each of `roles` at `tier` (the image
    /// designer's at none). `except`: the member itself.
    fn require_free(
        &self,
        project_id: i64,
        except: Option<i64>,
        roles: &[MemberRole],
        tier: Option<Tier>,
    ) -> Result<(), BoardError> {
        for role in roles.iter().copied().filter(|role| role.takes_tasks()) {
            let at = role.has_tier().then(|| tier.unwrap_or_default());
            if let Some(there) =
                self.holders(project_id, role, at)?.into_iter().find(|holder| Some(holder.id) != except)
            {
                return Err(slot_taken(role, at, &there.name));
            }
        }
        Ok(())
    }

    /// Gives a member that takes tasks another role at its tier (refused where another member
    /// holds that slot), or takes one of its roles away. Its only role is not taken: the member
    /// is removed instead. A task waiting for the slot it takes goes to it at once; a task it
    /// holds stays in its hand. The person's alone.
    pub fn member_roles(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        role: MemberRole,
        give: bool,
    ) -> Result<Member, BoardError> {
        Self::person_only(caller, "give a team member a role or take one away")?;
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if member.backup_of.is_some() {
                return refused(format!(
                    "{name} is a backup: it holds no role of its own, and takes its member's tasks only when they are moved to it"
                ));
            }
            if !member.role.has_tier() {
                return refused(format!("a {} holds its one role", member.role.name()));
            }
            let mut roles = member.roles.clone();
            if give {
                if roles.contains(&role) {
                    return refused(format!("{name} is a {} already", role.name()));
                }
                roles.push(role);
                Self::roles_held_together(&roles)?;
                self.require_free(project.id, Some(member.id), &[role], member.tier)?;
            } else {
                if !roles.contains(&role) {
                    return refused(format!("{name} is no {}", role.name()));
                }
                if roles.len() == 1 {
                    return refused(format!(
                        "{} is {name}'s only role: remove the team member (cf4 team remove {name})",
                        role.name()
                    ));
                }
                roles.retain(|held| *held != role);
            }
            self.ledger.member_set_roles(member.id, &roles)?;
            self.place_waiting(project.id)?;
            self.ledger
                .member(member.id)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))
        })
    }

    /// A backup for a member that takes tasks: a member of its own, on any harness and model,
    /// that holds no slot and takes the member's tasks only when the board moves one to it
    /// (its member cannot run it). Its role and tier are its member's. One a member; none for
    /// a backup, the Chief, a lead or the image designer. Named `<member>-backup` when no name
    /// is given. The person's alone.
    pub fn member_backup(
        &self,
        caller: &Caller,
        project: &Project,
        of: &str,
        name: Option<&str>,
        runs: &Runs<'_>,
        pass: &str,
    ) -> Result<Member, BoardError> {
        Self::person_only(caller, "give a team member a backup")?;
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, of)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {of}")))?;
            if member.backup_of.is_some() {
                return refused(format!("{of} is a backup: a backup has no backup of its own"));
            }
            if !member.role.has_tier() {
                return refused(format!(
                    "a {} has no backup: a backup is a member's that takes tasks at a tier ({})",
                    member.role.name(),
                    MemberRole::taking_words()
                ));
            }
            if let Some(there) = self.ledger.backup_of(member.id)? {
                return refused(format!(
                    "{of} has a backup, @{}: change it (cf4 team change {}) or remove it (cf4 team remove {}) first",
                    there.name, there.name, there.name
                ));
            }
            let name = match name {
                Some(name) => name.to_owned(),
                None => {
                    // "<member>-backup", within a name's 32 characters.
                    let stem: String = of.chars().take(32 - "-backup".len()).collect();
                    format!("{}-backup", stem.trim_end_matches('-'))
                }
            };
            self.backup_added(project, &member, &name, runs, pass)
        })
    }

    /// Adds `name` as `member`'s backup, its name checked as any member's.
    fn backup_added(
        &self,
        project: &Project,
        member: &Member,
        name: &str,
        runs: &Runs<'_>,
        pass: &str,
    ) -> Result<Member, BoardError> {
        if !member_name_is_plain(name) {
            return refused(format!(
                "a team member's name is lowercase letters, digits and dashes, and not {PERSON:?} or {BOARD:?}: {name:?}"
            ));
        }
        if self.ledger.member_by_name(project.id, name)?.is_some() {
            return refused(format!("a team member named {name} is already on this board"));
        }
        let Runs { harness, model, effort, model_name, args } = *runs;
        let new = NewMember {
            project_id: project.id,
            name,
            role: member.role,
            harness,
            model,
            effort,
            model_name,
            args,
            pass,
            tier: member.tier,
            roles: &[],
            backup_of: Some(member.id),
        };
        Ok(self.ledger.member_add(&new, self.now())?)
    }

    /// Takes a member that takes tasks off the team, its backup with it, or a backup alone.
    /// Its row is kept, for what it did on the board, and its pass is no one's: the same name
    /// added again comes back as it. Not while it or its backup holds a task not yet accepted.
    /// A task waiting for a slot it held waits on, for whoever takes the slot. Not the Chief
    /// or a lead. The person's alone.
    pub fn member_remove(&self, caller: &Caller, project: &Project, name: &str) -> Result<Member, BoardError> {
        Self::person_only(caller, "take a team member off the team")?;
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if member.role.coordinates() {
                return refused(format!(
                    "a {} is not taken off the team: its work is the project's. Stop it (cf4 team stop {name}) to keep it from being started",
                    member.role.name()
                ));
            }
            let backup = match member.backup_of {
                Some(_) => None,
                None => self.ledger.backup_of(member.id)?,
            };
            let holding = |who: &Member| -> Result<Vec<i64>, BoardError> {
                Ok(self
                    .ledger
                    .tasks(project.id)?
                    .into_iter()
                    .filter(|task| task.assignee == Some(who.id))
                    .filter(|task| {
                        matches!(
                            task.state,
                            TaskState::Queued
                                | TaskState::Working
                                | TaskState::Waiting
                                | TaskState::Lined
                                | TaskState::Done
                        )
                    })
                    .map(|task| task.id)
                    .collect())
            };
            for who in std::iter::once(&member).chain(backup.as_ref()) {
                if let Some(&task) = holding(who)?.first() {
                    return refused(format!(
                        "{} holds {} still: a team member is taken off once what it holds is accepted",
                        who.name,
                        task_label(task)
                    ));
                }
            }
            self.ledger.member_leave(member.id, self.now())?;
            self.place_waiting(project.id)?;
            Ok(member)
        })
    }

    /// Turns a Chief's or a lead's "do with your own hands" on or off. When it changes, the
    /// member is told so, once, in a note it reads with its next read; the same again writes
    /// nothing. The person's alone.
    pub fn member_hands(&self, caller: &Caller, project: &Project, name: &str, on: bool) -> Result<Member, BoardError> {
        Self::person_only(caller, "turn a team member's own hands on or off")?;
        self.ledger.atomic(|| {
            let mut member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if !member.role.coordinates() {
                return refused(format!(
                    "{name} is a worker: it does the tasks it is given. Own hands is a Chief's or a lead's"
                ));
            }
            if member.own_hands == on {
                return Ok(member);
            }
            self.ledger.member_set_own_hands(member.id, on)?;
            member.own_hands = on;
            self.send(
                &NewMessage {
                    project_id: project.id,
                    to: Party::Member(member.id),
                    from: Party::Board,
                    task_id: None,
                    kind: MessageKind::Note,
                    body: &text::own_hands_note(member.role, on),
                    reply_to: None,
                },
                self.now(),
            )?;
            Ok(member)
        })
    }

    /// Records a quota-exhaustion cooldown for `member_id` until `until_ms` so routed tasks
    /// fail over directly to its free backup until the quota window resets (`ARCH-21`).
    pub fn record_cooldown(&self, member_id: i64, until_ms: u64, reason: &str) -> Result<(), BoardError> {
        self.ledger.member_cooldown_set(member_id, until_ms, reason)?;
        Ok(())
    }

    /// Clears any active quota cooldown on `member_id` (e.g. on manual `cf4 team start`, `ARCH-21`).
    pub fn clear_cooldown(&self, member_id: i64) -> Result<(), BoardError> {
        self.ledger.member_cooldown_clear(member_id)?;
        Ok(())
    }

    /// Returns the active cooldown on `member_id`, if any, as of the board clock (`TEAM-34`).
    pub fn active_cooldown(&self, member_id: i64) -> Result<Option<cf_ledger::MemberCooldown>, BoardError> {
        Ok(self.ledger.member_cooldown_active(member_id, self.now())?)
    }
}
