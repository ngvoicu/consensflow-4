use cf_ledger::{Member, NewMessage, Party, Project, Route, Task};
use cf_proto::board::task_label;
use cf_proto::{MemberRole, MessageKind, TaskState, Tier};

use super::{refused, state_word, Board, BoardError, Caller};
use crate::text;

impl Board {
    // Tasks

    pub fn task_new(&self, caller: &Caller, project: &Project, title: &str, brief: &str) -> Result<Task, BoardError> {
        self.task_new_with_needs(caller, project, title, brief, &[])
    }

    /// Creates a backlog task, linking `parent_feature_id` when created by a Lead and attaching
    /// validated DAG prerequisites `needs` (`ARCH-21`).
    pub fn task_new_with_needs(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        needs: &[i64],
    ) -> Result<Task, BoardError> {
        self.lead(caller, project, "write a task")?;
        if title.trim().is_empty() {
            return refused("a task needs a title");
        }
        // Who gave it (and any active Lead feature provenance) is written down with it.
        self.ledger.atomic(|| {
            let task = self.ledger.task_add(project.id, title.trim(), brief.trim(), self.now())?;
            if let Caller::Member(member) = caller {
                self.ledger.task_set_given_by(task.id, Some(member.id))?;
                if member.role == MemberRole::Lead {
                    let parent = self.lead_active_feature(member)?;
                    if parent.is_some() {
                        self.ledger.task_set_parent_feature(task.id, parent)?;
                    }
                }
            }
            if !needs.is_empty() {
                self.attach_dependencies(project, task.id, needs)?;
            }
            self.reread(task.id)
        })
    }

    /// Resolves a Lead's current open feature (or sole reopened feature) for `parent_feature_id`
    /// provenance on subtasks created by that Lead (`ARCH-21`).
    fn lead_active_feature(&self, lead: &Member) -> Result<Option<i64>, BoardError> {
        if let Some(open) = self.ledger.open_task_of(lead.id)? {
            return Ok(Some(open.id));
        }
        let reopened = self.ledger.reopened_of(lead.id)?;
        Ok((reopened.len() == 1).then(|| reopened[0].id))
    }

    /// Adds DAG dependencies to an existing task after checking project membership and cycles (`ARCH-21`).
    pub fn task_add_dependencies(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        needs: &[i64],
    ) -> Result<Task, BoardError> {
        self.lead(caller, project, "add task dependencies")?;
        self.ledger.atomic(|| {
            let task = self.task_in(project, task_id)?;
            self.attach_dependencies(project, task.id, needs)?;
            self.reread(task.id)
        })
    }

    /// Validates prerequisite IDs (same project, not cancelled, no cycle) and persists them.
    /// Returns `true` when at least one prerequisite is not yet Finished/Checked.
    fn attach_dependencies(&self, project: &Project, task_id: i64, needs: &[i64]) -> Result<bool, BoardError> {
        let mut unique = Vec::with_capacity(needs.len());
        for &need_id in needs {
            if unique.contains(&need_id) {
                continue;
            }
            if need_id == task_id {
                return refused(format!("{} cannot depend on itself", task_label(task_id)));
            }
            let dep = self.task_in(project, need_id)?;
            if dep.state == TaskState::Cancelled {
                return refused(format!(
                    "{} is cancelled and cannot be a prerequisite for {}",
                    task_label(need_id),
                    task_label(task_id)
                ));
            }
            if self.depends_on(need_id, task_id)? {
                return refused(format!(
                    "dependency cycle: {} already depends on {}",
                    task_label(need_id),
                    task_label(task_id)
                ));
            }
            unique.push(need_id);
        }
        if !unique.is_empty() {
            self.ledger.task_dependencies_add(task_id, &unique)?;
        }
        Ok(!self.ledger.task_dependencies_unfinished(task_id)?.is_empty())
    }

    /// DFS reachability check: whether `start` transitively depends on `target`.
    fn depends_on(&self, start: i64, target: i64) -> Result<bool, BoardError> {
        let mut stack = vec![start];
        let mut seen = std::collections::HashSet::new();
        while let Some(node) = stack.pop() {
            if !seen.insert(node) {
                continue;
            }
            for next in self.ledger.task_dependencies_of(node)? {
                if next == target {
                    return Ok(true);
                }
                stack.push(next);
            }
        }
        Ok(false)
    }

    /// A task written and given to a worker in one change, with its brief in the worker's
    /// inbox: kept whole, or not at all.
    pub fn task_new_given(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        member: &str,
    ) -> Result<Task, BoardError> {
        self.task_new_given_as(caller, project, title, brief, member, None, &[])
    }

    /// A task written and given to a named member, optionally naming a specific role on a
    /// multi-role member (`--to <name> --role <role>`) and optional prerequisite tasks (`--needs`,
    /// `ARCH-21`). If any prerequisite is unfinished, the task waits in `Lined` until unblocked.
    #[allow(clippy::too_many_arguments, reason = "task creation parameters for named assignment with role & deps")]
    pub fn task_new_given_as(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        member: &str,
        role: Option<MemberRole>,
        needs: &[i64],
    ) -> Result<Task, BoardError> {
        self.ledger.atomic(|| {
            let giver = match caller {
                Caller::Member(member) => Some(member.id),
                Caller::Person => None,
            };
            let target = self.ledger.member_by_name(project.id, member)?;
            let to = target.as_ref().map(|to| to.id);
            if let (Some(target_member), Some(wanted_role)) = (&target, role) {
                if target_member.role != wanted_role {
                    return refused(format!("{} does not hold the {} role", target_member.name, wanted_role.word()));
                }
            }
            let same = self.ledger.tasks(project.id)?.into_iter().find(|task| {
                task.title == title.trim()
                    && task.brief == brief.trim()
                    && task.given_by == giver
                    && to.is_some()
                    && (task.assignee == to || task.first_given_to == to)
                    && !matches!(
                        task.state,
                        TaskState::Backlog | TaskState::Finished | TaskState::Checked | TaskState::Cancelled
                    )
            });
            if let Some(same) = same {
                let holder = self.party_name(Party::Member(same.assignee.unwrap_or_default()))?;
                let state = match same.state {
                    TaskState::Lined => format!("it waits in line for {holder}"),
                    TaskState::Queued => format!("{holder} has not read it yet"),
                    TaskState::Done => format!("{holder} reported it done"),
                    _ => format!("{holder} holds it"),
                };
                let moved = if holder == member { String::new() } else { format!(", given to {holder} since") };
                return refused(format!(
                    "{} is this task, from you, with this title and brief{moved} ({state}). Nothing new was made",
                    task_label(same.id)
                ));
            }
            let task = self.task_new_with_needs(caller, project, title, brief, needs)?;
            self.step("a task written, not yet given");
            let (task, member) = self.may_assign(caller, project, task.id, member)?;
            if let Some(wanted_role) = role {
                self.ledger.task_set_named_role(task.id, Some(wanted_role))?;
            }
            let blocked = !self.ledger.task_dependencies_unfinished(task.id)?.is_empty();
            if blocked {
                let now = self.now();
                self.ledger.task_set_assignee(task.id, Some(member.id), now)?;
                self.ledger.task_line_up(task.id, now)?;
                return self.reread(task.id);
            }
            let task = self.reread(task.id)?;
            self.assigned(caller, &task, &member)
        })
    }

