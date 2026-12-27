use std::collections::HashSet;

use super::{check_member_name, refused, require_selectable_role, slot_taken, Board, BoardError, Caller, Runs};
use cf_ledger::{ExternalSession, LedgerError, Member, NewMember, Project};
use cf_proto::board::{task_label, MemberSpec};
use cf_proto::{MemberRole, TaskState, Tier};

/// What a name made for a member of `role` begins with; none for a Chief or Counsel, whose name is
/// the person's to give.
fn name_stem(role: MemberRole) -> Option<&'static str> {
    match role.effective() {
        MemberRole::Worker => Some("w"),
        MemberRole::Frontend => Some("fe"),
        MemberRole::Architect | MemberRole::Advisor => Some("ar"),
        MemberRole::Reviewer => Some("r"),
        MemberRole::Tester => Some("t"),
        MemberRole::Designer => Some("d"),
        MemberRole::Video => Some("v"),
        MemberRole::Chief | MemberRole::Counsel => None,
    }
}

impl Board {
    /// The project's Chief. Every project is made with one and keeps it, whether or not its
    /// terminal runs now.
    pub(super) fn chief_of(&self, project_id: i64) -> Result<Member, BoardError> {
        self.ledger.chief(project_id)?.ok_or_else(|| BoardError::NotFound("this project has no Chief".to_owned()))
    }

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

    /// What a member runs on from its next start: of a task's terminal, for the tasks it begins
    /// from now ([`Board::member_change_with_stuck`]). Who it is stays: its name, its role, its pass,
    /// and what it holds.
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
    pub(crate) fn member_change_runs(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        runs: &Runs<'_>,
    ) -> Result<Member, BoardError> {
        self.member_change_runs_named(caller, project, name, None, runs)
    }

    /// As [`Board::member_change_with_stuck`], where no host says which tasks are stuck.
    pub(crate) fn member_change_runs_named(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        new_name: Option<&str>,
        runs: &Runs<'_>,
    ) -> Result<Member, BoardError> {
        Ok(self.member_change_with_stuck(caller, project, name, new_name, runs, None)?.0)
    }

