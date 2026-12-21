use super::{member_name_is_plain, refused, require_selectable_role, slot_taken, Board, BoardError, Caller, Runs};
use cf_ledger::{Member, NewMember, Project};
use cf_proto::board::{task_label, BOARD, PERSON};
use cf_proto::{MemberRole, TaskState, Tier};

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
        self.member_change_runs_named(caller, project, name, None, runs)
    }

    /// As [`Board::member_change_runs`], optionally renaming the member atomically in the same
    /// transaction when `new_name` differs from `name`.
    pub fn member_change_runs_named(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        new_name: Option<&str>,
        runs: &Runs<'_>,
    ) -> Result<Member, BoardError> {
        Self::person_only(caller, "change a team member")?;
        let trimmed_rename = new_name.map(str::trim).filter(|candidate| !candidate.is_empty());
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if let Some(next) = trimmed_rename.filter(|next| *next != member.name) {
                if !member_name_is_plain(next) {
                    return refused(
                        "a team member's name is lowercase letters, digits and hyphens, up to 32 characters, \
                         not starting with a hyphen, and not person or board",
                    );
                }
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

    /// As [`Board::member_add_tiered`], with the model's effort and listed name. Refused where the
    /// `(role, tier)` slot is full.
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
        let Runs { harness, model, effort, model_name, args } = *runs;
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
        if !member_name_is_plain(name) {
            return refused(format!(
                "a team member's name is lowercase letters, digits and dashes, and not {PERSON:?} or \
                 {BOARD:?}: {name:?}"
            ));
        }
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
            self.forbid_former_counsel_reuse(project.id, name, role)?;
            self.require_free(project.id, None, role, tier)?;
            let member = self.ledger.member_add(&member, self.now())?;
            self.give_next_in_line(member.id)?;
            Ok(member)
        })
    }

    /// An existing project can only hire a Counsel onto an external conversation.
    #[allow(clippy::too_many_arguments)]
    pub fn member_add_with_session(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        role: MemberRole,
        tier: Option<Tier>,
        runs: &Runs<'_>,
        pass: &str,
        session: &cf_ledger::ExternalSession,
    ) -> Result<Member, BoardError> {
        Self::person_only(caller, "continue a session")?;
        if role != MemberRole::Counsel {
            return refused("only a new Counsel may continue a session on this board");
        }
        self.ledger.atomic(|| {
            let member = self.member_add_runs(caller, project, name, role, tier, runs, pass)?;
            self.bind_external_session(&member, session)?;
            Ok(member)
        })
    }

    pub(super) fn bind_external_session(
        &self,
        member: &Member,
        session: &cf_ledger::ExternalSession,
    ) -> Result<(), BoardError> {
        if !matches!(member.role, MemberRole::Chief | MemberRole::Counsel) {
            return refused("only Chief and Counsel may continue an existing session");
        }
        if member.harness != session.harness || session.session_id.is_empty() || session.history_boundary.is_none() {
            return refused("the session was not verified for this harness");
        }
        match self.ledger.external_session_set(member.id, session) {
            Err(cf_ledger::LedgerError::SessionClaimed) => {
                return refused("this session is already claimed by another member")
            }
            result => result?,
        }
        self.ledger.conversation_set(member.id, None, &session.harness, &session.session_id, session.created_at_ms)?;
        Ok(())
    }

    /// Refuses reusing a departed Counsel's name for any non-Counsel seat.
    /// `Ledger::member_add` revives a departed member row by `(project_id, name)` and rewrites its
    /// `role`, which would expose that former Counsel's private messages to sibling Counsels.
    fn forbid_former_counsel_reuse(&self, project_id: i64, name: &str, new_role: MemberRole) -> Result<(), BoardError> {
        if new_role.is_counsel() {
            return Ok(());
        }
        let former_counsel = self
            .ledger
            .all_members_in_project(project_id)?
            .into_iter()
            .any(|m| m.left && m.name == name && m.role.is_counsel());
        if former_counsel {
            return refused(format!(
                "{name} belonged to a former Counsel on this board and cannot be reused for a {} seat; choose another name",
                new_role.name()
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

    /// Refuses a slot that is already at capacity (`role.slot_cap()`). `except`: the member itself.
    fn require_free(
        &self,
        project_id: i64,
        except: Option<i64>,
        role: MemberRole,
        tier: Option<Tier>,
    ) -> Result<(), BoardError> {
        let role = role.effective();
        let limit = role.slot_cap();
        let others: Vec<Member> =
            self.holders(project_id, role, tier)?.into_iter().filter(|holder| Some(holder.id) != except).collect();
        if others.len() >= limit {
            return Err(slot_taken(role, tier, &others));
        }
        Ok(())
    }

    /// The person may remove one member once their active work is settled.
    pub fn member_remove(&self, caller: &Caller, project: &Project, name: &str) -> Result<Member, BoardError> {
        Self::person_only(caller, "take a team member off the team")?;
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if member.role == MemberRole::Chief {
                return refused("a project keeps its Chief: change what it runs on with cf4 team switch");
            }
            if let Some(task) = self.ledger.tasks(project.id)?.into_iter().find(|task| {
                task.assignee == Some(member.id)
                    && matches!(
                        task.state,
                        TaskState::Queued
                            | TaskState::Working
                            | TaskState::Waiting
                            | TaskState::Lined
                            | TaskState::Done
                    )
            }) {
                return refused(format!(
                    "{} holds {} still: a team member is taken off once what it holds is accepted",
                    member.name,
                    task_label(task.id)
                ));
            }
            if member.role.is_counsel() {
                self.ledger.pending_messages_decline_from(member.id)?;
            }
            self.ledger.member_leave(member.id, self.now())?;
            self.place_waiting(project.id)?;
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