    /// A task written to continue an earlier task's archived worker session (`--after <T-n>`, `A2-04`).
    /// Validates `after_task_id` is in this project, not cancelled, and assigned to an active taking
    /// member matching any requested `role`; auto-serializes via `needs` (adding `after_task_id` plus
    /// any unfinished task already continuing from it) and dispatches through the unified slot scheduler.
    #[allow(clippy::too_many_arguments, reason = "follow-up task creation parameters")]
    pub fn task_new_after(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        after_task_id: i64,
        role: Option<MemberRole>,
        needs: &[i64],
    ) -> Result<Task, BoardError> {
        self.lead(caller, project, "give out a task")?;
        self.ledger.atomic(|| {
            let prev = self.task_in(project, after_task_id)?;
            let prev_label = task_label(prev.id);
            if prev.state == TaskState::Cancelled {
                return refused(format!(
                    "{prev_label} was cancelled; start a fresh task instead of --after {prev_label}"
                ));
            }
            let Some(assignee_id) = prev.assignee else {
                return refused(format!(
                    "{prev_label} has no team member assigned; --after requires a task assigned to a taking member"
                ));
            };
            let member = self
                .ledger
                .member(assignee_id)?
                .ok_or_else(|| BoardError::NotFound(format!("the team member for {prev_label} is gone")))?;
            if member.left {
                return refused(format!(
                    "{} (from {prev_label}) is no longer on this team; start a fresh task instead",
                    member.name
                ));
            }
            if member.role.coordinates() {
                return refused(format!(
                    "{prev_label} belongs to {}, a {}; --after continues a task-taking member's session",
                    member.name,
                    member.role.name()
                ));
            }
            if let Some(wanted) = role {
                if member.role != wanted {
                    return refused(format!(
                        "{} (from {prev_label}) is a {}, not a {}",
                        member.name,
                        member.role.name(),
                        wanted.name()
                    ));
                }
            }
            let mut all_needs: Vec<i64> = needs.to_vec();
            if !all_needs.contains(&prev.id) {
                all_needs.push(prev.id);
            }
            for earlier_followup in self.ledger.tasks_continuing_from(project.id, prev.id)? {
                if !all_needs.contains(&earlier_followup.id) {
                    all_needs.push(earlier_followup.id);
                }
            }
            let task = self.task_new_given_as(caller, project, title, brief, &member.name, role, &all_needs)?;
            self.ledger.task_set_continue_from(task.id, Some(prev.id))?;
            self.reread(task.id)
        })
    }

    /// A task written and given by role and tier, in one change.
    pub fn task_new_routed(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        role: MemberRole,
        asked: Tier,
    ) -> Result<Task, BoardError> {
        self.task_new_routed_with_needs(caller, project, title, brief, role, asked, &[])
    }

    /// A task written and given by role and tier with optional prerequisite tasks (`--needs`, `ARCH-21`).
    #[allow(clippy::too_many_arguments, reason = "routed task creation parameters with optional dependencies")]
    pub fn task_new_routed_with_needs(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        role: MemberRole,
        asked: Tier,
        needs: &[i64],
    ) -> Result<Task, BoardError> {
        self.lead(caller, project, "give out a task")?;
        if role == MemberRole::Designer {
            return refused("an image designer's task has no tier: give it with --role designer alone");
        }
        if !role.takes_tasks() {
            return refused(format!(
                "a task is given by role and tier to a member that takes tasks ({}); a {} is given its work by name",
                MemberRole::taking_words(),
                role.word()
            ));
        }
        self.ledger.atomic(|| {
            let route = self.route_for(project.id, role, asked)?;
            let giver = match caller {
                Caller::Member(member) => Some(member.id),
                Caller::Person => None,
            };
            let same = self.ledger.tasks(project.id)?.into_iter().find(|task| {
                task.title == title.trim()
                    && task.brief == brief.trim()
                    && task.given_by == giver
                    && task.route.is_some_and(|was| was.role == role && was.asked.unwrap_or(was.tier) == asked)
                    && !matches!(
                        task.state,
                        TaskState::Backlog | TaskState::Finished | TaskState::Checked | TaskState::Cancelled
                    )
            });
            if let Some((same, was)) = same.and_then(|same| same.route.map(|was| (same, was))) {
                let state = match (same.state, same.assignee) {
                    (TaskState::Lined, None) => format!("it waits in line for the {}", Self::route_words(&was)),
                    (_, Some(holder)) => format!("{} has it", self.party_name(Party::Member(holder))?),
                    (_, None) => "it is given".to_owned(),
                };
                return refused(format!(
                    "{} is this task, from you, with this title and brief, for the {} ({state}). Nothing new was made",
                    task_label(same.id),
                    Self::route_words(&was)
                ));
            }
            let task = self.task_new_with_needs(caller, project, title, brief, needs)?;
            self.ledger.task_set_route(task.id, Some(route))?;
            let blocked = !self.ledger.task_dependencies_unfinished(task.id)?.is_empty();
            if blocked {
                self.ledger.task_line_up(task.id, self.now())?;
                return self.reread(task.id);
            }
            let task = self.reread(task.id)?;
            match self.free_member_for(project.id, &route)? {
                Some(member) => self.assigned_as_one(caller, &task, &member),
                None => {
                    // Its slot is empty, or its member stopped: it waits in the slot's line.
                    self.ledger.task_line_up(task.id, self.now())?;
                    self.reread(task.id)
                }
            }
        })
    }