    /// Changes what a member runs on and what becomes of its tasks under way
    /// ([`Board::tasks_follow_change`]: one begun stays in its conversation, on what that was started
    /// on, unless it cannot go on there), and renames it where `new_name` differs from `name`, in
    /// one change. `stuck`: the tasks that cannot go on where they are, as the host sees them; None
    /// for those the member's block holds. Returns the member, and the tasks that now begin a new
    /// conversation on the harness it was changed to.
    pub fn member_change_with_stuck(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        new_name: Option<&str>,
        runs: &Runs<'_>,
        stuck: Option<&[i64]>,
    ) -> Result<(Member, Vec<i64>), BoardError> {
        Self::person_only(caller, "change a team member")?;
        let trimmed_rename = new_name.map(str::trim).filter(|candidate| !candidate.is_empty());
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if let Some(next) = trimmed_rename.filter(|next| *next != member.name) {
                check_member_name(next)?;
                if let Some(clash) = self
                    .ledger
                    .all_members_in_project(project.id)?
                    .into_iter()
                    .find(|other| other.id != member.id && other.name == next)
                {
                    return if !clash.left {
                        refused(format!("a team member is already named {next}"))
                    } else {
                        refused(format!("a former team member was already named {next}; pick another name"))
                    };
                }
                self.ledger.member_rename(member.id, next)?;
            }
            // Before the change: a conversation kept for its history is kept with what it ran on. A
            // new name alone moves nothing.
            let same_runs = member.harness == runs.harness
                && member.model.as_deref() == runs.model
                && member.effort.as_deref() == runs.effort
                && member.args == runs.args;
            let renamed_alone = same_runs && trimmed_rename.is_some_and(|next| next != member.name);
            let moved =
                if renamed_alone { Vec::new() } else { self.tasks_follow_change(&member, runs.harness, stuck)? };
            // A standing seat's own conversation is not taken up on another harness: it is kept for
            // its history. Within its harness it goes on with the model and effort given now (a flag
            // wins over the conversation's own model: ConsensFlow 3's probe).
            if member.harness != runs.harness {
                let cut = self.ledger.turn_under_way(member.id)?.is_some();
                self.ledger.external_session_clear(member.id)?;
                self.ledger.conversation_archive_one(member.id, None, self.now(), cut)?;
            }
            self.ledger.member_change(member.id, runs.harness, runs.model, runs.effort, runs.model_name, runs.args)?;
            let member = self
                .ledger
                .member(member.id)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            Ok((member, moved))
        })
    }

    /// The Chief or Counsel the person asks to switch: by its name. A member that takes tasks
    /// is not switched: what it runs on is changed in Project settings.
    pub fn member_to_switch(&self, caller: &Caller, project: &Project, name: &str) -> Result<Member, BoardError> {
        Self::person_only(caller, "switch a Chief or Counsel")?;
        let member = self
            .ledger
            .member_by_name(project.id, name)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
        if !member.standing() {
            return Err(BoardError::Refused(format!(
                "only the Chief or Counsel is switched; {name} is not a standing seat: change what it runs on in Project settings \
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
    /// at the new tier must have capacity. A task waiting for a slot it takes goes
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
            if !member.role.takes_tasks() {
                return refused(format!(
                    "a {} has no work tier: tiers apply to roles that take tasks ({})",
                    member.role.name(),
                    MemberRole::taking_words()
                ));
            }
            // Allow no-op tier saves on grandfathered over-cap slots; block increases into full slots.
            if member.tier.unwrap_or_default() != tier {
                self.require_free(project.id, Some(member.id), member.role.effective(), Some(tier))?;
            }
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
    /// Chief or Counsel none. A task that waits in the line of its role and tier goes to it at
    /// once.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn member_add_tiered(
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
    pub(crate) fn member_add_runs(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        role: MemberRole,
        tier: Option<Tier>,
        runs: &Runs<'_>,
        pass: &str,
    ) -> Result<Member, BoardError> {
        let spec = MemberSpec {
            name: name.to_owned(),
            role,
            harness: runs.harness.to_owned(),
            model: runs.model.map(str::to_owned),
            effort: runs.effort.map(str::to_owned),
            read: None,
            args: runs.args.to_vec(),
            tier,
            is_consensus_coordinator: false,
            in_consensus: false,
        };
        self.member_hire(caller, project, &spec, runs.model_name, pass, None)
    }

    /// Adds the member `spec` says, under its name there. Refused where its `(role, tier)` slot is
    /// full. `session`: the verified conversation it goes on in, which only a Counsel of an existing
    /// project may be given.
    pub fn member_hire(
        &self,
        caller: &Caller,
        project: &Project,
        spec: &MemberSpec,
        model_name: Option<&str>,
        pass: &str,
        session: Option<&ExternalSession>,
    ) -> Result<Member, BoardError> {
        if session.is_some() {
            Self::person_only(caller, "continue a session")?;
            if spec.role != MemberRole::Counsel {
                return refused("only a new Counsel may continue a session on this board");
            }
        }
        self.ledger.atomic(|| {
            let member = self.member_written(caller, project, &spec.name, spec, model_name, pass)?;
            if let Some(session) = session {
                self.bind_external_session(&member, session)?;
            }
            self.give_next_in_line(member.id)?;
            Ok(member)
        })
    }

    /// Adds `members`, all of them or none, each with its own of `passes` and `model_names`. One
    /// that takes tasks and has a blank name is given the first free one of its role: `w1`, `fe1`.
    /// Nothing that waits is given to them: that is the caller's to do, once, when its whole change
    /// is made ([`Board::dispatch_all_free_slots`]).
    pub fn members_hire(
        &self,
        caller: &Caller,
        project: &Project,
        members: &[MemberSpec],
        passes: &[String],
        model_names: &[Option<String>],
    ) -> Result<Vec<Member>, BoardError> {
        if passes.len() != members.len() || model_names.len() != members.len() {
            return refused("each team member is added with a pass of its own");
        }
        self.ledger.atomic(|| {
            // A former member's name too: adding one under it would bring that member back.
            let mut taken: HashSet<String> =
                self.ledger.all_members_in_project(project.id)?.into_iter().map(|member| member.name).collect();
            taken.extend(members.iter().map(|member| member.name.clone()));
            let mut added = Vec::with_capacity(members.len());
            for ((member, pass), model_name) in members.iter().zip(passes).zip(model_names) {
                let name = match name_stem(member.role) {
                    Some(stem) if member.name.trim().is_empty() => {
                        let free = (1..).map(|n| format!("{stem}{n}")).find(|name| !taken.contains(name));
                        free.unwrap_or_default()
                    }
                    _ => member.name.clone(),
                };
                added.push(self.member_written(caller, project, &name, member, model_name.as_deref(), pass)?);
                taken.insert(name);
            }
            Ok(added)
        })
    }

    /// Writes a new member down, `spec` under `name`. Nothing that waits is given to it.
    fn member_written(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        spec: &MemberSpec,
        model_name: Option<&str>,
        pass: &str,
    ) -> Result<Member, BoardError> {
        let Runs { harness, model, effort, model_name, args } = Runs::of_spec(spec, model_name);
        let (role, tier) = (spec.role, spec.tier);
        Self::person_only(caller, "add a team member")?;
        require_selectable_role(role)?;
        if !role.takes_tasks() && tier.is_some() {
            return refused(format!(
                "a {} has no work tier: tiers apply to roles that take tasks ({})",
                role.name(),
                MemberRole::taking_words()
            ));
        }
        let tier = role.takes_tasks().then(|| tier.unwrap_or_default());
        check_member_name(name)?;
        let roles = [role];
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
            roles: &roles,
        };
        self.ledger.atomic(|| {
            if self.ledger.member_by_name(project.id, name)?.is_some() {
                return refused(format!("a team member named {name} is already on this board"));
            }
            self.forbid_former_counsel_reuse(project.id, spec, name)?;
            if !spec.is_consensus_coordinator {
                self.require_free(project.id, None, role, tier)?;
            }
            let added = self.ledger.member_add(&member, self.now())?;
            if !spec.is_consensus_coordinator && !spec.in_consensus {
                return Ok(added);
            }
            self.consensus_place_set(added.id, spec.is_consensus_coordinator, spec.in_consensus)
        })
    }

    /// Takes a Counsel's private session into the Consensus Group, or out of it: the active round
    /// then goes on without the reply it owes. The Consensus Coordinator is refused: it asks the
    /// group and takes no part in it.
    pub fn member_consensus_set(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        in_consensus: bool,
    ) -> Result<Member, BoardError> {
        Self::person_only(caller, "change who takes part in the Consensus Group")?;
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if member.in_consensus && !in_consensus {
                self.consensus_member_leaves(&member)?;
            }
            self.consensus_place_set(member.id, member.is_consensus_coordinator, in_consensus)
        })
    }

    /// Gives a member its place in the Consensus Group, as the store's own rules allow.
    fn consensus_place_set(&self, id: i64, coordinator: bool, in_consensus: bool) -> Result<Member, BoardError> {
        self.ledger.member_set_consensus(id, coordinator, in_consensus).map_err(|err| match err {
            LedgerError::ConsensusMember(why) => BoardError::Refused(why.to_owned()),
            other => BoardError::Ledger(other),
        })?;
        self.ledger.member(id)?.ok_or_else(|| BoardError::NotFound("the team member is gone".to_owned()))
    }

    pub(super) fn bind_external_session(&self, member: &Member, session: &ExternalSession) -> Result<(), BoardError> {
        if !matches!(member.role, MemberRole::Chief | MemberRole::Counsel) {
            return refused("only Chief and Counsel may continue an existing session");
        }
        if member.harness != session.harness || session.session_id.is_empty() || session.history_boundary.is_none() {
            return refused("the session was not verified for this harness");
        }
        match self.ledger.external_session_set(member.id, session) {
            Err(LedgerError::SessionClaimed) => return refused("this session is already claimed by another member"),
            result => result?,
        }
        self.ledger.conversation_set(member.id, None, &session.harness, &session.session_id, session.created_at_ms)?;
        Ok(())
    }

    /// Refuses a departed Counsel's `name` to a member in any other place than it had: another role,
    /// or the Consensus Coordinator's for a Counsel's and the other way round.
    /// `Ledger::member_add` revives a departed member row by `(project_id, name)` with all it wrote,
    /// was told and took part in, and rewrites its `role` and marks: another role would expose that
    /// former Counsel's private messages to sibling Counsels, and a Coordinator's row is told what
    /// participants are not.
    fn forbid_former_counsel_reuse(&self, project_id: i64, spec: &MemberSpec, name: &str) -> Result<(), BoardError> {
        let former = self
            .ledger
            .all_members_in_project(project_id)?
            .into_iter()
            .find(|member| member.left && member.name == name && member.role.is_counsel());
        let Some(former) = former else {
            return Ok(());
        };
        let place = |role: MemberRole, coordinator| match role {
            _ if coordinator => "Consensus Coordinator",
            MemberRole::Counsel => "Counsel",
            role => role.name(),
        };
        let was = place(former.role, former.is_consensus_coordinator);
        let becomes = place(spec.role, spec.is_consensus_coordinator);
        if was != becomes {
            return refused(format!(
                "{name} belonged to a former {was} on this board and cannot be reused for a {becomes} seat; choose \
                 another name"
            ));
        }
        Ok(())
    }

    /// Members holding the effective role and tier in stable creation order.
    pub(super) fn holders(
        &self,
        project_id: i64,
        role: MemberRole,
        tier: Option<Tier>,
    ) -> Result<Vec<Member>, BoardError> {
        Ok(self.ledger.members(project_id)?.into_iter().filter(|member| member.holds(role, tier)).collect())
    }

    /// Refuses a slot that is already at capacity (`role.slot_cap()`), where the Consensus
    /// Coordinator takes no place of the Counsels'. `except`: the member itself.
    fn require_free(
        &self,
        project_id: i64,
        except: Option<i64>,
        role: MemberRole,
        tier: Option<Tier>,
    ) -> Result<(), BoardError> {
        let role = role.effective();
        let limit = role.slot_cap();
        let mut others = self.holders(project_id, role, tier)?;
        others.retain(|holder| Some(holder.id) != except && !holder.is_consensus_coordinator);
        if others.len() >= limit {
            return Err(slot_taken(role, tier, &others));
        }
        Ok(())
    }

    /// The person may remove one member once their active work is settled.
    pub fn member_remove(&self, caller: &Caller, project: &Project, name: &str) -> Result<Member, BoardError> {
        self.ledger.atomic(|| {
            let member = self.member_taken_off(caller, project, name)?;
            self.place_waiting(project.id)?;
            Ok(member)
        })
    }

    /// As [`Board::member_remove`], with what waits in line left there: that is the caller's to give,
    /// once, when its whole change is made ([`Board::dispatch_all_free_slots`]).
    pub fn member_taken_off(&self, caller: &Caller, project: &Project, name: &str) -> Result<Member, BoardError> {
        Self::person_only(caller, "take a team member off the team")?;
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if member.role == MemberRole::Chief {
                return refused("a project keeps its Chief: change what it runs on with cf4 team switch");
            }
            if let Some(task) = self.ledger.held_task_ids_of(member.id)?.first() {
                return refused(format!(
                    "{} holds {} still: a team member is taken off once what it holds is accepted",
                    member.name,
                    task_label(*task)
                ));
            }
            if member.role.is_counsel() {
                self.ledger.pending_messages_decline_from(member.id)?;
                self.consensus_member_leaves(&member)?;
            }
            self.ledger.member_leave(member.id, self.now())?;
            Ok(member)
        })
    }

    /// A timed rest for model availability or repeated harness errors.
    pub fn record_cooldown(&self, member_id: i64, until_ms: u64, reason: &str) -> Result<(), BoardError> {
        self.ledger.member_cooldown_set(member_id, until_ms, reason)?;
        Ok(())
    }

    /// Clears any active timed rest on `member_id` (e.g. on manual `cf4 team start`, a
    /// change, a Switch or a new session, `ARCH-21`), and gives each free slot of its project
    /// what waits in line: work held back while it rested goes now.
    pub fn clear_cooldown(&self, member_id: i64) -> Result<(), BoardError> {
        self.ledger.atomic(|| {
            self.ledger.member_cooldown_clear(member_id)?;
            self.give_next_in_line(member_id)
        })
    }

    /// The earliest moment (board clock, epoch ms) an active cooldown ends on a member of a
    /// project with work waiting in line, so the host wakes then and gives it: `None` when no
    /// resting member holds anything back (`A11-06`).
    pub fn next_cooldown_expiry(&self) -> Result<Option<u64>, BoardError> {
        Ok(self.ledger.cooldown_holding_work_until(self.now())?)
    }

    /// Gives each free slot what waits in line, in one project. Returns `true` when at least one
    /// waiting task was dispatched.
    pub fn give_project_in_line(&self, project_id: i64) -> Result<bool, BoardError> {
        self.ledger.atomic(|| {
            let lined = |board: &Self| -> Result<usize, BoardError> {
                Ok(board.ledger.tasks(project_id)?.iter().filter(|t| t.state == TaskState::Lined).count())
            };
            // Re-evaluate unread holds even when there was no other work in line
            // (a resume, a quota refusal, or a peer's cooldown ending).
            self.release_unstarted(project_id)?;
            let before = lined(self)?;
            if before == 0 {
                return Ok(false);
            }
            self.dispatch_waiting(project_id)?;
            Ok(lined(self)? < before)
        })
    }

    /// Gives each free slot what waits in line, in every project: a rest that ended lets the
    /// work it held back go (`A11-06`). Returns the projects where something was given.
    pub fn give_all_in_line(&self) -> Result<Vec<Project>, BoardError> {
        self.ledger.atomic(|| {
            let mut given = Vec::new();
            for project in self.ledger.projects()? {
                if self.give_project_in_line(project.id)? {
                    given.push(project);
                }
            }
            Ok(given)
        })
    }

    /// Returns the active cooldown on `member_id`, if any, as of the board clock (`TEAM-34`).
    pub fn active_cooldown(&self, member_id: i64) -> Result<Option<cf_ledger::MemberCooldown>, BoardError> {
        Ok(self.ledger.member_cooldown_active(member_id, self.now())?)
    }
}
