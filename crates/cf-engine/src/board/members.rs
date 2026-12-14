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

    /// Takes a member off the team: one that takes tasks or a free Lead, its backup with it; a
    /// backup alone; or a Counsel. Never the Chief. The person's alone.
    pub fn member_remove(&self, caller: &Caller, project: &Project, name: &str) -> Result<Member, BoardError> {
        Ok(self.member_remove_with(caller, project, name, None)?.member)
    }

    /// As [`Board::member_remove`]. Nothing is handed over on a fire (`LFG-02`): `handover_to`,
    /// from an old app or `--handover`, is refused for every role, and a member that holds work
    /// is not taken off while it holds it. One that takes tasks goes once what it holds is
    /// accepted; a Lead, or its backup, once neither holds active or queued work, owns an open
    /// task it gave, or has a question waiting on it. The person's alone.
    pub fn member_remove_with(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        handover_to: Option<&str>,
    ) -> Result<MemberRemoval, BoardError> {
        Self::person_only(caller, "take a team member off the team")?;
        if handover_to.is_some() {
            return refused(
                "handover on removal (--handover) is no longer supported: use Switch to change a Lead's model or \
                 harness, or Vacation to drain a Lead before firing it",
            );
        }
        self.ledger.atomic(|| {
            let member = self
                .ledger
                .member_by_name(project.id, name)?
                .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
            if member.role == MemberRole::Chief && member.backup_of.is_none() {
                return refused("a project keeps its Chief: change what it runs on with cf4 team switch");
            }
            let backup = match member.backup_of {
                Some(_) => None,
                None => self.ledger.backup_of(member.id)?,
            };
            if member.role == MemberRole::Lead {
                return self.remove_free_lead(project, member, backup);
            }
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

    /// Fires a Lead, its backup with it, or a Lead's backup alone, once neither holds active or
    /// queued work, owns an open task it gave, or has a question waiting on it (`LFG-02`); else
    /// refused, naming the first thing that blocks, with nothing changed. What it leaves is not
    /// work in hand: a task it wrote that waits in the backlog, and each message still unread
    /// that waits, are the Chief's (the person's, with no Chief), who is told so in one note. A
    /// message that waits for nobody is read where it is (`T-378`).
    fn remove_free_lead(
        &self,
        project: &Project,
        member: Member,
        backup: Option<Member>,
    ) -> Result<MemberRemoval, BoardError> {
        let leaving: Vec<&Member> = std::iter::once(&member).chain(backup.as_ref()).collect();
        let tasks = self.ledger.tasks(project.id)?;
        for who in &leaving {
            self.refuse_while_busy(who, &tasks)?;
        }
        let backlog: Vec<&Task> = tasks
            .iter()
            .filter(|task| task.state == TaskState::Backlog && leaving.iter().any(|who| task.given_by == Some(who.id)))
            .collect();
        let mut read_here = Vec::new();
        let mut waiting = Vec::new();
        for who in &leaving {
            for message in self.ledger.unread_for_member(who.id)? {
                if !self.board_note_waits(&message)?
                    || (message.kind == MessageKind::Question && !self.question_waits(&message)?)
                {
                    read_here.push(message.id);
                } else {
                    waiting.push(message);
                }
            }
        }
        waiting.sort_by_key(|message| message.id);

        let now = self.now();
        self.ledger.mark_read(&read_here, now)?;
        if !backlog.is_empty() || !waiting.is_empty() {
            self.leave_to_heir(project, &member, &backlog, &waiting)?;
        }
        for who in &leaving {
            self.ledger.switch_clear(who.id)?;
        }
        self.ledger.member_leave(member.id, now)?;
        self.dispatch_all_free_slots(project.id)?;
        Ok(MemberRemoval { member, handed_over_to: None, handed_over_tasks: 0, handed_over_messages: 0 })
    }

    /// Refuses a Lead's fire while `who`, the Lead or its backup, holds a task that is not
    /// finished, owns an open task it gave, or has a question waiting on it: the first of them.
    fn refuse_while_busy(&self, who: &Member, tasks: &[Task]) -> Result<(), BoardError> {
        let holds = tasks.iter().find(|task| {
            task.assignee == Some(who.id)
                && matches!(
                    task.state,
                    TaskState::Queued
                        | TaskState::Working
                        | TaskState::Waiting
                        | TaskState::Lined
                        | TaskState::Reopened
                        | TaskState::Done
                )
        });
        if let Some(task) = holds {
            return refused(format!(
                "{} holds {} still: a Lead is fired once it holds no active or queued work",
                who.name,
                task_label(task.id)
            ));
        }
        let owns = tasks.iter().find(|task| {
            task.given_by == Some(who.id)
                && !matches!(
                    task.state,
                    TaskState::Finished | TaskState::Checked | TaskState::Cancelled | TaskState::Backlog
                )
        });
        if let Some(task) = owns {
            return refused(format!(
                "{} owns {} still: a Lead is fired once its delegated tasks are finished or cancelled",
                who.name,
                task_label(task.id)
            ));
        }
        for question in self.ledger.unanswered_questions_to(who.id)? {
            if self.question_waits(&question)? {
                return refused(format!(
                    "{} has unanswered question {}: answer it before firing",
                    who.name,
                    message_label(question.id)
                ));
            }
        }
        Ok(())
    }

    /// Gives what a fired Lead leaves, its backlog tasks and waiting messages, to its heir: the
    /// Chief, else (a project with no Chief) the person; and tells the heir so in one note.
    fn leave_to_heir(
        &self,
        project: &Project,
        member: &Member,
        backlog: &[&Task],
        waiting: &[cf_ledger::Message],
    ) -> Result<(), BoardError> {
        let heir = self.ledger.chief(project.id)?.map(|chief| chief.id);
        let mut task_lines = Vec::with_capacity(backlog.len());
        for task in backlog {
            self.ledger.task_set_given_by(task.id, heir)?;
            task_lines.push(format!("{} ({}): {}", task_label(task.id), state_word(task.state), task.title));
        }
        let ids: Vec<i64> = waiting.iter().map(|message| message.id).collect();
        self.ledger.messages_transfer_to(&ids, heir)?;
        let mut message_lines = Vec::with_capacity(waiting.len());
        for message in waiting {
            let from = self.party_name(message.from)?;
            let first = message.body.lines().next().unwrap_or("").trim();
            message_lines.push(format!(
                "{} ({} from {from}): {first}",
                message_label(message.id),
                kind_word(message.kind)
            ));
        }
        let body = text::coordinator_removal_handover(member.role, &member.name, &[], &task_lines, &message_lines);
        self.send(
            &NewMessage {
                project_id: project.id,
                to: heir.map_or(Party::Person, Party::Member),
                from: Party::Board,
                task_id: None,
                kind: MessageKind::Handover,
                body: &body,
                reply_to: None,
            },
            self.now(),
        )?;
        Ok(())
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
                        format!("{name} is Counsel (private advisor; the project stays read-only): own hands is only for the Chief")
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