    /// "complex reviewers": the members a route names.
    pub fn route_words(route: &Route) -> String {
        format!("{} {}s", route.tier.word(), route.role.word())
    }

    /// The slot a task asked of a role and tier goes to: that slot when a member holds it, or
    /// the nearest held non-Critical tier, falling back to `Critical` only when no non-Critical
    /// tier holds the role (`A2-02`). Where nobody holds the role, the slot asked: the task waits
    /// there, never refused, and goes to a member added to it.
    fn route_for(&self, project_id: i64, role: MemberRole, asked: Tier) -> Result<Route, BoardError> {
        let held: Vec<Tier> = self
            .ledger
            .members(project_id)?
            .iter()
            .flat_map(Member::slots)
            .filter(|(held, _)| *held == role)
            .filter_map(|(_, tier)| tier)
            .collect();
        Ok(match asked.nearest_first().into_iter().find(|tier| held.contains(tier)) {
            Some(tier) => Route { role, tier, asked: (tier != asked).then_some(asked) },
            None => Route { role, tier: asked, asked: None },
        })
    }

    /// Resolves the primary slot-holding member for `member` (either `member` itself or the
    /// primary whose backup it is).
    pub(super) fn slot_primary_of(&self, member: &Member) -> Result<Member, BoardError> {
        match member.backup_of {
            Some(primary_id) => Ok(self.ledger.member(primary_id)?.unwrap_or_else(|| member.clone())),
            None => Ok(member.clone()),
        }
    }

