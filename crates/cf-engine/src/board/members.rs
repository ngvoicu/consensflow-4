use cf_ledger::{Member, NewMember, NewMessage, Party, Project, Task};
use cf_proto::board::{message_label, task_label, BOARD, PERSON};
use cf_proto::{MemberRole, MessageKind, TaskState, Tier};

use super::{
    image_designer_runs, kind_word, member_name_is_plain, refused, slot_taken, state_word, Board, BoardError, Caller,
    MemberRemoval, Runs,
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
        Self::person_only(caller, "switch a Chief, lead, or Counsel")?;
        let member = self
            .ledger
            .member_by_name(project.id, name)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
        if !member.standing() {
            return Err(BoardError::Refused(format!(
                "only the Chief, a lead, or Counsel is switched; {name} is not a standing seat: change what it runs on in Project settings \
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
            self.require_free(project.id, Some(member.id), member.role, Some(tier))?;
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
        self.member_add_runs_with_hands(caller, project, name, role, tier, runs, pass, false)
    }

    /// Adds a member holding its single `role` (and `tier` when it takes tiered tasks),
    /// writing `own_hands` atomically on row insert with no extra board note (`A2-03`, `A2-12`).
    /// Refused where another member already holds that `(role, tier)` slot.
    #[allow(clippy::too_many_arguments)]
    pub fn member_add_runs_with_hands(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        role: MemberRole,
        tier: Option<Tier>,
        runs: &Runs<'_>,
        pass: &str,
        own_hands: bool,
    ) -> Result<Member, BoardError> {
        let Runs { harness, model, effort, model_name, args } = *runs;
        Self::person_only(caller, "add a team member")?;
        if own_hands && !role.has_own_hands() {
            return refused(format!("only the Chief has \"do with your own hands\"; {name} is a {}", role.name()));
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
            backup_of: None,
            own_hands,
        };
        self.ledger.atomic(|| {
            if self.ledger.member_by_name(project.id, name)?.is_some() {
                return refused(format!("a team member named {name} is already on this board"));
            }
            self.require_free(project.id, None, role, tier)?;
            let member = self.ledger.member_add(&member, self.now())?;
            self.give_next_in_line(member.id)?;
            Ok(member)
        })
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

    /// Refuses a slot that is already at capacity (`role.slot_cap()`). `except`: the member itself.
    fn require_free(
        &self,
        project_id: i64,
        except: Option<i64>,
        role: MemberRole,
        tier: Option<Tier>,
    ) -> Result<(), BoardError> {
        let at = role.has_tier().then(|| tier.unwrap_or_default());
        let limit = role.slot_cap();
        let others: Vec<Member> =
            self.holders(project_id, role, at)?.into_iter().filter(|holder| Some(holder.id) != except).collect();
        if others.len() >= limit {
            return Err(slot_taken(role, at, &others));
        }
        Ok(())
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
            if !member.role.allows_backup() {
                return refused(format!(
                    "a {} has no backup: only leads and tiered team members can have a backup",
                    member.role.name(),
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
            own_hands: false,
        };
        Ok(self.ledger.member_add(&new, self.now())?)
    }

    /// Takes a member off the team (a taking member with its backup, a backup alone, or an idle
    /// coordinator when another active coordinator remains). For removing a coordinator with open
    /// work or pending messages, use [`Board::member_remove_with`]. The person's alone.
    pub fn member_remove(&self, caller: &Caller, project: &Project, name: &str) -> Result<Member, BoardError> {
        Ok(self.member_remove_with(caller, project, name, None)?.member)
    }

    /// Takes a member off the team, with explicit atomic handover (`handover_to`) when removing
    /// a Chief or a lead that holds open/reopened features, owns open tasks, or has unread
    /// messages or unanswered questions (`LEAD-15`). Refused if it would leave the project with
    /// zero active coordinators or strand open work/messages. The person's alone.
    pub fn member_remove_with(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        handover_to: Option<&str>,
    ) -> Result<MemberRemoval, BoardError> {
        Self::person_only(caller, "take a team member off the team")?;
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if member.role == MemberRole::Chief && member.backup_of.is_none() {
                return refused("a project keeps its Chief: change what it runs on with cf4 team switch");
            }
            if member.standing() && member.role == MemberRole::Lead {
                return self.remove_lead_as_one(project, member, handover_to);
            }
            if handover_to.is_some() {
                return refused("handover (--handover) applies only when removing a lead");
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
            if member.role.is_counsel() {
                self.ledger.pending_messages_decline_from(member.id)?;
            }
            self.ledger.member_leave(member.id, self.now())?;
            self.place_waiting(project.id)?;
            Ok(MemberRemoval { member, handed_over_to: None, handed_over_tasks: 0, handed_over_messages: 0 })
        })
    }

    fn remove_lead_as_one(
        &self,
        project: &Project,
        member: Member,
        handover_to: Option<&str>,
    ) -> Result<MemberRemoval, BoardError> {
        let mut features = self.ledger.open_tasks_of(member.id)?;
        features.extend(self.ledger.reopened_of(member.id)?);
        features.extend(self.ledger.lined_for(member.id)?);
        features.sort_by_key(|task| task.id);
        features.dedup_by_key(|task| task.id);

        let all_tasks = self.ledger.tasks(project.id)?;
        let delegated: Vec<Task> = all_tasks
            .into_iter()
            .filter(|task| {
                task.given_by == Some(member.id)
                    && task.assignee != Some(member.id)
                    && !matches!(task.state, TaskState::Finished | TaskState::Checked | TaskState::Cancelled)
            })
            .collect();

        // Collect all unread inbox messages PLUS any unanswered questions addressed to this lead
        // (even if already read) so no inbox item or worker question is ever stranded. A
        // feature's own instructions are not moved: they travel with the feature, which is given
        // afresh, with its brief and the latest note that sent it back.
        let feature_ids: std::collections::HashSet<i64> = features.iter().map(|task| task.id).collect();
        let is_feature_instruction = |m: &cf_ledger::Message| {
            m.kind == MessageKind::Task && m.task_id.is_some_and(|id| feature_ids.contains(&id))
        };
        // A question about a task finished, checked, cancelled or deleted waits for nobody, read
        // or not: it is not handed over, nor brought back unread; one still unread is read here,
        // with the instructions (`T-378`).
        let mut read_here = Vec::new();
        let mut pending_msgs = Vec::new();
        for message in self.ledger.unread_for_member(member.id)? {
            if is_feature_instruction(&message)
                || !self.board_note_waits(&message)?
                || (message.kind == MessageKind::Question && !self.question_waits(&message)?)
            {
                read_here.push(message.id);
            } else {
                pending_msgs.push(message);
            }
        }
        let mut seen_msg_ids: std::collections::HashSet<i64> = pending_msgs.iter().map(|m| m.id).collect();
        for question in self.ledger.unanswered_questions_to(member.id)? {
            if self.question_waits(&question)? && seen_msg_ids.insert(question.id) {
                pending_msgs.push(question);
            }
        }
        pending_msgs.sort_by_key(|m| m.id);

        let target_lead = match handover_to.map(str::trim).filter(|s| !s.is_empty()) {
            Some(target_name) => {
                let to = self
                    .ledger
                    .member_by_name(project.id, target_name)?
                    .ok_or_else(|| BoardError::NotFound(format!("no team member is named {target_name}")))?;
                if to.id == member.id {
                    return refused(format!("cannot hand {}'s work over to itself", member.name));
                }
                if to.role == MemberRole::Chief && to.backup_of.is_none() {
                    return refused("the Chief holds no feature. Leave --handover out and the Chief inherits the rest");
                }
                if !to.standing() || to.role != MemberRole::Lead {
                    return refused(format!("{} is not a lead: leave --handover out or name another lead", to.name));
                }
                Some(to)
            }
            None => None,
        };

        let now = self.now();
        self.ledger.mark_read(&read_here, now)?;
        let has_work = !features.is_empty() || !delegated.is_empty() || !pending_msgs.is_empty();
        let removal = if !has_work {
            MemberRemoval { member, handed_over_to: None, handed_over_tasks: 0, handed_over_messages: 0 }
        } else {
            let (heir, feature_lines) = match target_lead {
                Some(to) => {
                    let lines = self.features_handed_to(&features, &to)?;
                    (Some(to), lines)
                }
                None => {
                    let lines = self.features_put_back(project, &member, &features)?;
                    (self.ledger.chief(project.id)?, lines)
                }
            };
            self.hand_over_to(project, member, heir, &feature_lines, &delegated, &pending_msgs)?
        };

        self.ledger.switch_clear(removal.member.id)?;
        self.ledger.member_leave(removal.member.id, now)?;
        self.dispatch_all_free_slots(project.id)?;
        Ok(removal)
    }

    /// A removed lead's features, each given to lead `to` (`--handover`): one under way waits in
    /// `to`'s line while `to` holds a feature, and is given from there; any other is given to
    /// `to` now, with its brief and the latest note that sent it back (`T-125 F-06`).
    fn features_handed_to(&self, features: &[Task], to: &Member) -> Result<Vec<String>, BoardError> {
        let now = self.now();
        let mut lines = Vec::with_capacity(features.len());
        for task in features {
            let is_active = matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting);
            let to_busy = self.ledger.open_task_of(to.id)?.is_some();
            self.ledger.task_set_assignee(task.id, Some(to.id), now)?;
            if is_active && to_busy {
                self.ledger.task_line_up(task.id, now)?;
                lines.push(format!("{} (queued for @{}): {}", task_label(task.id), to.name, task.title));
                continue;
            }
            if task.state != TaskState::Lined {
                // Reset a waiting feature to `Queued` so the incoming lead's inbox read transitions
                // it into `Working` instead of leaving it stranded in `Waiting` (`T-134 F-05`).
                if task.state == TaskState::Waiting {
                    self.ledger.task_set_state(task.id, TaskState::Queued, now)?;
                }
                self.send(
                    &NewMessage {
                        project_id: task.project_id,
                        to: Party::Member(to.id),
                        from: task.given_by.map_or(Party::Person, Party::Member),
                        task_id: Some(task.id),
                        kind: MessageKind::Task,
                        body: &self.given_body(task)?,
                        reply_to: None,
                    },
                    now,
                )?;
            }
            lines.push(format!("{} ({}): {}", task_label(task.id), state_word(task.state), task.title));
        }
        Ok(lines)
    }

    /// A removed lead's features, with no lead named to take them: back at the head of the lead
    /// line, oldest first, while another lead stands; else back in the backlog. Whoever is given
    /// one next is given its brief and the latest note that sent it back (`T-125 F-06`).
    fn features_put_back(
        &self,
        project: &Project,
        member: &Member,
        features: &[Task],
    ) -> Result<Vec<String>, BoardError> {
        let now = self.now();
        let has_other_lead = self
            .ledger
            .members(project.id)?
            .into_iter()
            .any(|m| m.standing() && m.role == MemberRole::Lead && m.id != member.id);
        // Re-insert in reverse order so the oldest feature sits at the head of the Lead line.
        for task in features.iter().rev() {
            self.ledger.task_set_assignee(task.id, None, now)?;
            self.ledger.task_set_check(task.id, None, now)?;
            // Put back to be given again, a feature of its own: part of no other lead's, as one
            // given to a lead is.
            if task.parent_feature_id.is_some() {
                self.ledger.task_set_parent_feature(task.id, None)?;
            }
            if has_other_lead {
                self.ledger.task_set_route(
                    task.id,
                    Some(cf_ledger::Route { role: MemberRole::Lead, tier: None, asked: None }),
                )?;
                self.ledger.task_line_up_head(task.id, now)?;
            } else {
                self.ledger.task_set_route(task.id, None)?;
                self.ledger.task_set_state(task.id, TaskState::Backlog, now)?;
            }
        }
        let dest = if has_other_lead { "returned to head of lead queue" } else { "moved to backlog" };
        Ok(features.iter().map(|task| format!("{} ({dest}): {}", task_label(task.id), task.title)).collect())
    }

    /// Hands a removed lead's delegated tasks, pending messages and unanswered questions to its
    /// heir: a lead (`--handover`), else the Chief, else (a project with no Chief) the person,
    /// and tells the heir what it now holds in one hand-over.
    fn hand_over_to(
        &self,
        project: &Project,
        member: Member,
        heir: Option<Member>,
        feature_lines: &[String],
        delegated: &[Task],
        pending_msgs: &[cf_ledger::Message],
    ) -> Result<MemberRemoval, BoardError> {
        let heir_id = heir.as_ref().map(|heir| heir.id);
        let mut delegated_lines = Vec::with_capacity(delegated.len());
        for task in delegated {
            self.ledger.task_set_given_by(task.id, heir_id)?;
            let holder = match task.assignee {
                Some(id) => format!("@{}", self.party_name(Party::Member(id))?),
                None => "unassigned".to_owned(),
            };
            delegated_lines.push(format!(
                "{} ({}, {holder}): {}",
                task_label(task.id),
                state_word(task.state),
                task.title
            ));
        }
        let pending_ids: Vec<i64> = pending_msgs.iter().map(|m| m.id).collect();
        self.ledger.messages_transfer_to(&pending_ids, heir_id)?;
        let mut msg_lines = Vec::with_capacity(pending_msgs.len());
        for msg in pending_msgs {
            let from = self.party_name(msg.from)?;
            let first = msg.body.lines().next().unwrap_or("").trim();
            msg_lines.push(format!("{} ({} from {from}): {first}", message_label(msg.id), kind_word(msg.kind)));
        }
        let body =
            text::coordinator_removal_handover(member.role, &member.name, feature_lines, &delegated_lines, &msg_lines);
        self.send(
            &NewMessage {
                project_id: project.id,
                to: heir_id.map_or(Party::Person, Party::Member),
                from: Party::Board,
                task_id: None,
                kind: MessageKind::Handover,
                body: &body,
                reply_to: None,
            },
            self.now(),
        )?;
        Ok(MemberRemoval {
            member,
            handed_over_to: heir,
            handed_over_tasks: feature_lines.len() + delegated.len(),
            handed_over_messages: pending_msgs.len(),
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
            if !member.role.has_own_hands() || member.backup_of.is_some() {
                return refused(match member.role {
                    MemberRole::Lead => "a lead plans and gives tasks out: own hands is the Chief's".to_owned(),
                    MemberRole::Counsel => {
                        format!("{name} is Counsel (read-only advisor): own hands is only for the Chief")
                    }
                    _ => format!("{name} is a worker: own hands is only for the Chief"),
                });
            }
            if member.own_hands == on {
                return Ok(member);
            }
            self.ledger.member_set_own_hands(member.id, on)?;
            member.own_hands = on;
            let specs = project.effective_specs(&self.ledger.app_specs()?);
            self.send(
                &NewMessage {
                    project_id: project.id,
                    to: Party::Member(member.id),
                    from: Party::Board,
                    task_id: None,
                    kind: MessageKind::Note,
                    body: &text::own_hands_note(on, specs.on.then_some(specs.folder.as_str())),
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

    /// Clears any active quota cooldown on `member_id` (e.g. on manual `cf4 team start`, a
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

    /// Gives each free slot what waits in line, in every project: a rest that ended lets the
    /// work it held back go (`A11-06`). Returns the projects where something was given.
    pub fn give_all_in_line(&self) -> Result<Vec<Project>, BoardError> {
        self.ledger.atomic(|| {
            let mut given = Vec::new();
            for project in self.ledger.projects()? {
                let lined = |board: &Self| -> Result<usize, BoardError> {
                    Ok(board.ledger.tasks(project.id)?.iter().filter(|t| t.state == TaskState::Lined).count())
                };
                let before = lined(self)?;
                if before == 0 {
                    continue;
                }
                self.dispatch_all_free_slots(project.id)?;
                if lined(self)? < before {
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