    /// Single source of truth for whether a slot (primary + backup combined) is free to take
    /// a new active task (`A2-01`). Upgraded stores with >1 active task in a slot keep them
    /// running and stay busy until every active task in the slot is accepted or cancelled.
    pub(super) fn slot_is_free(&self, member: &Member) -> Result<bool, BoardError> {
        if !member.role.takes_tasks() {
            return Ok(self.ledger.open_task_of(member.id)?.is_none());
        }
        let primary = self.slot_primary_of(member)?;
        if self.ledger.open_task_of(primary.id)?.is_some() {
            return Ok(false);
        }
        if let Some(backup) = self.ledger.backup_of(primary.id)? {
            if self.ledger.open_task_of(backup.id)?.is_some() {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Who executes the next routed task for `primary`'s slot right now: `None` when the primary
    /// is stopped/left or the slot (primary or backup) already holds an active task; otherwise
    /// the backup if the primary is in an active quota cooldown and the backup is unstopped,
    /// else the primary (`A2-01`, `ARCH-21`).
    fn slot_runner(&self, primary: &Member) -> Result<Option<Member>, BoardError> {
        if primary.left || primary.stopped || !self.slot_is_free(primary)? {
            return Ok(None);
        }
        if self.ledger.member_cooldown_active(primary.id, self.now())?.is_some() {
            if let Some(backup) = self.ledger.backup_of(primary.id)?.filter(|b| !b.stopped && !b.left) {
                return Ok(Some(backup));
            }
        }
        Ok(Some(primary.clone()))
    }

    /// Who takes a task of a role and tier now: checks every instance holding `(role, tier)` in
    /// order, preferring the first free primary (not on cooldown), else the first free unstopped
    /// backup of an instance currently on cooldown. Returns `None` when every instance is stopped
    /// or busy so the task lines up in FIFO order.
    fn free_member_for(&self, project_id: i64, route: &Route) -> Result<Option<Member>, BoardError> {
        let holders = self.holders(project_id, route.role, Some(route.tier))?;
        let mut fallback_backup = None;
        for primary in &holders {
            if let Some(runner) = self.slot_runner(primary)? {
                if runner.id == primary.id {
                    return Ok(Some(runner));
                }
                if fallback_backup.is_none() {
                    fallback_backup = Some(runner);
                }
            }
        }
        Ok(fallback_backup)
    }

    /// Unified FIFO dispatcher for one slot (`A2-01`): if the slot (primary + backup) is free,
    /// picks the single unblocked `Lined` task with the lowest `(lined_seq, id)` across BOTH
    /// named tasks for the slot and routed waiting tasks targeting the slot, and gives it.
    pub(super) fn dispatch_next_for_slot(&self, member_id: i64) -> Result<(), BoardError> {
        let Some(member) = self.ledger.member(member_id)?.filter(|m| !m.left && m.role.takes_tasks()) else {
            return Ok(());
        };
        let primary = self.slot_primary_of(&member)?;
        if primary.left || !self.slot_is_free(&primary)? {
            return Ok(());
        }
        let backup = self.ledger.backup_of(primary.id)?;

        enum Candidate {
            Named { task: Task, target: Member },
            Routed { task: Task, route: Route, was: Route, runner: Member },
        }
        impl Candidate {
            fn fifo_key(&self) -> (i64, i64) {
                let task = match self {
                    Self::Named { task, .. } | Self::Routed { task, .. } => task,
                };
                (task.lined_seq.unwrap_or(i64::MAX), task.id)
            }
        }

        let mut best: Option<Candidate> = None;
        let mut consider = |cand: Candidate| {
            let take = match &best {
                None => true,
                Some(current) => cand.fifo_key() < current.fifo_key(),
            };
            if take {
                best = Some(cand);
            }
        };

        // 1. Named tasks lined for this slot's primary (or legacy backup line).
        if !primary.stopped {
            for task in self.ledger.lined_for(primary.id)? {
                if self.ledger.task_dependencies_unfinished(task.id)?.is_empty() {
                    consider(Candidate::Named { task, target: primary.clone() });
                    break;
                }
            }
        }
        if let Some(backup) = backup.as_ref().filter(|b| !b.stopped && !b.left) {
            for task in self.ledger.lined_for(backup.id)? {
                if self.ledger.task_dependencies_unfinished(task.id)?.is_empty() {
                    consider(Candidate::Named { task, target: backup.clone() });
                    break;
                }
            }
        }

        // 2. Routed tasks waiting for a slot that currently resolves to `primary`.
        if let Some(runner) = self.slot_runner(&primary)? {
            for task in self.ledger.waiting_for_a_slot(primary.project_id)? {
                if !self.ledger.task_dependencies_unfinished(task.id)?.is_empty() {
                    continue;
                }
                let Some(was) = task.route else { continue };
                let route = self.route_for(primary.project_id, was.role, was.asked.unwrap_or(was.tier))?;
                let holds_route = self
                    .holders(primary.project_id, route.role, Some(route.tier))?
                    .iter()
                    .any(|holder| holder.id == primary.id);
                if holds_route {
                    consider(Candidate::Routed { task, route, was, runner: runner.clone() });
                    break;
                }
            }
        }

        match best {
            Some(Candidate::Named { task, target }) => {
                let from = task.given_by.map_or(Party::Person, Party::Member);
                let task = self.reread(task.id)?;
                self.given_now(&task, &target, from)?;
            }
            Some(Candidate::Routed { task, route, was, runner }) => {
                if route != was {
                    self.ledger.task_set_route(task.id, Some(route))?;
                }
                self.ledger.task_set_assignee(task.id, Some(runner.id), self.now())?;
                let from = task.given_by.map_or(Party::Person, Party::Member);
                let task = self.reread(task.id)?;
                self.given_now(&task, &runner, from)?;
            }
            None => {}
        }
        Ok(())
    }

    /// Re-evaluates routes on all waiting routed tasks and dispatches at most one FIFO task
    /// to every free taking slot in `project_id` (`A2-01`).
    pub(super) fn dispatch_all_free_slots(&self, project_id: i64) -> Result<(), BoardError> {
        for task in self.ledger.waiting_for_a_slot(project_id)? {
            let Some(was) = task.route else { continue };
            let route = self.route_for(project_id, was.role, was.asked.unwrap_or(was.tier))?;
            if route != was {
                self.ledger.task_set_route(task.id, Some(route))?;
            }
        }
        for member in self.ledger.members(project_id)? {
            if member.backup_of.is_none() && member.role.takes_tasks() {
                self.dispatch_next_for_slot(member.id)?;
            }
        }
        Ok(())
    }

    /// Every task waiting for a slot, placed again, in FIFO order through the unified slot
    /// dispatcher (`A2-01`).
    pub(super) fn place_waiting(&self, project_id: i64) -> Result<(), BoardError> {
        self.dispatch_all_free_slots(project_id)
    }

    /// Releases any `Lined` tasks that depended on `finished_task_id` once all their prerequisites
    /// have reached `Finished` or `Checked`, strictly respecting `slot_is_free` and FIFO order
    /// (`ARCH-21`, `A2-01`).
    fn release_unblocked_dependents(&self, finished_task_id: i64) -> Result<(), BoardError> {
        let mut sweep_project: Option<i64> = None;
        for dep_id in self.ledger.task_dependents_of(finished_task_id)? {
            let Some(dep) = self.ledger.task(dep_id)? else { continue };
            if dep.state != TaskState::Lined {
                continue;
            }
            if !self.ledger.task_dependencies_unfinished(dep.id)?.is_empty() {
                continue;
            }
            if let Some(member_id) = dep.assignee {
                let Some(member) = self.ledger.member(member_id)?.filter(|m| !m.stopped && !m.left) else {
                    continue;
                };
                if !member.role.takes_tasks() {
                    if self.ledger.open_task_of(member.id)?.is_some_and(|open| open.id != dep.id) {
                        continue;
                    }
                    let from = dep.given_by.map_or(Party::Person, Party::Member);
                    self.given_now(&dep, &member, from)?;
                    continue;
                }
            }
            sweep_project = Some(dep.project_id);
        }
        if let Some(project_id) = sweep_project {
            self.dispatch_all_free_slots(project_id)?;
        }
        Ok(())
    }

    /// A lead opens the feature it was briefed on: a task it holds itself, at work at once and
    /// with nothing to read, written in one change. What comes of it goes to the Chief
    /// ([`Board::owner_of`]).
    pub fn feature_open(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
    ) -> Result<Task, BoardError> {
        let lead = match caller {
            Caller::Member(member) if member.role == MemberRole::Lead && member.project_id == project.id => member,
            Caller::Member(_) => return Err(BoardError::NotAllowed("only a lead opens a feature".to_owned())),
            Caller::Person => {
                return refused(
                    "a lead opens its own feature; to give one to a lead, run: cf4 task new \"<title>\" \
                     --brief \"<text>\" --to <lead>",
                )
            }
        };
        if title.trim().is_empty() {
            return refused("a feature needs a title");
        }
        self.ledger.atomic(|| {
            if let Some(open) = self.ledger.open_task_of(lead.id)? {
                return refused(format!(
                    "{} holds {} still; a lead holds one feature at a time",
                    lead.name,
                    task_label(open.id)
                ));
            }
            let now = self.now();
            let task = self.ledger.task_add(project.id, title.trim(), brief.trim(), now)?;
            self.ledger.task_set_given_by(task.id, Some(lead.id))?;
            self.ledger.task_set_assignee(task.id, Some(lead.id), now)?;
            self.ledger.task_set_state(task.id, TaskState::Working, now)?;
            self.reread(task.id)
        })
    }

    /// Who owns a piece of work: whoever hears what comes of it (its result, a question,
    /// that its worker forgot to report, was not reached, or its harness failed) and decides
    /// on it. The coordinator that gave the task, while it is a coordinator of the project
    /// still; with none such, the project's Chief; with no Chief, the person.
    ///
    /// The one place that says so. A project has one coordinator today, its Chief, so the
    /// answer is what it always was; with leads, each lead's tasks answer to that lead.
    ///
    /// A task a lead holds is its feature: it answers to the project's Chief, or with no
    /// Chief to the person, and never to the lead itself, whoever opened it.
    pub fn owner_of(&self, task: &Task) -> Result<Party, BoardError> {
        let held_by_coordinator = match task.assignee {
            Some(holder) => self.ledger.member(holder)?.filter(|member| member.role.coordinates()),
            None => None,
        };
        if let Some(holder) = held_by_coordinator {
            if holder.role == MemberRole::Chief {
                return Ok(Party::Person);
            }
            return Ok(self.ledger.chief(task.project_id)?.map_or(Party::Person, |chief| Party::Member(chief.id)));
        }
        if let Some(giver) = task.given_by {
            let still_coordinates = self
                .ledger
                .members(task.project_id)?
                .into_iter()
                .any(|member| member.id == giver && member.role.coordinates());
            if still_coordinates {
                return Ok(Party::Member(giver));
            }
        }
        Ok(self.ledger.chief(task.project_id)?.map_or(Party::Person, |chief| Party::Member(chief.id)))
    }

    /// Whether a message's writer is whoever leads a member: the person, or the one the member
    /// answers to. A line from them is a new reason to tell a member that has not read.
    pub fn leads_it(&self, member: &Member, from: Party) -> Result<bool, BoardError> {
        Ok(from == Party::Person || from == self.answers_to(member, None)?)
    }

    /// Who a member answers to: a worker to the owner of the work it is about (`task`, or
    /// with none the task it holds ([`Board::held_task`]), or with none of that the project's
    /// coordinator); a coordinator to the person.
    pub fn answers_to(&self, member: &Member, task: Option<&Task>) -> Result<Party, BoardError> {
        if matches!(member.role, MemberRole::Chief | MemberRole::Counsel) {
            return Ok(Party::Person);
        }
        let held;
        let task = match task {
            Some(task) => Some(task),
            None => {
                held = self.held_task(member)?;
                held.as_ref()
            }
        };
        match task {
            Some(task) => self.owner_of(task),
            None => Ok(self.ledger.chief(member.project_id)?.map_or(Party::Person, |chief| Party::Member(chief.id))),
        }
    }

    /// Whether a task may be given to a member. Nothing is changed: [`Board::assigned`] does
    /// that.
    pub fn may_assign(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
    ) -> Result<(Task, Member), BoardError> {
        self.lead(caller, project, "give out a task")?;
        let task = self.task_in(project, task_id)?;
        match task.state {
            TaskState::Backlog => {}
            // One waiting in line is given again, to another worker, by whoever gave it.
            TaskState::Lined => self.owns(caller, &task, "give out")?,
            _ => return refused(format!("{} is already given out", task_label(task.id))),
        }
        let member = self
            .ledger
            .member_by_name(project.id, member)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {member}")))?;
        if let Some(of) = member.backup_of {
            let of = self.party_name(Party::Member(of))?;
            return refused(format!(
                "{} is a backup: it takes {of}'s tasks only when the board moves one to it, as {of} cannot run it. Give it to {of}",
                member.name
            ));
        }
        match member.role {
            // A feature is given to a lead by the person or the Chief; a lead gives its
            // tasks to workers.
            MemberRole::Lead if !matches!(caller, Caller::Member(giver) if giver.role == MemberRole::Lead) => {}
            MemberRole::Lead => {
                return refused(
                    "a lead gives its tasks to workers; a feature is given to a lead by the person or the Chief",
                )
            }
            MemberRole::Chief => return refused("a task is given to a worker or to a lead; the Chief gives tasks out"),
            MemberRole::Counsel => {
                return refused("a task cannot be given to Counsel: Counsel is the person's read-only advisor")
            }
            // A worker, a reviewer, an advisor or a tester.
            _ => {}
        }
        // A member that takes tasks is given it at once, beside what it holds, in a terminal of
        // its own ([`Board::assigned`]); a lead holds one feature at a time.
        if member.role == MemberRole::Lead {
            if let Some(open) = self.ledger.open_task_of(member.id)? {
                return refused(format!(
                    "{} holds {} still; a lead holds one feature at a time",
                    member.name,
                    task_label(open.id)
                ));
            }
        }
        // Moved to the line it is in already (the move made again, in a line kept from a store of
        // the time a member held one task at a time): it keeps its place.
        if task.state == TaskState::Lined && task.assignee == Some(member.id) {
            return refused(format!(
                "{} is already in line for {}; it keeps its place",
                task_label(task.id),
                member.name
            ));
        }
        Ok((task, member))
    }

    /// Records that a task was given to a member by name, and writes the task into the
    /// member's inbox. Given by name, it is that member's: whatever slot it waited for, it has
    /// none now, and it is never moved to a backup.
    pub fn assigned(&self, caller: &Caller, task: &Task, member: &Member) -> Result<Task, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| {
            if task.route.is_some() {
                self.ledger.task_set_route(task.id, None)?;
            }
            let task = self.reread(task.id)?;
            self.assigned_as_one(caller, &task, member)
        })
    }

    fn assigned_as_one(&self, caller: &Caller, task: &Task, member: &Member) -> Result<Task, BoardError> {
        // A lead holds one feature at a time ([`Board::may_assign`] says so first).
        if !member.role.takes_tasks() {
            if let Some(open) = self.ledger.open_task_of(member.id)?.filter(|open| open.id != task.id) {
                return refused(format!(
                    "{} holds {} still; a lead holds one feature at a time",
                    member.name,
                    task_label(open.id)
                ));
            }
            self.ledger.task_set_assignee(task.id, Some(member.id), self.now())?;
            return self.given_now(task, member, caller.party());
        }
        // Each taking slot (primary + backup) runs one active task at a time (`A2-01`).
        // If busy, park the new task in FIFO `Lined` order; otherwise give it immediately.
        let now = self.now();
        self.ledger.task_set_assignee(task.id, Some(member.id), now)?;
        if !self.slot_is_free(member)? {
            self.ledger.task_line_up(task.id, now)?;
            return self.reread(task.id);
        }
        let task = self.reread(task.id)?;
        self.given_now(&task, member, caller.party())
    }

    /// A task goes to its member now: given, and written into the member's inbox, from
    /// whoever gave it.
    fn given_now(&self, task: &Task, member: &Member, from: Party) -> Result<Task, BoardError> {
        let now = self.now();
        self.ledger.task_set_state(task.id, TaskState::Queued, now)?;
        self.send(
            &NewMessage {
                project_id: task.project_id,
                to: Party::Member(member.id),
                from,
                task_id: Some(task.id),
                kind: MessageKind::Task,
                body: &text::task_body(&task_label(task.id), &task.title, &task.brief),
                reply_to: None,
            },
            now,
        )?;
        self.reread(task.id)
    }

    /// Dispatches at most one next unblocked FIFO task for `member_id`'s slot (and sweeps any
    /// newly eligible waiting slots in the project) strictly honoring `slot_is_free` (`A2-01`).
    pub(super) fn give_next_in_line(&self, member_id: i64) -> Result<(), BoardError> {
        let Some(member) = self.ledger.member(member_id)?.filter(|member| member.role.takes_tasks()) else {
            return Ok(());
        };
        self.dispatch_all_free_slots(member.project_id)
    }

    /// A member reports its task's result. The result goes to the Chief, or to the person when
    /// the project has no Chief.
    pub fn task_finish(&self, caller: &Caller, task_id: Option<i64>, result: &str) -> Result<Task, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.task_finish_as_one(caller, task_id, result))
    }

    fn task_finish_as_one(&self, caller: &Caller, task_id: Option<i64>, result: &str) -> Result<Task, BoardError> {
        let Caller::Member(member) = caller else {
            return refused("a task is finished by the team member that holds it");
        };
        if result.trim().is_empty() {
            return refused("say what the result is");
        }
        let task_id = self.resolve_scoped_task(member, task_id)?;
        let task = match task_id {
            Some(id) => self.ledger.task(id)?,
            None => self.the_one_meant(member, "name the one you finish", |t| {
                format!("cf4 task finish {t} \"<its result>\"")
            })?,
        };
        let Some(task) = task.filter(|task| task.assignee == Some(member.id)) else {
            return Err(BoardError::NotFound(if member.role == MemberRole::Chief {
                "the Chief holds no task to finish. To tell the person something, run: cf4 say \
                 you \"<text>\""
                    .to_owned()
            } else {
                "this team member holds no such task".to_owned()
            }));
        };
        let is_feature = member.role.coordinates();
        match task.state {
            TaskState::Queued | TaskState::Working | TaskState::Waiting => {}
            TaskState::Reopened if is_feature => {}
            TaskState::Done => return refused(format!("{} is already reported as done", task_label(task.id))),
            TaskState::Finished | TaskState::Checked if is_feature => {
                return refused(format!(
                    "{} is finished already: its result went on when you finished it. It comes back \
                     to you only if it is sent back",
                    task_label(task.id)
                ))
            }
            TaskState::Lined => {
                return refused(format!("{} waits in line for you, and is not given to you yet", task_label(task.id)))
            }
            TaskState::Backlog
            | TaskState::Finished
            | TaskState::Checked
            | TaskState::Reopened
            | TaskState::Cancelled => return refused(format!("{} is not being worked on", task_label(task.id))),
        }
        let now = self.now();
        self.ledger.task_set_result(task.id, result.trim(), now)?;
        // A coordinator's explicit finish is the feature's: it is finished, and the coordinator
        // is free for its next at once. A worker's is a report, for whoever gave it to accept.
        let reported = if is_feature { TaskState::Finished } else { TaskState::Done };
        self.ledger.task_set_state(task.id, reported, now)?;
        self.step("a task reported, its result not yet queued");
        self.ledger.task_set_told(task.id, false)?;
        self.ledger.task_set_said(task.id, None)?;
        // A result goes to whoever owns the work.
        let to = self.owner_of(&task)?;
        self.send(
            &NewMessage {
                project_id: task.project_id,
                to,
                from: Party::Member(member.id),
                task_id: Some(task.id),
                kind: MessageKind::Result,
                body: &if is_feature {
                    text::feature_result_body(&task_label(task.id), &member.name, result.trim(), to == Party::Person)
                } else {
                    text::result_body(&task_label(task.id), result.trim())
                },
                reply_to: None,
            },
            now,
        )?;
        if is_feature {
            self.release_unblocked_dependents(task.id)?;
        }
        self.reread(task.id)
    }

    /// The task a member's finish or question that names none is about: the one in its hand,
    /// for a member that takes tasks the task of the terminal it calls from. A lead with a
    /// feature sent back to it beside another names which one: which is not guessed: the
    /// refusal says `name_it`, and the `command` for each.
    pub(super) fn the_one_meant(
        &self,
        member: &Member,
        name_it: &str,
        command: impl Fn(&str) -> String,
    ) -> Result<Option<Task>, BoardError> {
        if !member.role.coordinates() {
            return self.held_task(member);
        }
        let mut open = self.ledger.open_tasks_of(member.id)?;
        open.extend(self.ledger.reopened_of(member.id)?);
        if open.len() < 2 {
            return Ok(open.pop());
        }
        open.sort_by_key(|task| task.id);
        let names: Vec<String> = open.iter().map(|task| task_label(task.id)).collect();
        let commands: Vec<String> = names.iter().map(|name| command(name)).collect();
        refused(format!("{} holds {} open; {name_it}: {}", member.name, text::and_list(&names), commands.join(", or ")))
    }

    /// Whether a task is a lead's feature: the task a lead holds.
    fn a_leads(&self, task: &Task) -> Result<Option<Member>, BoardError> {
        Ok(match task.assignee {
            Some(holder) => self.ledger.member(holder)?.filter(|member| member.role == MemberRole::Lead),
            None => None,
        })
    }

    /// The Chief (the person, with no Chief) records what it verified itself of a lead's
    /// finished feature: the feature is checked, and the person is told in the Chief's
    /// words. A check by whoever made the change is not independent: the lead's own feature
    /// is not its to check.
    pub fn task_check(&self, caller: &Caller, project: &Project, task_id: i64, what: &str) -> Result<Task, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.task_check_as_one(caller, project, task_id, what))
    }

    fn task_check_as_one(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        what: &str,
    ) -> Result<Task, BoardError> {
        self.lead(caller, project, "check a feature")?;
        let task = self.task_in(project, task_id)?;
        let label = task_label(task.id);
        let Some(lead) = self.a_leads(&task)? else {
            return refused(format!(
                "{label} is not a lead's feature; a task's result is accepted: cf4 task accept {label}"
            ));
        };
        self.owns(caller, &task, "check")?;
        if !matches!(task.state, TaskState::Finished | TaskState::Checked) {
            return refused(format!(
                "{label} is not finished by its lead, {}, yet; it is checked once it is finished",
                lead.name
            ));
        }
        let what = what.trim();
        if what.is_empty() {
            return refused("say what you verified yourself, and how");
        }
        let now = self.now();
        self.ledger.task_set_check(task.id, Some((what, caller.party())), now)?;
        self.ledger.task_set_state(task.id, TaskState::Checked, now)?;
        if let Caller::Member(member) = caller {
            self.send(
                &NewMessage {
                    project_id: project.id,
                    to: Party::Person,
                    from: Party::Member(member.id),
                    task_id: Some(task.id),
                    kind: MessageKind::Note,
                    body: &text::checked_body(&label, &lead.name, what),
                    reply_to: None,
                },
                now,
            )?;
        }
        self.release_unblocked_dependents(task.id)?;
        self.reread(task.id)
    }

    /// Whether a task's result may be accepted. Nothing is changed: [`Board::accepted`]
    /// does that. The work is where its worker did it, in the project's folder: accepting
    /// changes nothing there.
    pub fn may_accept(&self, caller: &Caller, project: &Project, task_id: i64) -> Result<Task, BoardError> {
        self.lead(caller, project, "accept a task")?;
        let task = self.task_in(project, task_id)?;
        self.owns(caller, &task, "accept")?;
        // A lead's feature is finished by the lead, and checked by its owner.
        if let Some(lead) = self.a_leads(&task)? {
            let label = task_label(task.id);
            return refused(if matches!(task.state, TaskState::Finished | TaskState::Checked) {
                format!(
                    "{label} was finished by its lead, {}; a feature is checked, not accepted. To record \
                     what you verified yourself: cf4 task check {label} \"<what you verified, and how>\". \
                     To send a defect back: cf4 task rework {label} \"<the defect, and how to see it>\"",
                    lead.name
                )
            } else {
                format!("{label} is {}'s feature, not finished yet; it is checked once it is finished", lead.name)
            });
        }
        if task.state == TaskState::Finished {
            return refused(format!("{} is finished: it was accepted before", task_label(task.id)));
        }
        if task.state != TaskState::Done {
            return refused(format!("{} is not reported as done; only a done task is accepted", task_label(task.id)));
        }
        Ok(task)
    }

    /// Records that a task's result was accepted: the task is finished.
    pub fn accepted(&self, task_id: i64) -> Result<Task, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.accepted_as_one(task_id))
    }

    fn accepted_as_one(&self, task_id: i64) -> Result<Task, BoardError> {
        let now = self.now();
        self.ledger.task_set_state(task_id, TaskState::Finished, now)?;
        // Archive the task's conversation in `earlier_conversations` for `--after` reuse and Worker History (`A2-04`).
        self.ledger.conversation_archive_for_task(task_id, now, false)?;
        let task = self.reread(task_id)?;
        // Unblock any dependents first, then sweep free slots once in global FIFO order (`A2-01`).
        self.release_unblocked_dependents(task_id)?;
        self.dispatch_all_free_slots(task.project_id)?;
        Ok(task)
    }

    /// Sends a done task back to its member with what to change.
    pub fn rework(&self, caller: &Caller, project: &Project, task_id: i64, note: &str) -> Result<Task, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.rework_as_one(caller, project, task_id, note))
    }

    fn rework_as_one(&self, caller: &Caller, project: &Project, task_id: i64, note: &str) -> Result<Task, BoardError> {
        self.lead(caller, project, "send a task back")?;
        let task = self.task_in(project, task_id)?;
        self.owns(caller, &task, "send back")?;
        let label = task_label(task.id);
        // A lead's feature is sent back once it is finished, checked or not: a defect found
        // later reopens it, and the lead finishes it again, beside whatever it holds now.
        let lead = self.a_leads(&task)?;
        let may = match &lead {
            Some(_) => matches!(task.state, TaskState::Finished | TaskState::Checked),
            None => task.state == TaskState::Done,
        };
        if !may {
            return refused(match &lead {
                Some(lead) => format!(
                    "{label} is not finished by its lead, {name}, yet; to tell it something, write to \
                     it: cf4 say {name} \"<text>\"",
                    name = lead.name
                ),
                None => format!("{label} is not reported as done; only a done task is sent back"),
            });
        }
        let Some(member_id) = task.assignee else {
            return refused(format!("{label} is held by nobody"));
        };
        if note.trim().is_empty() {
            return refused("say what to change");
        }
        let now = self.now();
        let body = match &lead {
            Some(lead) => {
                // Out of its hand: the feature the lead holds now stays as it is.
                self.ledger.task_set_state(task.id, TaskState::Reopened, now)?;
                self.ledger.task_set_check(task.id, None, now)?;
                let in_hand = self.ledger.open_task_of(lead.id)?.map(|task| task_label(task.id));
                text::feature_rework_body(
                    &label,
                    &self.party_name(caller.party())?,
                    note.trim(),
                    in_hand.as_deref(),
                    lead.own_hands,
                )
            }
            None => {
                self.ledger.task_set_state(task.id, TaskState::Queued, now)?;
                text::rework_body(&label, note.trim())
            }
        };
        self.new_round(task.id)?;
        self.send(
            &NewMessage {
                project_id: project.id,
                to: Party::Member(member_id),
                from: caller.party(),
                task_id: Some(task.id),
                kind: MessageKind::Task,
                body: &body,
                reply_to: None,
            },
            now,
        )?;
        self.reread(task.id)
    }

    /// Cancels an unfinished task or feature (`ARCH-21`). Allowed for the person, Chief, or a
    /// Lead (for tasks the Lead gave or the Lead's own open feature). Frees a Lead's feature slot
    /// and clears pending unread messages for that task.
    pub fn task_cancel(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        reason: Option<&str>,
    ) -> Result<Task, BoardError> {
        self.ledger.atomic(|| self.task_cancel_as_one(caller, project, task_id, reason))
    }

    fn task_cancel_as_one(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        reason: Option<&str>,
    ) -> Result<Task, BoardError> {
        self.lead(caller, project, "cancel a task")?;
        let task = self.task_in(project, task_id)?;
        let label = task_label(task.id);
        match caller {
            Caller::Person => {}
            Caller::Member(m) if m.role == MemberRole::Chief => {}
            Caller::Member(lead) if lead.role == MemberRole::Lead => {
                if task.given_by != Some(lead.id) && task.assignee != Some(lead.id) {
                    return Err(BoardError::NotAllowed(format!(
                        "only the person, the Chief, or the lead who owns {label} may cancel it"
                    )));
                }
            }
            Caller::Member(_) => {
                return Err(BoardError::NotAllowed("only coordinators or the person may cancel a task".to_owned()))
            }
        }
        if matches!(task.state, TaskState::Finished | TaskState::Checked | TaskState::Cancelled) {
            return refused(format!("{label} is already {} and cannot be cancelled", state_word(task.state)));
        }
        let now = self.now();
        let why_trimmed = reason.map(str::trim).filter(|s| !s.is_empty());
        if let Some(why) = why_trimmed {
            self.ledger.task_set_result(task.id, &format!("Cancelled: {why}"), now)?;
        }
        self.ledger.task_set_state(task.id, TaskState::Cancelled, now)?;
        self.ledger.conversation_archive_for_task(task.id, now, true)?;
        if let Some(assignee) = task.assignee {
            self.ledger.mark_task_messages_read(assignee, task.id, now)?;
            if let Some(lead) = self.a_leads(&task)? {
                if caller.party() != Party::Member(lead.id) {
                    let note = match why_trimmed {
                        Some(why) => format!("{label} was cancelled ({why})."),
                        None => format!("{label} was cancelled."),
                    };
                    self.send(
                        &NewMessage {
                            project_id: project.id,
                            to: Party::Member(lead.id),
                            from: Party::Board,
                            task_id: Some(task.id),
                            kind: MessageKind::Note,
                            body: &note,
                            reply_to: None,
                        },
                        now,
                    )?;
                }
            } else {
                self.dispatch_all_free_slots(project.id)?;
            }
        }
        // Tell the giver (or caller if different) when cancelled task still blocks `--needs` dependents (`A2-01`).
        let mut waiting_deps = Vec::new();
        for dep_id in self.ledger.task_dependents_of(task.id)? {
            if let Some(dep) = self.ledger.task(dep_id)? {
                if !matches!(dep.state, TaskState::Finished | TaskState::Checked | TaskState::Cancelled) {
                    waiting_deps.push(task_label(dep.id));
                }
            }
        }
        if !waiting_deps.is_empty() {
            let owner = self.owner_of(&task)?;
            let note = format!(
                "{label} was cancelled, but {} still lists it in --needs and will wait until cancelled or reassigned.",
                text::and_list(&waiting_deps)
            );
            self.send(
                &NewMessage {
                    project_id: project.id,
                    to: owner,
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Note,
                    body: &note,
                    reply_to: None,
                },
                now,
            )?;
        }
        self.reread(task.id)
    }

    /// Whether a terminal task (`finished`, `checked`, or `cancelled`) must stay on the board
    /// because an unfinished task still references it.
    fn finished_task_keep_reason(
        task: &Task,
        all_tasks: &[Task],
        deps_by_needed: &std::collections::HashMap<i64, Vec<i64>>,
    ) -> Option<String> {
        let is_terminal = |s: TaskState| matches!(s, TaskState::Finished | TaskState::Checked | TaskState::Cancelled);
        if task.state == TaskState::Cancelled {
            if let Some(dependents) = deps_by_needed.get(&task.id) {
                let mut waiting_ids: Vec<i64> = dependents
                    .iter()
                    .copied()
                    .filter(|dep_id| all_tasks.iter().any(|t| t.id == *dep_id && !is_terminal(t.state)))
                    .collect();
                waiting_ids.sort_unstable();
                waiting_ids.dedup();
                if !waiting_ids.is_empty() {
                    let waiting: Vec<String> = waiting_ids.into_iter().map(task_label).collect();
                    return Some(format!("needed by unfinished {}", waiting.join(", ")));
                }
            }
        }
        let continuers: Vec<String> = all_tasks
            .iter()
            .filter(|other| {
                other.id != task.id
                    && other.continue_from_task_id == Some(task.id)
                    && matches!(other.state, TaskState::Backlog | TaskState::Lined | TaskState::Queued)
            })
            .map(|other| task_label(other.id))
            .collect();
        if !continuers.is_empty() {
            return Some(format!("pending continuation by {}", continuers.join(", ")));
        }
        None
    }

    /// Deletes one finished, checked, or cancelled task from the board without touching project
    /// files or archived conversation transcripts. The person's alone.
    pub fn task_delete(&self, caller: &Caller, project: &Project, task_id: i64) -> Result<String, BoardError> {
        Self::person_only(caller, "delete a finished task")?;
        self.ledger.atomic(|| {
            let task = self.task_in(project, task_id)?;
            if !matches!(task.state, TaskState::Finished | TaskState::Checked | TaskState::Cancelled) {
                return refused(format!(
                    "{} is {}: only finished, checked, or cancelled tasks can be deleted (cancel it first if needed)",
                    task_label(task.id),
                    state_word(task.state)
                ));
            }
            let all_tasks = self.ledger.tasks(project.id)?;
            let mut deps_by_needed: std::collections::HashMap<i64, Vec<i64>> = std::collections::HashMap::new();
            for (tid, needs_id) in self.ledger.task_dependencies_in_project(project.id)? {
                deps_by_needed.entry(needs_id).or_default().push(tid);
            }
            if let Some(why) = Self::finished_task_keep_reason(&task, &all_tasks, &deps_by_needed) {
                return refused(format!("cannot delete {}: {why}", task_label(task.id)));
            }
            self.ledger.task_delete(task.id)?;
            Ok(task_label(task.id))
        })
    }

    /// Deletes every deletable finished, checked, or cancelled task from the board atomically.
    /// Keeps tasks still referenced by unfinished tasks (cancelled `--needs` prerequisites or
    /// pending `--after` continuations), returning both deleted IDs and kept entries with reasons.
    /// The person's alone.
    pub fn tasks_delete_finished(
        &self,
        caller: &Caller,
        project: &Project,
    ) -> Result<(Vec<i64>, Vec<cf_proto::KeptTask>), BoardError> {
        Self::person_only(caller, "delete finished tasks")?;
        self.ledger.atomic(|| {
            let all_tasks = self.ledger.tasks(project.id)?;
            let mut deps_by_needed: std::collections::HashMap<i64, Vec<i64>> = std::collections::HashMap::new();
            for (tid, needs_id) in self.ledger.task_dependencies_in_project(project.id)? {
                deps_by_needed.entry(needs_id).or_default().push(tid);
            }
            let mut deleted = Vec::new();
            let mut kept = Vec::new();
            for task in all_tasks
                .iter()
                .filter(|t| matches!(t.state, TaskState::Finished | TaskState::Checked | TaskState::Cancelled))
            {
                if let Some(why) = Self::finished_task_keep_reason(task, &all_tasks, &deps_by_needed) {
                    kept.push(cf_proto::KeptTask { id: task_label(task.id), why });
                } else {
                    self.ledger.task_delete(task.id)?;
                    deleted.push(task.id);
                }
            }
            Ok((deleted, kept))
        })
    }

    /// The task a member holds, whatever its state: its terminal's ([`Board::held_task`]).
    pub fn task_of(&self, member: &Member) -> Result<Task, BoardError> {
        self.held_task(member)?.ok_or_else(|| BoardError::NotFound(format!("{} holds no task", member.name)))
    }
}
