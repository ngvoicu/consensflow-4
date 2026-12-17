use cf_ledger::{
    HandoffOutcome, Member, Message, NewMessage, Party, Project, Refusal, RefusalCoverage, Route, StopRun, Task,
};
use cf_proto::board::task_label;
use cf_proto::{
    MemberRole, MemoryContribution, MemoryOrigin, MessageKind, TaskOutcome, TaskState, Tier, Withheld, TASK_CHECKS_MAX,
};

use super::{refused, require_selectable_role, state_word, Board, BoardError, Caller};
use crate::delivery::GaveUp;
use crate::text;

const EXHAUSTED_WHY_STUCK: &str = "exhausted delivery (stuck)";
const EXHAUSTED_WHY_NOT_READ: &str = "exhausted delivery (not read)";
const EXHAUSTED_WHY_START_FAILED: &str = "exhausted delivery (start failed)";
const EXHAUSTED_WHY_BOARD_LINK: &str = "exhausted delivery (board link)";

/// Host-verified proof that automatic delivery of an unread `Queued` task is exhausted (`BCC-01`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExhaustedDispatch {
    /// Live pane at rest exhausted telling retries (`GaveUp::Stuck` or `GaveUp::NotRead` only).
    Telling(GaveUp),
    /// Terminal could not be started after exhausting start retries (`failed_starts >= START_TRIES`).
    StartFailed,
    /// Opted-in board-link run (`T-700`) whose incident was noticed and automatic recovery is
    /// spent or unavailable (`Unverified`, settled `Lost` with no automatic relaunch left, or
    /// dead pane after a failed relaunch).
    BoardLink,
}

impl ExhaustedDispatch {
    /// Canonical `pending_handoffs.why` string recorded for a staged `BCC-01` stop.
    pub fn handoff_why(self) -> &'static str {
        match self {
            Self::Telling(GaveUp::NotRead) => EXHAUSTED_WHY_NOT_READ,
            Self::Telling(_) => EXHAUSTED_WHY_STUCK,
            Self::StartFailed => EXHAUSTED_WHY_START_FAILED,
            Self::BoardLink => EXHAUSTED_WHY_BOARD_LINK,
        }
    }

    /// Parses a `pending_handoffs.why` string written by [`Self::handoff_why`].
    pub fn from_handoff_why(why: &str) -> Option<Self> {
        match why {
            EXHAUSTED_WHY_STUCK => Some(Self::Telling(GaveUp::Stuck)),
            EXHAUSTED_WHY_NOT_READ => Some(Self::Telling(GaveUp::NotRead)),
            EXHAUSTED_WHY_START_FAILED => Some(Self::StartFailed),
            EXHAUSTED_WHY_BOARD_LINK => Some(Self::BoardLink),
            _ => None,
        }
    }
}

/// Previously blocked `BCC-01` handoff stage whose `StopRun` is now proven: `(proof, stage_id, run)`.
pub type ProvenBlockedExhausted = (ExhaustedDispatch, i64, StopRun);

/// Stop-protection stage passed to [`Board::move_exhausted_task`].
#[derive(Debug, Clone, Copy)]
pub enum ExhaustedStage<'a> {
    /// Dead pane with no pending handoff (`StartFailed` or dead `BoardLink` after failed relaunch).
    None,
    /// Live pane detached behind `StopGuard` for this call (`holder` must not be stopped).
    Live { stage_id: i64, run: &'a StopRun },
    /// Retry replacing an earlier blocked `BCC-01` stage whose stop is now proven (`holder.stopped`
    /// is allowed so `team stop` -> retry succeeds without restarting the stopped worker).
    ProvenRetry { stage_id: i64, run: &'a StopRun },
}

/// Optional dependencies, non-blocking check references, feature parent, and blind-review
/// isolation when creating a task (`[OE-06]`, `B2`).
#[derive(Debug, Clone, Copy, Default)]
pub struct TaskNewOptions<'a> {
    pub needs: &'a [i64],
    pub checks: &'a [i64],
    pub for_feature: Option<i64>,
    pub blind: bool,
}

/// What a `task assign` gives, as [`Board::may_assign_inner`] checks it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Giving {
    /// A backlog task, or one waiting in line ([`Board::may_assign`]).
    Ordinary,
    /// As `Ordinary`, for a continuation (`--after`) of a task a taking member ran: its backup
    /// may be named too, as the archived session is the backup's.
    Continuation,
    /// A task given out and held on its current assignee for a usage or credit limit
    /// ([`Board::may_assign_held`], QM-05).
    Held,
}

/// Where a task its giver asked for again stands, `holder` holding it: what the refusal of the
/// second asking says.
fn held_words(state: TaskState, holder: &str) -> String {
    match state {
        TaskState::Lined => format!("it waits in line for {holder}"),
        TaskState::Queued => format!("{holder} has not read it yet"),
        TaskState::Done => format!("{holder} reported it done"),
        _ => format!("{holder} holds it"),
    }
}

impl Board {
    // Tasks

    pub fn task_new(&self, caller: &Caller, project: &Project, title: &str, brief: &str) -> Result<Task, BoardError> {
        self.task_new_with_needs(caller, project, title, brief, &[], None)
    }

    /// Creates a backlog task, linking `parent_feature_id` when created by a Lead and attaching
    /// validated DAG prerequisites `needs` (`ARCH-21`). `for_feature` is the feature a lead
    /// names it for, needed only while it holds two or more; nobody else names one.
    pub fn task_new_with_needs(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        needs: &[i64],
        for_feature: Option<i64>,
    ) -> Result<Task, BoardError> {
        self.task_new_with_options(
            caller,
            project,
            title,
            brief,
            TaskNewOptions { needs, for_feature, ..Default::default() },
        )
    }

    /// Creates a backlog task with optional `needs`, non-blocking `checks`, `for_feature`, and
    /// persisted `blind` isolation (`[OE-06]`, `B2`).
    pub fn task_new_with_options(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        opts: TaskNewOptions<'_>,
    ) -> Result<Task, BoardError> {
        self.ledger.atomic(|| {
            let parent = self.feature_for(caller, opts.for_feature)?;
            self.task_written(caller, project, title, brief, opts.needs, opts.checks, parent, opts.blind)
        })
    }

    /// The feature a task the caller writes is for: a lead's ([`Board::lead_active_feature`]);
    /// nobody else names one. Resolved once for each task written: the same task looked for
    /// before it is written is looked for in that feature.
    fn feature_for(&self, caller: &Caller, for_feature: Option<i64>) -> Result<Option<i64>, BoardError> {
        match caller {
            Caller::Member(member) if member.role == MemberRole::Lead => self.lead_active_feature(member, for_feature),
            _ if for_feature.is_some() => refused("only a lead names the feature a task is for"),
            _ => Ok(None),
        }
    }

    /// Validates non-blocking check targets (`--checks`, `B2`): deduplicated preserving order,
    /// capped at [`TASK_CHECKS_MAX`] (8), no self-reference, all targets belonging to `project`
    /// with a uniform content-free refusal for missing or cross-project IDs. Metadata only:
    /// unfinished, failed, and cancelled targets are all permitted.
    fn validate_checks(&self, project: &Project, task_id: Option<i64>, checks: &[i64]) -> Result<Vec<i64>, BoardError> {
        let mut unique = Vec::with_capacity(checks.len().min(TASK_CHECKS_MAX));
        for &target_id in checks {
            if unique.contains(&target_id) {
                continue;
            }
            if task_id == Some(target_id) {
                return refused("a task cannot check itself");
            }
            if unique.len() >= TASK_CHECKS_MAX {
                return refused(format!("a task may check at most {TASK_CHECKS_MAX} targets"));
            }
            let exists = self.ledger.task(target_id)?.is_some_and(|t| t.project_id == project.id);
            if !exists {
                return refused("check target is not available on this board");
            }
            unique.push(target_id);
        }
        Ok(unique)
    }

    /// [`Board::task_new_with_options`], for the feature `parent` resolved already
    /// ([`Board::feature_for`]).
    #[allow(
        clippy::too_many_arguments,
        reason = "internal task write helper with needs, checks, parent, and blind flag"
    )]
    fn task_written(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        needs: &[i64],
        checks: &[i64],
        parent: Option<i64>,
        blind: bool,
    ) -> Result<Task, BoardError> {
        self.lead(caller, project, "write a task")?;
        if title.trim().is_empty() {
            return refused("a task needs a title");
        }
        // Validate non-blocking check references before allocating a task row.
        let unique_checks = if checks.is_empty() { Vec::new() } else { self.validate_checks(project, None, checks)? };
        // Who gave it (and any active Lead feature provenance) is written down with it.
        self.ledger.atomic(|| {
            let task = self.ledger.task_add_with_blind(project.id, title.trim(), brief.trim(), blind, self.now())?;
            if let Caller::Member(member) = caller {
                self.ledger.task_set_given_by(task.id, Some(member.id))?;
            }
            if parent.is_some() {
                self.ledger.task_set_parent_feature(task.id, parent)?;
            }
            if !needs.is_empty() {
                self.attach_dependencies(project, task.id, needs)?;
            }
            if !unique_checks.is_empty() {
                self.ledger.task_checks_set(project.id, task.id, &unique_checks)?;
            }
            self.reread(task.id)
        })
    }

    /// The feature a lead's new task is for (`parent_feature_id`, `ARCH-21`): the one it holds,
    /// in hand or sent back; none when it holds none. With two or more, which is not guessed:
    /// `named` must be one of them. A feature named is always one the lead holds.
    fn lead_active_feature(&self, lead: &Member, named: Option<i64>) -> Result<Option<i64>, BoardError> {
        let mut held = self.ledger.open_tasks_of(lead.id)?;
        held.extend(self.ledger.reopened_of(lead.id)?);
        held.sort_by_key(|task| task.id);
        held.dedup_by_key(|task| task.id);
        let names: Vec<String> = held.iter().map(|task| task_label(task.id)).collect();
        match (held.as_slice(), named) {
            ([], None) => Ok(None),
            ([], Some(named)) => refused(format!(
                "{} holds no feature, so a task it writes is for none, not {}",
                lead.name,
                task_label(named)
            )),
            ([sole], None) => Ok(Some(sole.id)),
            (_, Some(named)) if held.iter().any(|task| task.id == named) => Ok(Some(named)),
            (_, Some(named)) => refused(format!(
                "{} is not a feature {} holds; it holds {}",
                task_label(named),
                lead.name,
                text::and_list(&names)
            )),
            (_, None) => refused(format!(
                "{} holds {} open; name the feature this task is for by its task id",
                lead.name,
                text::and_list(&names)
            )),
        }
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
    fn attach_dependencies(&self, project: &Project, task_id: i64, needs: &[i64]) -> Result<(), BoardError> {
        let unique = self.validate_dependencies(project, task_id, needs)?;
        if !unique.is_empty() {
            self.ledger.task_dependencies_add(task_id, &unique)?;
        }
        Ok(())
    }

    /// `needs` as prerequisites of `task_id` may be: each on this board, not cancelled, not
    /// `task_id` itself and not depending on it (no cycle). Each once, in the order given.
    /// Nothing is written.
    fn validate_dependencies(&self, project: &Project, task_id: i64, needs: &[i64]) -> Result<Vec<i64>, BoardError> {
        let mut unique = Vec::with_capacity(needs.len());
        for &need_id in needs {
            if unique.contains(&need_id) {
                continue;
            }
            if need_id == task_id {
                return refused(format!("{} cannot depend on itself", task_label(task_id)));
            }
            let dep = self.task_in(project, need_id).map_err(|err| match err {
                // Task IDs are one sequence for all projects: a prerequisite guessed by counting
                // up from another is not on this board, or not the task meant.
                BoardError::NotFound(why) => BoardError::NotFound(format!(
                    "{why} (task IDs are not consecutive: create prerequisite tasks first and pass the ID the \
                     board returned)"
                )),
                other => other,
            })?;
            if dep.state == TaskState::Cancelled {
                return refused(format!(
                    "{} is cancelled and cannot be a prerequisite for {}",
                    task_label(need_id),
                    task_label(task_id)
                ));
            }
            // Stops at `task_id` before following its own needs: the edges an edit replaces
            // never make a cycle of their own.
            if self.depends_on(need_id, task_id)? {
                return refused(format!(
                    "dependency cycle: {} already depends on {}",
                    task_label(need_id),
                    task_label(task_id)
                ));
            }
            unique.push(need_id);
        }
        Ok(unique)
    }

    /// Corrects a task's brief, its needs, or both, in one change, before it is given out
    /// (`BCC-03`): a task in the backlog or in line, by the person or the coordinator that owns
    /// it ([`Board::owns`]). Everything is checked before anything changes. `needs` replaces every
    /// prerequisite, checked as [`Board::validate_dependencies`] checks them; empty clears them.
    /// A continuation (`--after`) keeps the task it continues in its needs while that is
    /// unfinished; once that was cancelled, dropping it ends the continuation too. An unread
    /// warning about a cancelled need dropped is written again or retired, and a task in line
    /// goes once its needs allow, in its place in the line. `say T-n` adds to a brief instead.
    pub fn task_edit(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        brief: Option<&str>,
        needs: Option<&[i64]>,
    ) -> Result<Task, BoardError> {
        self.task_edit_with_checks(caller, project, task_id, brief, needs, None)
    }

    /// [`Board::task_edit`], additionally allowing optional replacement of non-blocking `checks`
    /// (`None` leaves them unchanged; `Some(&[])` clears them). Changing `checks` never affects
    /// `task_dependencies`, continuation, or dispatch (`B2`).
    pub fn task_edit_with_checks(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        brief: Option<&str>,
        needs: Option<&[i64]>,
        checks: Option<&[i64]>,
    ) -> Result<Task, BoardError> {
        self.ledger.atomic(|| {
            self.lead(caller, project, "edit a task")?;
            let task = self.task_in(project, task_id)?;
            self.owns(caller, &task, "edit")?;
            let label = task_label(task.id);
            if !matches!(task.state, TaskState::Backlog | TaskState::Lined) {
                return refused(format!(
                    "{label} is {}: a task is edited only before it is given out, in the backlog or in line",
                    state_word(task.state)
                ));
            }
            let brief = brief.map(str::trim);
            match (brief, needs, checks) {
                (None, None, None) => {
                    return refused(format!(
                        "say what to edit of {label}: its brief, its needs, its checks, or any combination"
                    ))
                }
                (Some(""), _, _) => {
                    return refused(format!("the new brief of {label} is empty; to keep its brief, leave it out"))
                }
                _ => {}
            }
            let needs = needs.map(|needs| self.validate_dependencies(project, task.id, needs)).transpose()?;
            let checks = checks.map(|checks| self.validate_checks(project, Some(task.id), checks)).transpose()?;
            // Its needs dropping the task it continues: refused while that is unfinished; once it
            // was cancelled, the continuation ends with it.
            let ends_continuation = match (&needs, task.continue_from_task_id) {
                (Some(needs), Some(prev_id)) if !needs.contains(&prev_id) => {
                    let prev = self.reread(prev_id)?;
                    match prev.state {
                        TaskState::Cancelled => true,
                        TaskState::Finished | TaskState::Checked => false,
                        _ => {
                            let prev_label = task_label(prev_id);
                            return refused(format!(
                                "{label} continues {prev_label} (--after {prev_label}) and must keep {prev_label} in \
                                 its needs while it is unfinished"
                            ));
                        }
                    }
                }
                _ => false,
            };
            if let Some(brief) = brief {
                self.ledger.task_set_brief(task.id, brief)?;
            }
            if let Some(checks) = &checks {
                self.ledger.task_checks_set(project.id, task.id, checks)?;
            }
            if let Some(needs) = &needs {
                let before = self.ledger.task_dependencies_of(task.id)?;
                self.ledger.task_dependencies_replace(task.id, needs)?;
                if ends_continuation {
                    self.ledger.task_set_continue_from(task.id, None)?;
                }
                let now = self.now();
                for dropped in before.into_iter().filter(|id| !needs.contains(id)) {
                    if self.ledger.task(dropped)?.is_some_and(Self::is_held_prereq) {
                        self.refresh_held_notes_about(dropped, now)?;
                    }
                }
                if task.state == TaskState::Lined {
                    self.dispatch_all_free_slots(project.id)?;
                }
            }
            self.reread(task.id)
        })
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
        self.task_new_given_as(caller, project, title, brief, member, None, &[], None)
    }

    /// A task written and given to a named member, optionally naming a specific role on a
    /// multi-role member (`--to <name> --role <role>`) and optional prerequisite tasks (`--needs`,
    /// `ARCH-21`). If any prerequisite is unfinished, the task waits in `Lined` until unblocked.
    /// `for_feature`: as [`Board::task_new_with_needs`].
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
        for_feature: Option<i64>,
    ) -> Result<Task, BoardError> {
        self.task_new_given_with_options(
            caller,
            project,
            title,
            brief,
            member,
            role,
            TaskNewOptions { needs, for_feature, ..Default::default() },
        )
    }

    /// Creates and assigns a task to a named member with optional `needs`, non-blocking `checks`,
    /// `for_feature`, and persisted `blind` isolation (`[OE-06]`, `B2`).
    #[allow(clippy::too_many_arguments, reason = "named task creation with role and TaskNewOptions")]
    pub fn task_new_given_with_options(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        member: &str,
        role: Option<MemberRole>,
        opts: TaskNewOptions<'_>,
    ) -> Result<Task, BoardError> {
        self.task_new_given_continuing(caller, project, title, brief, member, role, opts, None)
    }

    /// [`Board::task_new_given_with_options`], continuing `continue_from`'s archived session when
    /// given: written down before the task is given, so it is never moved to a resting member's
    /// backup.
    #[allow(clippy::too_many_arguments, reason = "named assignment parameters plus the task it continues")]
    fn task_new_given_continuing(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        member: &str,
        role: Option<MemberRole>,
        opts: TaskNewOptions<'_>,
        continue_from: Option<i64>,
    ) -> Result<Task, BoardError> {
        if let Some(wanted_role) = role {
            require_selectable_role(wanted_role)?;
        }
        if opts.blind && continue_from.is_some() {
            return refused("a blind task requires a fresh session and cannot continue from an earlier task (--after)");
        }
        if opts.blind && role.is_some_and(|r| !r.takes_tasks()) {
            return refused("a blind task must be assigned to a task-taking role, not a standing seat");
        }
        self.ledger.atomic(|| {
            let giver = match caller {
                Caller::Member(member) => Some(member.id),
                Caller::Person => None,
            };
            let target = self.ledger.member_by_name(project.id, member)?;
            if opts.blind {
                if let Some(target) = &target {
                    if target.standing() || !target.role.takes_tasks() {
                        return refused("a blind task must be assigned to a task-taking member, not a standing seat");
                    }
                    self.refuse_blind_resume_runner(None, target)?;
                }
            }
            let to = target.as_ref().map(|to| to.id);
            // Given to the backup while its member rested, it is the same task all the same.
            let backup = match to {
                Some(to) => self.ledger.backup_of(to)?.map(|backup| backup.id),
                None => None,
            };
            if let (Some(target_member), Some(wanted_role)) = (&target, role) {
                if target_member.role.effective() != wanted_role.effective() {
                    return refused(format!(
                        "{name} does not hold the {} role (omit role to assign directly to {name}, or omit recipient to \
                         route by role)",
                        wanted_role.word(),
                        name = target_member.name
                    ));
                }
            }
            if target.as_ref().is_some_and(|m| m.role.effective() == MemberRole::Architect)
                || role.is_some_and(|r| r.effective() == MemberRole::Architect)
            {
                self.lead(caller, project, "give out a task")?;
                self.refuse_if_architect_rules_conflict()?;
            }
            let parent = self.feature_for(caller, opts.for_feature)?;
            let same = self.ledger.tasks(project.id)?.into_iter().find(|task| {
                task.title == title.trim()
                    && text::written_with(&task.brief, brief.trim())
                    && task.given_by == giver
                    && task.parent_feature_id == parent
                    && to.is_some()
                    && (task.assignee == to || task.first_given_to == to || backup.is_some() && task.assignee == backup)
                    && !matches!(
                        task.state,
                        TaskState::Backlog | TaskState::Finished | TaskState::Checked | TaskState::Cancelled
                    )
            });
            if let Some(same) = same {
                let holder = self.party_name(Party::Member(same.assignee.unwrap_or_default()))?;
                let state = held_words(same.state, &holder);
                let moved = if holder == member { String::new() } else { format!(", given to {holder} since") };
                return refused(format!(
                    "{} is this task, from you, with this title and brief{moved} ({state}). Nothing new was made",
                    task_label(same.id)
                ));
            }
            let task =
                self.task_written(caller, project, title, brief, opts.needs, opts.checks, parent, opts.blind)?;
            if continue_from.is_some() {
                self.ledger.task_set_continue_from(task.id, continue_from)?;
            }
            self.step("a task written, not yet given");
            let giving = if continue_from.is_some() { Giving::Continuation } else { Giving::Ordinary };
            let (task, member, _) = self.may_assign_inner(caller, project, task.id, member, giving)?;
            let _ = role;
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
    /// Validates `after_task_id` is in this project, not cancelled, and held by an active taking
    /// member matching any requested `role`, or (itself, or the task it continues) still waiting in
    /// line for a taking role's slot; auto-serializes via `needs` (adding `after_task_id` — unless
    /// already finished/checked with a `partial` or `blocked` outcome — plus any unfinished task
    /// already continuing from it) and dispatches through the unified slot scheduler.
    /// One after a task nobody holds yet waits, nobody's, until that task is accepted: it then
    /// follows whoever ran it ([`Board::accepted`]). `for_feature`: as [`Board::task_new_with_needs`].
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
        for_feature: Option<i64>,
    ) -> Result<Task, BoardError> {
        self.task_new_after_with_options(
            caller,
            project,
            title,
            brief,
            after_task_id,
            role,
            TaskNewOptions { needs, for_feature, ..Default::default() },
        )
    }

    /// [`Board::task_new_after`], supporting optional non-blocking `checks` and rejecting `blind: true`
    /// (a blind task always requires a fresh session, never `--after`, `B2`).
    #[allow(clippy::too_many_arguments, reason = "continuation task creation with role and TaskNewOptions")]
    pub fn task_new_after_with_options(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        after_task_id: i64,
        role: Option<MemberRole>,
        opts: TaskNewOptions<'_>,
    ) -> Result<Task, BoardError> {
        self.lead(caller, project, "give out a task")?;
        if opts.blind {
            return refused("a blind task requires a fresh session and cannot continue from an earlier task (--after)");
        }
        if let Some(wanted) = role {
            require_selectable_role(wanted)?;
        }
        self.ledger.atomic(|| {
            let prev = self.task_in(project, after_task_id).map_err(|error| match error {
                BoardError::NotFound(message) => BoardError::NotFound(format!("{message} (if deleted, start a fresh task)")),
                other => other,
            })?;
            let prev_label = task_label(prev.id);
            if prev.state == TaskState::Cancelled {
                return refused(format!(
                    "{prev_label} was cancelled; start a fresh task instead of continuing after {prev_label}"
                ));
            }
            // Nobody's yet, waiting after a routed task in line: the task its session comes from.
            let source = self.session_from(project, prev.clone())?;
            let mut all_needs: Vec<i64> = opts.needs.to_vec();
            let prev_finished_short =
                matches!(prev.state, TaskState::Finished | TaskState::Checked) && !prev.satisfies_need();
            if !prev_finished_short && !all_needs.contains(&prev.id) {
                all_needs.push(prev.id);
            }
            let continuing = self.ledger.tasks_continuing_from(project.id, prev.id)?;
            for earlier_followup in &continuing {
                if !all_needs.contains(&earlier_followup.id) {
                    all_needs.push(earlier_followup.id);
                }
            }
            let Some(assignee_id) = source.assignee else {
                let route = match source.route {
                    Some(route) if source.state == TaskState::Lined => route,
                    _ => {
                        return refused(format!(
                            "{prev_label} has no team member assigned; continuing after a task needs one assigned to a \
                             taking member"
                        ))
                    }
                };
                let waits_for = Self::route_words(&route);
                if route.role.coordinates() {
                    return refused(format!(
                        "{prev_label} waits for the {waits_for}; continuing after a task continues a task-taking \
                         member's session"
                    ));
                }
                if let Some(wanted) = role.filter(|wanted| wanted.effective() != route.role.effective()) {
                    return refused(format!("{prev_label} waits for the {waits_for}, not a {}", wanted.name()));
                }
                if route.role.effective() == MemberRole::Architect {
                    self.refuse_if_architect_rules_conflict()?;
                }
                // The same task asked for again (a retry): the one already in line after it stands.
                let giver = match caller {
                    Caller::Member(member) => Some(member.id),
                    Caller::Person => None,
                };
                let parent = self.feature_for(caller, opts.for_feature)?;
                let same = continuing.iter().find(|task| {
                    task.title == title.trim()
                        && text::written_with(&task.brief, brief.trim())
                        && task.given_by == giver
                        && task.parent_feature_id == parent
                        && !matches!(
                            task.state,
                            TaskState::Backlog | TaskState::Finished | TaskState::Checked | TaskState::Cancelled
                        )
                });
                if let Some(same) = same {
                    let state = match same.assignee {
                        Some(id) => held_words(same.state, &self.party_name(Party::Member(id))?),
                        None => format!("it waits in line behind {prev_label}"),
                    };
                    return refused(format!(
                        "{} is this task, from you, with this title and brief ({state}). Nothing new was made",
                        task_label(same.id)
                    ));
                }
                let task = self.task_written(caller, project, title, brief, &all_needs, opts.checks, parent, false)?;
                self.ledger.task_set_continue_from(task.id, Some(prev.id))?;
                self.ledger.task_line_up(task.id, self.now())?;
                return self.reread(task.id);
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
                    "{prev_label} belongs to {}, a {}; continuing after a task continues a task-taking member's session",
                    member.name,
                    member.role.name()
                ));
            }
            if let Some(wanted) = role {
                if member.role.effective() != wanted.effective() {
                    return refused(format!(
                        "{} (from {prev_label}) is a {}, not a {}",
                        member.name,
                        member.role.effective().name(),
                        wanted.name()
                    ));
                }
            }
            if member.role.effective() == MemberRole::Architect {
                self.refuse_if_architect_rules_conflict()?;
            }
            let next_opts = TaskNewOptions { needs: &all_needs, ..opts };
            self.task_new_given_continuing(
                caller,
                project,
                title,
                brief,
                &member.name,
                role,
                next_opts,
                Some(prev.id),
            )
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
        self.task_new_routed_with_needs(caller, project, title, brief, role, Some(asked), &[], None)
    }

    /// A task written and given by role (and tier, when `role.has_tier()`) with optional
    /// prerequisite tasks (`--needs`, `ARCH-21`). Supports tier-less roles (`lead`, `designer`).
    /// A tiered role given with no tier goes to the one tier its members hold; with none held,
    /// or two or more, the tier must be named. `for_feature`: as [`Board::task_new_with_needs`].
    #[allow(clippy::too_many_arguments, reason = "routed task creation parameters with optional dependencies")]
    pub fn task_new_routed_with_needs(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        role: MemberRole,
        asked: Option<Tier>,
        needs: &[i64],
        for_feature: Option<i64>,
    ) -> Result<Task, BoardError> {
        self.task_new_routed_with_options(
            caller,
            project,
            title,
            brief,
            role,
            asked,
            TaskNewOptions { needs, for_feature, ..Default::default() },
        )
    }

    /// [`Board::task_new_routed_with_needs`], supporting optional non-blocking `checks` and
    /// persisted `blind` isolation (rejecting standing/Lead/Counsel routes when `blind == true`).
    #[allow(clippy::too_many_arguments, reason = "routed task creation with role, tier, and TaskNewOptions")]
    pub fn task_new_routed_with_options(
        &self,
        caller: &Caller,
        project: &Project,
        title: &str,
        brief: &str,
        role: MemberRole,
        asked: Option<Tier>,
        opts: TaskNewOptions<'_>,
    ) -> Result<Task, BoardError> {
        self.lead(caller, project, "give out a task")?;
        require_selectable_role(role)?;
        if opts.blind && !role.takes_tasks() {
            return refused("a blind task must be assigned to a task-taking role, not a standing seat");
        }
        if !role.holds_work() {
            return refused(format!("a task cannot be given by role to a {}", role.name()));
        }
        if role.effective() == MemberRole::Architect {
            self.refuse_if_architect_rules_conflict()?;
        }
        if role == MemberRole::Lead {
            match caller {
                Caller::Member(giver) if giver.standing() && giver.role == MemberRole::Chief => {}
                Caller::Person => {
                    return refused("a feature is the Chief's to give: tell the Chief what you want built");
                }
                Caller::Member(_) => {
                    return refused("a lead gives tasks to workers; only the Chief gives features to a lead");
                }
            }
        }
        if !role.has_tier() && asked.is_some() {
            return refused(format!("a {}'s task has no tier: give it with role {} alone", role.name(), role.word()));
        }
        self.ledger.atomic(|| {
            // No tier named for a tiered role: the one tier its members hold, when they hold one.
            let asked = match asked {
                None if role.has_tier() => match self.sole_tier_of(project.id, role)? {
                    Some(sole) => Some(sole),
                    None => return refused("name the tier too (critical, complex, standard or light)"),
                },
                asked => asked,
            };
            let route = self.route_for(project.id, role, asked)?;
            let giver = match caller {
                Caller::Member(member) => Some(member.id),
                Caller::Person => None,
            };
            let parent = self.feature_for(caller, opts.for_feature)?;
            let same = self.ledger.tasks(project.id)?.into_iter().find(|task| {
                task.title == title.trim()
                    && text::written_with(&task.brief, brief.trim())
                    && task.given_by == giver
                    && task.parent_feature_id == parent
                    && task.route.is_some_and(|was| {
                        was.role.effective() == role.effective()
                            && (!role.has_tier() || was.asked.or(was.tier) == asked)
                    })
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
            let task = self.task_written(caller, project, title, brief, opts.needs, opts.checks, parent, opts.blind)?;
            self.ledger.task_set_route(task.id, Some(route))?;
            let blocked = !self.ledger.task_dependencies_unfinished(task.id)?.is_empty();
            if blocked {
                if opts.blind {
                    let holders = self.holders(project.id, route.role, route.tier)?;
                    if !holders.is_empty() && holders.iter().all(|h| self.member_blocks_blind(h)) {
                        return self.refuse_blind_resume_runner(None, &holders[0]).map(|()| unreachable!());
                    }
                }
                self.ledger.task_line_up(task.id, self.now())?;
                return self.reread(task.id);
            }
            let task = self.reread(task.id)?;
            match self.free_member_for_blind(project.id, &route, opts.blind)? {
                (Some(member), _) => self.assigned_as_one(caller, &task, &member),
                (None, Some(blocked_runner)) => {
                    // The resolved free runner (primary or resting-primary's backup) has resume
                    // args and no other clean free runner exists: roll back cleanly instead of
                    // stranding a blind task (`B2` / T-1500).
                    self.refuse_blind_resume_runner(None, &blocked_runner)?;
                    unreachable!()
                }
                (None, None) => {
                    if opts.blind {
                        let holders = self.holders(project.id, route.role, route.tier)?;
                        if !holders.is_empty() && holders.iter().all(|h| self.member_blocks_blind(h)) {
                            self.refuse_blind_resume_runner(None, &holders[0])?;
                        }
                    }
                    // Its slot is empty, or its member stopped/busy: it waits in the slot's line.
                    self.ledger.task_line_up(task.id, self.now())?;
                    self.reread(task.id)
                }
            }
        })
    }

    /// The one tier `role` is held at in the project, by however many of its members: `None`
    /// when no member holds `role`, or its members hold it at two tiers or more. A backup, and a
    /// member that left, hold no tier.
    fn sole_tier_of(&self, project_id: i64, role: MemberRole) -> Result<Option<Tier>, BoardError> {
        let effective = role.effective();
        let mut tiers: Vec<Tier> = self
            .ledger
            .members(project_id)?
            .iter()
            .flat_map(Member::slots)
            .filter(|(held, _)| *held == effective)
            .filter_map(|(_, tier)| tier)
            .collect();
        tiers.sort_unstable();
        tiers.dedup();
        Ok(match tiers.as_slice() {
            [sole] => Some(*sole),
            _ => None,
        })
    }

    /// The task whose session `task` continues: itself when someone holds it or it is routed;
    /// else, nobody's yet, the task it continues (`--after`), up the line to one that is.
    pub(super) fn session_from(&self, project: &Project, mut task: Task) -> Result<Task, BoardError> {
        let mut walked = std::collections::HashSet::from([task.id]);
        while task.assignee.is_none() && task.route.is_none() {
            let Some(up) = task.continue_from_task_id.filter(|up| walked.insert(*up)) else { break };
            task = self.task_in(project, up)?;
        }
        Ok(task)
    }

    /// "complex reviewers" or "leads" (tier-less): the members a route names.
    pub fn route_words(route: &Route) -> String {
        let role = route.role.effective();
        match route.tier {
            Some(tier) => format!("{} {}s", tier.word(), role.word()),
            None => format!("{}s", role.word()),
        }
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
            sweep_project = Some(dep.project_id);
        }
        if let Some(project_id) = sweep_project {
            self.dispatch_all_free_slots(project_id)?;
        }
        Ok(())
    }

    /// Who owns a piece of work: whoever hears what comes of it (its result, a question,
    /// that its worker forgot to report, was not reached, or its harness failed) and decides
    /// on it. The coordinator that gave the task, while it is a coordinator of the project
    /// still; with none such, the project's Chief. The one place that says so.
    ///
    /// A task a lead holds is its feature: it answers to the project's Chief, and never to the
    /// lead itself, whoever opened it. The Chief's own work answers to the person.
    pub fn owner_of(&self, task: &Task) -> Result<Party, BoardError> {
        let held_by_coordinator = match task.assignee {
            Some(holder) => self.ledger.member(holder)?.filter(|member| member.standing() && member.role.coordinates()),
            None => None,
        };
        if let Some(holder) = held_by_coordinator {
            if holder.role == MemberRole::Chief {
                return Ok(Party::Person);
            }
            return Ok(Party::Member(self.chief_of(task.project_id)?.id));
        }
        if let Some(giver) = task.given_by {
            let still_coordinates = self
                .ledger
                .members(task.project_id)?
                .into_iter()
                .any(|member| member.id == giver && member.standing() && member.role.coordinates());
            if still_coordinates {
                return Ok(Party::Member(giver));
            }
        }
        Ok(Party::Member(self.chief_of(task.project_id)?.id))
    }

    /// Whether a message's writer is whoever leads a member: the person, or the one the member
    /// answers to. A line from them is a new reason to tell a member that has not read.
    pub fn leads_it(&self, member: &Member, from: Party) -> Result<bool, BoardError> {
        Ok(from == Party::Person || from == self.answers_to(member, None)?)
    }

    /// Who a member answers to: a worker to the owner of the work it is about (`task`, or
    /// with none the task it holds ([`Board::held_task`]), or with none of that the project's
    /// Chief); a lead to the Chief; the Chief and Counsel to the person.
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
            None => Ok(Party::Member(self.chief_of(member.project_id)?.id)),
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
        let (task, member, _) = self.may_assign_inner(caller, project, task_id, member, Giving::Ordinary)?;
        Ok((task, member))
    }

    /// Whether a task held for a usage or credit limit may be given to another member (QM-05,
    /// QM-A32): a queued, working or waiting task whose current assignee's own fact on it is
    /// `held` or `blocked` (never another member's, nor one on other work or on no task; a rate
    /// or model pause is none), given by the person or the coordinator that owns it, to a
    /// worker that is neither that assignee, a backup nor a lead. A busy worker may be named:
    /// the task waits at the end of its line. Returns the task as recorded (its
    /// `assignee` is the member it is held on), the member named, and the held member's fact
    /// (a blocked one names its stage).
    ///
    /// Nothing is changed, and no stop is begun, joined or awaited. It stays eligible while the
    /// hold's own stop is still ending, while a stage for it is pending, and once it was
    /// blocked: under the board's turn the host checks the stop, and gives the task on only
    /// through the staged handoff, after the hold's stop is confirmed ([`Board::move_held_task`],
    /// which checks all of this again; [`Board::block_held_move`] when it is not). Never through
    /// [`Board::assigned`], which refuses it; [`Board::may_assign`] still refuses any task given
    /// out.
    pub fn may_assign_held(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
    ) -> Result<(Task, Member, Refusal), BoardError> {
        match self.may_assign_inner(caller, project, task_id, member, Giving::Held)? {
            (task, member, Some(fact)) => Ok((task, member, fact)),
            // `Giving::Held` finds the fact or refuses.
            (task, _, None) => refused(format!("{} is not on hold", task_label(task.id))),
        }
    }

    /// The current assignee's own usage or credit fact on `task`, while the task is given out
    /// (queued, working or waiting) and the fact is `held` or `blocked` (QM-05). Never another
    /// member's fact, nor one on other work or on no task; a rate or model pause is none.
    fn held_fact(&self, task: &Task) -> Result<Option<Refusal>, BoardError> {
        let Some(holder) = task.assignee else {
            return Ok(None);
        };
        if !matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting) {
            return Ok(None);
        }
        Ok(self
            .ledger
            .refusal(holder, Some(task.id))?
            .filter(|fact| matches!(fact.coverage, RefusalCoverage::Held(_) | RefusalCoverage::Blocked)))
    }

    /// [`Board::may_assign_inner`]'s arm for a task given out: the held member's fact, for
    /// whoever owns the task. What it refuses says where the task stands instead.
    fn held_to_give(&self, caller: &Caller, task: &Task) -> Result<Refusal, BoardError> {
        let label = task_label(task.id);
        let holder = match task.assignee {
            Some(holder) if matches!(task.state, TaskState::Queued | TaskState::Working | TaskState::Waiting) => holder,
            _ => return refused(format!("{label} is not on hold: it is {}", state_word(task.state))),
        };
        // Whoever gave it decides, as for a task in line.
        self.owns(caller, task, "give out")?;
        if let Some(fact) = self.held_fact(task)? {
            return Ok(fact);
        }
        let name = |id| self.party_name(Party::Member(id));
        let holder_name = name(holder)?;
        if let Some(Refusal { coverage: RefusalCoverage::Moving, to_member_id: Some(to), .. }) =
            self.ledger.refusal(holder, Some(task.id))?
        {
            return refused(format!("{label} is being moved from {holder_name} to {}", name(to)?));
        }
        let state = match task.state {
            TaskState::Waiting => format!("{holder_name} waits for an answer"),
            state => held_words(state, &holder_name),
        };
        // Moved to its holder already: the `moved` fact is the member's it was moved from.
        let moved_from = self
            .ledger
            .task_refusal(task.id)?
            .filter(|fact| fact.member_id != holder && matches!(fact.coverage, RefusalCoverage::Moved(_)));
        if let Some(origin) = moved_from {
            return refused(format!(
                "{label} was moved from {} to {holder_name} already, and is not on hold: {state}",
                name(origin.member_id)?
            ));
        }
        refused(format!("{label} is already given out, and not on hold for a usage or credit limit: {state}"))
    }

    /// [`Board::may_assign`], [`Board::may_assign_held`], or for a continuation, as `giving`
    /// says. With a held task, also the held member's fact.
    fn may_assign_inner(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
        giving: Giving,
    ) -> Result<(Task, Member, Option<Refusal>), BoardError> {
        self.lead(caller, project, "give out a task")?;
        let task = self.task_in(project, task_id)?;
        let held = match (giving, task.state) {
            (Giving::Held, _) => Some(self.held_to_give(caller, &task)?),
            (_, TaskState::Backlog) => None,
            // One waiting in line is given again, to another worker, by whoever gave it.
            (_, TaskState::Lined) => {
                self.owns(caller, &task, "give out")?;
                None
            }
            _ => return refused(format!("{} is already given out", task_label(task.id))),
        };
        let member = self
            .ledger
            .member_by_name(project.id, member)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {member}")))?;
        if let Some(fact) = &held {
            let label = task_label(task.id);
            let holder = self.party_name(Party::Member(fact.member_id))?;
            // Its own member resumes it with a fresh launch; its backup takes it by the board's move.
            if member.id == fact.member_id {
                return refused(format!("Use Try again to resume {label} on @{holder}"));
            }
            if member.backup_of == Some(fact.member_id) {
                return refused(format!(
                    "@{} is @{holder}'s backup: use Move to backup to move {label} to it",
                    member.name
                ));
            }
            if member.role == MemberRole::Lead {
                return refused(format!(
                    "{label} is a worker's task on hold: it is given to another worker, not to a lead"
                ));
            }
        }
        let allow_taking_backup = giving == Giving::Continuation;
        if let Some(of) = member.backup_of.filter(|_| !(allow_taking_backup && member.role.takes_tasks())) {
            let of = self.party_name(Party::Member(of))?;
            return refused(format!(
                "{} is a backup: it takes {of}'s tasks only when the board moves one to it, as {of} cannot run it. Give it to {of}",
                member.name
            ));
        }
        if task.blind == Some(true) && (member.standing() || !member.role.takes_tasks()) {
            return refused("a blind task must be assigned to a task-taking member, not a standing seat");
        }
        match member.role {
            // A feature is the Chief's alone to give; the human talks only to Chief and Counsel.
            MemberRole::Lead => match caller {
                Caller::Member(giver) if giver.standing() && giver.role == MemberRole::Chief => {}
                Caller::Person => {
                    return refused("a feature is the Chief's to give: tell the Chief what you want built");
                }
                Caller::Member(_) => {
                    return refused("a lead gives its tasks to workers; only the Chief gives features to a lead");
                }
            },
            MemberRole::Chief => return refused("a task is given to a worker or to a lead; the Chief gives tasks out"),
            MemberRole::Counsel => {
                return refused("a task cannot be given to Counsel: Counsel is the person's read-only advisor")
            }
            // A role that takes tasks.
            _ => {}
        }
        // Refuse assigning or reassigning a task into the combined Architect / Advisor role while
        // global rules conflict; tasks already assigned to Architect / Advisor stay allowed.
        let already_architect = task
            .assignee
            .map(|id| self.ledger.member(id))
            .transpose()?
            .flatten()
            .is_some_and(|current| current.role.effective() == MemberRole::Architect);
        if !already_architect && member.role.effective() == MemberRole::Architect {
            self.refuse_if_architect_rules_conflict()?;
        }
        // Moved to the line it is in already: it keeps its place.
        if task.state == TaskState::Lined && task.assignee == Some(member.id) {
            return refused(format!(
                "{} is already in line for {}; it keeps its place",
                task_label(task.id),
                member.name
            ));
        }
        Ok((task, member, held))
    }

    /// Pure-ledger pre-validation shared by the host (`assign_exhausted`) and
    /// [`Board::may_assign_exhausted`]: checks caller role, task existence/ownership, `Queued`
    /// state with no prior result, active taking holder, absence of QM-05 provider refusals,
    /// absence of unproven stops, and whether a previously blocked `BCC-01` stage on
    /// `(holder, task)` now has a proven stop.
    ///
    /// `holder.stopped == true` is refused unless a proven blocked `BCC-01` stage exists for
    /// `(holder, task)` (allowing `team stop` -> retry `task assign` recovery without restarting).
    pub fn exhausted_holder(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
    ) -> Result<(Task, Member, Option<ProvenBlockedExhausted>), BoardError> {
        self.exhausted_holder_inner(caller, project, task_id, false)
    }

    fn proven_blocked_exhausted_stage(
        &self,
        task_id: i64,
        holder_id: i64,
    ) -> Result<Option<ProvenBlockedExhausted>, BoardError> {
        let Some(staged) = self.ledger.pending_handoff_get(task_id)? else {
            return Ok(None);
        };
        if !staged.blocked || staged.from_member != holder_id {
            return Ok(None);
        }
        let Some(proof) = ExhaustedDispatch::from_handoff_why(&staged.why) else {
            return Ok(None);
        };
        let Some(stop) = self
            .ledger
            .latest_stop(holder_id, Some(task_id))?
            .filter(|stop| Some(stop.id) == staged.protection_id && stop.proven_at_ms.is_some())
        else {
            return Ok(None);
        };
        Ok(Some((proof, staged.stage_id, stop.run)))
    }

    fn exhausted_holder_inner(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        allow_stopped_active_retry: bool,
    ) -> Result<(Task, Member, Option<ProvenBlockedExhausted>), BoardError> {
        self.lead(caller, project, "give out a task")?;
        let task = self.task_in(project, task_id)?;
        let label = task_label(task.id);
        self.owns(caller, &task, "give out")?;
        if task.state != TaskState::Queued {
            return refused(format!(
                "{label} is {} and cannot be reassigned as an exhausted delivery",
                state_word(task.state)
            ));
        }
        if task.result.is_some() {
            return refused(format!("{label} already has earlier work reported and cannot be reassigned as unread"));
        }
        let Some(holder_id) = task.assignee else {
            return refused(format!("{label} has no assignee"));
        };
        let Some(holder) = self.ledger.member(holder_id)? else {
            return refused(format!("{label}'s assignee is no longer on this board"));
        };
        if holder.left {
            return refused(format!("@{} has left the team", holder.name));
        }
        if !holder.role.takes_tasks() {
            return refused(format!("{label} is @{}'s feature, not a worker's task", holder.name));
        }
        // QM-05 boundary: quota and credit holds stay on their held-task reassignment rules.
        if let Some(fact) = self.ledger.refusal(holder.id, Some(task.id))? {
            let why = match fact.coverage {
                RefusalCoverage::Moving => {
                    format!("{label} is being moved off @{} and cannot be reassigned yet", holder.name)
                }
                _ => format!("{label} is on hold on @{} and stays on the held-task move rules", holder.name),
            };
            return refused(why);
        }
        if self.ledger.stop_unproven(holder.id, Some(task.id))? {
            return refused(format!(
                "{label} cannot be reassigned: @{}'s previous terminal stop is not confirmed",
                holder.name
            ));
        }
        let proven_blocked = self.proven_blocked_exhausted_stage(task.id, holder.id)?;
        if holder.stopped && !allow_stopped_active_retry && proven_blocked.is_none() {
            return refused(format!(
                "@{} is stopped; start @{} instead of reassigning {label}",
                holder.name, holder.name
            ));
        }
        Ok((task, holder, proven_blocked))
    }

    /// Whether a proven-exhausted, unread, non-quota `Queued` task may be reassigned to another
    /// eligible worker (`BCC-01`). Nothing is changed; the host retires any live terminal behind
    /// `StopGuard` before committing via [`Board::move_exhausted_task`].
    pub fn may_assign_exhausted(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
        proof: ExhaustedDispatch,
    ) -> Result<(Task, Member, Member, Message), BoardError> {
        self.may_assign_exhausted_inner(caller, project, task_id, member, proof, None, false)
    }

    #[allow(
        clippy::too_many_arguments,
        reason = "internal validation shared by may_assign_exhausted and move_exhausted_task"
    )]
    fn may_assign_exhausted_inner(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
        proof: ExhaustedDispatch,
        active_stage: Option<i64>,
        allow_stopped_active_retry: bool,
    ) -> Result<(Task, Member, Member, Message), BoardError> {
        let (task, holder, proven_blocked) =
            self.exhausted_holder_inner(caller, project, task_id, allow_stopped_active_retry)?;
        let label = task_label(task.id);
        if active_stage.is_none() {
            if let Some(staged) = self.ledger.pending_handoff_get(task.id)? {
                if !staged.blocked {
                    return refused(format!("{label} already has a handoff in progress"));
                }
                if proven_blocked.is_none() {
                    return refused(format!("{label} awaits recovery for a blocked handoff"));
                }
            }
        }
        let require_told = match proof {
            ExhaustedDispatch::Telling(GaveUp::Stuck | GaveUp::NotRead) | ExhaustedDispatch::StartFailed => true,
            ExhaustedDispatch::BoardLink => false,
            ExhaustedDispatch::Telling(GaveUp::Stopped | GaveUp::NotStarted | GaveUp::Unconfirmed) => {
                return refused(format!("{label} does not have a live telling exhaustion proof"));
            }
        };
        let instructions = self.ledger.task_instructions(task.id)?;
        let sole = match instructions.as_slice() {
            [sole] if sole.to == Party::Member(holder.id) && sole.read_at_ms.is_none() => sole.clone(),
            _ => return refused(format!("{label} is no longer a single unread dispatch to @{}", holder.name)),
        };
        if require_told && !(task.told && sole.said_unreached) {
            return refused(format!("{label}'s automatic delivery to @{} is not exhausted yet", holder.name));
        }
        let holder_party = Party::Member(holder.id);
        let history = self.task_history(&task)?;
        // Exclude `Party::Board` audit notes (written read on prior BCC-01 reassignments) so a
        // task reassigned `w1 -> w2 -> w1` that gets stuck again on `w1` is not falsely blocked.
        if history.iter().any(|msg| {
            msg.from == holder_party || (msg.to == holder_party && msg.from != Party::Board && msg.read_at_ms.is_some())
        }) {
            return refused(format!(
                "{label} already has read messages or activity from @{} and cannot be reassigned as unread",
                holder.name
            ));
        }
        let to = self
            .ledger
            .member_by_name(project.id, member)?
            .filter(|m| !m.left)
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {member}")))?;
        if to.id == holder.id {
            return refused(format!("{label} is already assigned to @{}", holder.name));
        }
        if to.backup_of == Some(holder.id) {
            return refused(format!(
                "@{} is @{}'s backup: use Move to backup to move {label} to it",
                to.name, holder.name
            ));
        }
        if let Some(of) = to.backup_of {
            let of = self.party_name(Party::Member(of))?;
            return refused(format!(
                "{} is a backup: it takes {of}'s tasks only when the board moves one to it, as {of} cannot run it. Give it to {of}",
                to.name
            ));
        }
        match to.role {
            MemberRole::Lead => {
                return refused(format!("{label} is a worker's task: it is given to another worker, not to a lead"));
            }
            MemberRole::Chief => {
                return refused("a task is given to a worker or to a lead; the Chief gives tasks out");
            }
            MemberRole::Counsel => {
                return refused("a task cannot be given to Counsel: Counsel is the person's read-only advisor");
            }
            role if !role.takes_tasks() => {
                return refused(format!("a task cannot be given to a {}", role.name()));
            }
            _ => {}
        }
        if holder.role.effective() != MemberRole::Architect && to.role.effective() == MemberRole::Architect {
            self.refuse_if_architect_rules_conflict()?;
        }
        Ok((task, holder, to, sole))
    }

    /// Commits reassignment of a proven-exhausted, unread `Queued` task to another eligible worker
    /// (`BCC-01`), in one atomic transaction.
    ///
    /// Verifies `staged` ([`ExhaustedStage`]): when a live terminal was detached or a previously
    /// blocked stop was joined, requires that `stage_id` is the current non-blocked pending
    /// handoff bound to `run` with `run`'s stop proven and no unproven stop on `(holder, task)`,
    /// and finishes the stage as [`HandoffOutcome::Moved`] in the same transaction. When
    /// [`ExhaustedStage::None`], requires no pending handoff and no unproven stop.
    pub fn move_exhausted_task(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
        proof: ExhaustedDispatch,
        staged: ExhaustedStage<'_>,
    ) -> Result<Task, BoardError> {
        self.ledger.atomic(|| {
            let (active_stage, allow_stopped_retry) = match staged {
                ExhaustedStage::None => (None, false),
                ExhaustedStage::Live { stage_id, .. } => (Some(stage_id), false),
                ExhaustedStage::ProvenRetry { stage_id, .. } => (Some(stage_id), true),
            };
            let (task, holder, to, sole) = self.may_assign_exhausted_inner(
                caller,
                project,
                task_id,
                member,
                proof,
                active_stage,
                allow_stopped_retry,
            )?;
            let label = task_label(task.id);
            match staged {
                ExhaustedStage::Live { stage_id, run } | ExhaustedStage::ProvenRetry { stage_id, run } => {
                    let stale = || refused(format!("{label}'s move is no longer the one asked for: nothing was done"));
                    if run.member_id != holder.id || run.task_id != Some(task.id) {
                        return stale();
                    }
                    let Some(handoff) = self.ledger.pending_handoff_get(task.id)? else {
                        return stale();
                    };
                    if handoff.stage_id != stage_id
                        || handoff.from_member != holder.id
                        || handoff.to_member != to.id
                        || handoff.asked_by != caller.party()
                        || handoff.after_turn
                        || handoff.blocked
                        || (allow_stopped_retry && ExhaustedDispatch::from_handoff_why(&handoff.why) != Some(proof))
                    {
                        return stale();
                    }
                    let Some(stop) = self
                        .ledger
                        .latest_stop(holder.id, Some(task.id))?
                        .filter(|stop| stop.run == *run && handoff.protection_id == Some(stop.id))
                    else {
                        return stale();
                    };
                    if stop.proven_at_ms.is_none() {
                        return refused(format!(
                            "{label} was not moved: @{}'s terminal did not confirm its stop",
                            holder.name
                        ));
                    }
                }
                ExhaustedStage::None => {
                    if self.ledger.pending_handoff_get(task.id)?.is_some() {
                        return refused(format!("{label} already has a handoff pending"));
                    }
                }
            }
            let now = self.now();
            let owner = self.owner_of(&task)?;
            // Fold any unread non-Board follow-up notes addressed to `holder` on this task into
            // `task.brief` (`unread_for_member` already excludes withheld messages). For persisted
            // `--blind` tasks (`B2`), NEVER fold prior-holder follow-up notes into `task.brief` so
            // the next holder receives ONLY the original neutral brief.
            let unread_for_task: Vec<Message> = self
                .ledger
                .unread_for_member(holder.id)?
                .into_iter()
                .filter(|msg| msg.task_id == Some(task.id))
                .collect();
            if task.blind != Some(true) {
                let mut brief = task.brief.clone();
                for msg in &unread_for_task {
                    if msg.kind == MessageKind::Note && msg.from != Party::Board {
                        let who = self.writer_name(msg.from)?;
                        brief = text::brief_told(&brief, &who, &msg.body);
                    }
                }
                if brief != task.brief {
                    self.ledger.task_set_brief(task.id, &brief)?;
                }
            }
            // Retire `sole` and those unread follow-up messages with `Withheld::Replaced` and
            // `said_unreached = false` — NOT `mark_read` — so `read_at_ms` stays `None` truthfully
            // and `is_move_record` (`handover.rs`) never misclassifies this as a mid-work move.
            self.ledger.message_set_withheld(sole.id, Some(Withheld::Replaced))?;
            self.ledger.message_set_said_unreached(sole.id, false)?;
            for msg in &unread_for_task {
                if msg.id != sole.id {
                    self.ledger.message_set_withheld(msg.id, Some(Withheld::Replaced))?;
                    self.ledger.message_set_said_unreached(msg.id, false)?;
                }
            }
            self.ledger.conversation_archive_one(holder.id, task.id, now, false)?;
            self.ledger.reminder_clear(holder.id, Some(task.id))?;
            if task.route.is_some() {
                self.ledger.task_set_route(task.id, None)?;
            }
            self.new_round(task.id)?;
            // Put `task` into `Lined` first so `assigned_as_one`'s `slot_is_free(&to)` does not
            // count `task` itself as holding `to`'s slot after `task_set_assignee`.
            self.ledger.task_line_up(task.id, now)?;
            let task = self.reread(task.id)?;
            let moved = self.assigned_as_one(caller, &task, &to)?;
            let there = if moved.state == TaskState::Queued {
                let runner = moved
                    .assignee
                    .map(|id| self.party_name(Party::Member(id)))
                    .transpose()?
                    .unwrap_or_else(|| to.name.clone());
                format!("It is given to @{runner}.")
            } else {
                format!("It waits in @{}'s line.", to.name)
            };
            let line = format!(
                "{label} is reassigned from @{} to @{}, as {} asked: automatic delivery to @{} was exhausted before it was read. {there}",
                holder.name,
                to.name,
                self.writer_name(caller.party())?,
                holder.name,
            );
            // Read Board audit note on task history: `sole.withheld == Some(Withheld::Replaced)`
            // keeps `is_move_record` false so `given_body` never treats this as a QM-05 move.
            let record = self.send(
                &NewMessage {
                    project_id: task.project_id,
                    to: Party::Member(holder.id),
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Note,
                    body: &line,
                    reply_to: Some(sole.id),
                    subject_member_id: Some(holder.id),
                },
                now,
            )?;
            self.ledger.mark_read(&[record.id], now)?;
            // Notify member coordinator ONLY if `owner != caller.party()` (never person; no echo).
            if matches!(owner, Party::Member(_)) && owner != caller.party() {
                self.send(
                    &NewMessage {
                        project_id: task.project_id,
                        to: owner,
                        from: Party::Board,
                        task_id: Some(task.id),
                        kind: MessageKind::Note,
                        body: &line,
                        reply_to: None,
                        subject_member_id: Some(holder.id),
                    },
                    now,
                )?;
            }
            // Free `holder`'s slot and dispatch the next FIFO lined task if any.
            self.dispatch_next_for_slot_but(holder.id, Some(task.id))?;
            if let Some(stage_id) = active_stage {
                self.ledger.pending_handoff_finish(task.id, stage_id, HandoffOutcome::Moved, None, now)?;
            }
            self.reread(task.id)
        })
    }

    /// Records that a task was given to a member by name, and writes the task into the
    /// member's inbox. Given by name, it is that member's: whatever slot it waited for, it has
    /// none now. While a task it needs is unfinished, it waits in the member's line, given to
    /// nobody (`ARCH-21`). While the member rests it goes to the member's free backup, or waits
    /// in the member's line; a continuation always waits for its member. Once under way it is
    /// never moved to a backup by the board. A task held for a usage or credit limit is
    /// refused, before any change: it is given on only through the staged handoff (QM-05). One
    /// moved to its line by such a handoff, given on from there, ends that move's fact.
    pub fn assigned(&self, caller: &Caller, task: &Task, member: &Member) -> Result<Task, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| {
            let current = self.reread(task.id)?;
            if let Some(fact) = self.held_fact(&current)? {
                return refused(format!(
                    "{} is on hold on {}: it is given to another member only once its stop is confirmed",
                    task_label(task.id),
                    self.party_name(Party::Member(fact.member_id))?
                ));
            }
            if !matches!(current.state, TaskState::Backlog | TaskState::Lined) {
                return refused(format!("{} is already given out", task_label(task.id)));
            }
            // Given on again from the line it was moved to, a task leaves that move behind: the
            // fact of the member it was moved from ends (QM-05 step 5). Its brief still comes from
            // its history ([`Board::given_body`]).
            if self.ledger.task_refusal(task.id)?.is_some_and(|fact| matches!(fact.coverage, RefusalCoverage::Moved(_)))
            {
                self.ledger.task_refusals_end(task.id)?;
            }
            if let Some(prev) = current.assignee.filter(|&prev| prev != member.id) {
                self.ledger.reminder_clear(prev, Some(task.id))?;
            }
            if task.route.is_some() {
                self.ledger.task_set_route(task.id, None)?;
            }
            let task = self.reread(task.id)?;
            self.assigned_as_one(caller, &task, member)
        })
    }

    fn assigned_as_one(&self, caller: &Caller, task: &Task, member: &Member) -> Result<Task, BoardError> {
        // Every work-holding slot (Lead, or taking primary + backup) runs one active task at a time.
        // If busy, or its member rests with no backup to run it, or the task needs one unfinished,
        // park the new task in FIFO `Lined` order on `member`; otherwise give it now, to the backup
        // while `member` rests.
        let now = self.now();
        // Re-read `member` fresh inside the atomic transaction so any concurrent `MemberChange`
        // that added conversation/resume flags is observed before assigning a blind task (`B2`).
        let fresh_member = self.ledger.member(member.id)?.unwrap_or_else(|| member.clone());
        let label = task_label(task.id);
        if task.blind == Some(true) {
            self.refuse_blind_resume_runner(Some(&label), &fresh_member)?;
        }
        // A task given to a lead is a feature of its own, the Chief's (only the Chief gives one):
        // part of no other lead's feature, and no other lead's to cancel.
        if fresh_member.role == MemberRole::Lead {
            if task.parent_feature_id.is_some() {
                self.ledger.task_set_parent_feature(task.id, None)?;
            }
            if let Caller::Member(chief) = caller {
                if task.given_by.is_some_and(|giver| giver != chief.id) {
                    self.ledger.task_set_given_by(task.id, Some(chief.id))?;
                }
            }
        }
        self.ledger.task_set_assignee(task.id, Some(fresh_member.id), now)?;
        let blocked = !self.ledger.task_dependencies_unfinished(task.id)?.is_empty();
        let runner = if !blocked && self.slot_is_free(&fresh_member)? {
            self.named_runner(task, &fresh_member, now)?
        } else {
            None
        };
        let Some(runner) = runner else {
            self.ledger.task_line_up(task.id, now)?;
            return self.reread(task.id);
        };
        if task.blind == Some(true) {
            self.refuse_blind_resume_runner(Some(&label), &runner)?;
        }
        if runner.id != fresh_member.id {
            self.ledger.task_set_assignee(task.id, Some(runner.id), now)?;
        }
        let task = self.reread(task.id)?;
        self.given_now(&task, &runner, caller.party())
    }

    /// A task goes to its member now: given, and written into the member's inbox, from
    /// whoever gave it.
    pub(super) fn given_now(&self, task: &Task, member: &Member, from: Party) -> Result<Task, BoardError> {
        let now = self.now();
        self.ledger.task_set_state(task.id, TaskState::Queued, now)?;
        self.send(
            &NewMessage {
                project_id: task.project_id,
                to: Party::Member(member.id),
                from,
                task_id: Some(task.id),
                kind: MessageKind::Task,
                body: &self.given_body(task)?,
                reply_to: None,
                subject_member_id: None,
            },
            now,
        )?;
        self.reread(task.id)
    }

    /// What a member is given of a task: the task itself and, when it was sent back to whoever
    /// held it before, the latest note that sent it back: the defect it still carries
    /// (`T-125 F-06`).
    pub(super) fn given_body(&self, task: &Task) -> Result<String, BoardError> {
        // Blind tasks emit ONLY their neutral brief — never prior worker messages, rework/refusal
        // context, `checks` IDs, or sibling/prior task history across initial dispatch, retries,
        // held recovery, failover, and reassignment (`B2`).
        if task.blind == Some(true) {
            return Ok(text::task_body(&task_label(task.id), &task.title, &task.brief));
        }
        let instructions = self.ledger.task_instructions(task.id)?;
        // Given on from a member it was held on, by whoever asked, and given nobody since but the
        // member it is given now (in line, or given on from the line): the move's own re-brief,
        // the same as one given at once is given (QM-05). It says what was told and decided
        // before. A task never given before has no such move to look for.
        if !instructions.is_empty() {
            if let Some(moved) = self.held_move_of(task)? {
                let since = moved.given_since.as_slice();
                if since.is_empty() || (since.len() == 1 && Some(since[0]) == task.assignee) {
                    return self.held_moved_brief(task, &moved.from, moved.record);
                }
            }
        }
        let mut body = text::task_body(&task_label(task.id), &task.title, &task.brief);
        // Each member's first instruction is the task as given to it; any later one sent it back.
        let mut given_to = std::collections::HashSet::new();
        let mut latest = None;
        for told in instructions {
            if let Party::Member(to) = told.to {
                if !given_to.insert(to) {
                    latest = Some(told.body);
                }
            }
        }
        if let Some(note) = latest {
            body.push_str(&text::sent_back_before(&note));
        }
        let current_assignee = self.ledger.task(task.id)?.and_then(|t| t.assignee);
        for question in self.ledger.unanswered_questions_on_task(task.id)? {
            if let Party::Member(asker_id) = question.from {
                if Some(asker_id) == current_assignee {
                    continue;
                }
                if let Some(asker) = self.ledger.member(asker_id)?.filter(|m| m.role == MemberRole::Lead) {
                    body.push_str(&text::open_question_before(
                        &cf_proto::board::message_label(question.id),
                        &asker.name,
                        &question.body,
                    ));
                }
            }
        }
        Ok(body)
    }

    /// Dispatches at most one next unblocked FIFO task for `member_id`'s slot (and sweeps any
    /// newly eligible waiting slots in the project) strictly honoring `slot_is_free` (`A2-01`).
    pub(super) fn give_next_in_line(&self, member_id: i64) -> Result<(), BoardError> {
        let Some(member) = self.ledger.member(member_id)?.filter(|member| member.role.holds_work()) else {
            return Ok(());
        };
        self.dispatch_all_free_slots(member.project_id)
    }

    /// A member reports its task's result. The result goes to whoever owns the work
    /// ([`Board::owner_of`]).
    pub fn task_finish(&self, caller: &Caller, task_id: Option<i64>, result: &str) -> Result<Task, BoardError> {
        self.task_finish_with_outcome(caller, task_id, result, None)
    }

    /// [`Board::task_finish`], recording an explicit structured execution outcome (`TO-02`;
    /// defaults to [`TaskOutcome::Success`] when `None`). Never infers outcome from `result`.
    pub fn task_finish_with_outcome(
        &self,
        caller: &Caller,
        task_id: Option<i64>,
        result: &str,
        outcome: Option<TaskOutcome>,
    ) -> Result<Task, BoardError> {
        self.task_finish_with_memory(caller, task_id, result, outcome, None)
    }

    /// [`Board::task_finish_with_outcome`], optionally saving a structured CF4 Memory contribution
    /// inside the exact same atomic transaction (`[OE-06]`). Any invalid memory contribution aborts
    /// the entire finish with zero state change.
    pub fn task_finish_with_memory(
        &self,
        caller: &Caller,
        task_id: Option<i64>,
        result: &str,
        outcome: Option<TaskOutcome>,
        memory: Option<&MemoryContribution>,
    ) -> Result<Task, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.task_finish_as_one(caller, task_id, result, outcome, memory))
    }

    fn task_finish_as_one(
        &self,
        caller: &Caller,
        task_id: Option<i64>,
        result: &str,
        outcome: Option<TaskOutcome>,
        memory: Option<&MemoryContribution>,
    ) -> Result<Task, BoardError> {
        if memory.is_some() && matches!(caller, Caller::Member(m) if m.role.is_counsel()) {
            return Err(BoardError::NotAllowed("Counsel cannot publish to project memory".to_owned()));
        }
        let Caller::Member(member) = caller else {
            return refused("a task is finished by the team member that holds it");
        };
        if result.trim().is_empty() {
            return refused("say what the result is");
        }
        let task_id = self.resolve_scoped_task(member, task_id)?;
        let task = match task_id {
            Some(id) => self.ledger.task(id)?,
            None => self.the_one_meant(member, "name the one you finish by its task id")?,
        };
        let Some(task) = task.filter(|task| task.assignee == Some(member.id)) else {
            return Err(BoardError::NotFound(if member.role == MemberRole::Chief {
                "the Chief holds no task to finish. To tell the user something, write to the user instead".to_owned()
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
        // Validate any optional memory contribution completely BEFORE mutating task state (`[OE-06]`).
        let prepared_memory = memory
            .map(|contrib| {
                self.prepare_task_memory_contribution(caller, task.project_id, MemoryOrigin::Finish, contrib)
            })
            .transpose()?;
        let now = self.now();
        // Prevent silently closing a task when mid-turn follow-up messages (`say --task` notes or
        // answers to the member's question) are still unread for this task (`A1`).
        let task_unread: Vec<_> =
            self.ledger.unread_for_member(member.id)?.into_iter().filter(|m| m.task_id == Some(task.id)).collect();
        let unread_followups: Vec<String> = task_unread
            .iter()
            .filter(|m| matches!(m.kind, MessageKind::Note | MessageKind::Answer))
            .map(|m| cf_proto::board::message_label(m.id))
            .collect();
        if !unread_followups.is_empty() {
            let label = task_label(task.id);
            let ids = unread_followups.join(", ");
            let message = if unread_followups.len() == 1 {
                format!(
                    "{label} has 1 unread message ({ids}) — read your inbox before finishing so you do not miss follow-up instructions"
                )
            } else {
                format!(
                    "{label} has {} unread messages ({ids}) — read your inbox before finishing. Notes are delivered one per turn: after reading the first note, end your turn without calling task finish so the next note arrives cleanly",
                    unread_followups.len(),
                )
            };
            return Err(BoardError::UnreadBeforeFinish(message));
        }
        // Only clear unread board reminders (`Nudge`) so a concurrent rework instruction (`Task`)
        // is never swallowed silently (`T-132 #1`).
        let nudge_ids: Vec<i64> = task_unread.iter().filter(|m| m.kind == MessageKind::Nudge).map(|m| m.id).collect();
        self.ledger.mark_read(&nudge_ids, now)?;
        let recorded_outcome = outcome.unwrap_or(TaskOutcome::Success);
        self.ledger.task_set_result(task.id, result.trim(), now)?;
        self.ledger.task_set_outcome(task.id, Some(recorded_outcome), now)?;
        // A coordinator's explicit finish is the feature's: it is finished, and the coordinator
        // is free for its next at once. A worker's is a report, for whoever gave it to accept.
        let reported = if is_feature { TaskState::Finished } else { TaskState::Done };
        self.ledger.task_set_state(task.id, reported, now)?;
        if let Some(prepared) = &prepared_memory {
            self.persist_prepared_memory(prepared, task.id, recorded_outcome, now)?;
        }
        if is_feature {
            self.refresh_held_notes(&[&task], now)?;
            // Nobody is brought a question about it any more: its asker is done with it (`T-378`).
            self.ledger.mark_task_questions_read_by_members(task.id, now)?;
        }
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
                    text::feature_result_body_with_outcome(
                        &task_label(task.id),
                        &member.name,
                        result.trim(),
                        recorded_outcome,
                    )
                } else {
                    text::result_body_with_outcome(&task_label(task.id), result.trim(), recorded_outcome)
                },
                reply_to: None,
                subject_member_id: None,
            },
            now,
        )?;
        if is_feature {
            if recorded_outcome == TaskOutcome::Success {
                self.refresh_held_notes_about(task.id, now)?;
                self.release_unblocked_dependents(task.id)?;
            } else {
                self.notify_outcome_held(&task, recorded_outcome, true, now)?;
            }
            self.dispatch_all_free_slots(task.project_id)?;
        }
        self.reread(task.id)
    }

    /// The task a member's finish or question that names none is about: the one in its hand,
    /// for a member that takes tasks the task of the terminal it calls from. A lead with a
    /// feature sent back to it beside another names which one: which is not guessed: the
    /// refusal says `name_it`, and the `command` for each.
    pub(super) fn the_one_meant(&self, member: &Member, name_it: &str) -> Result<Option<Task>, BoardError> {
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
        refused(format!("{} holds {} open; {name_it}", member.name, text::and_list(&names)))
    }

    /// Whether a task is a lead's feature: the task a lead holds.
    fn a_leads(&self, task: &Task) -> Result<Option<Member>, BoardError> {
        Ok(match task.assignee {
            Some(holder) => {
                self.ledger.member(holder)?.filter(|member| member.standing() && member.role == MemberRole::Lead)
            }
            None => None,
        })
    }

    /// The Chief records what it verified itself of a lead's finished feature: the feature is
    /// checked. Nothing is written to the person: the Chief tells the user itself, in its own
    /// terminal. A check by whoever made the change is not
    /// independent: the lead's own feature is not its to check.
    pub fn task_check(&self, caller: &Caller, project: &Project, task_id: i64, what: &str) -> Result<Task, BoardError> {
        self.task_check_with_outcome(caller, project, task_id, what, None)
    }

    /// [`Board::task_check`], optionally confirming or overriding the feature's execution outcome
    /// (`TO-02`). Leaving `outcome` `None` preserves what the lead reported (defaulting legacy
    /// `None` to [`TaskOutcome::Success`]).
    pub fn task_check_with_outcome(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        what: &str,
        outcome: Option<TaskOutcome>,
    ) -> Result<Task, BoardError> {
        self.task_check_with_memory(caller, project, task_id, what, outcome, None)
    }

    /// [`Board::task_check_with_outcome`], optionally saving a structured CF4 Memory contribution
    /// inside the exact same atomic transaction (`[OE-06]`). Any invalid memory contribution aborts
    /// the entire check with zero state change.
    pub fn task_check_with_memory(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        what: &str,
        outcome: Option<TaskOutcome>,
        memory: Option<&MemoryContribution>,
    ) -> Result<Task, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.task_check_as_one(caller, project, task_id, what, outcome, memory))
    }

    fn task_check_as_one(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        what: &str,
        outcome: Option<TaskOutcome>,
        memory: Option<&MemoryContribution>,
    ) -> Result<Task, BoardError> {
        if memory.is_some() && matches!(caller, Caller::Member(m) if m.role.is_counsel()) {
            return Err(BoardError::NotAllowed("Counsel cannot publish to project memory".to_owned()));
        }
        self.lead(caller, project, "check a feature")?;
        let task = self.task_in(project, task_id)?;
        let label = task_label(task.id);
        let Some(lead) = self.a_leads(&task)? else {
            return refused(format!("{label} is not a lead's feature; a task's result is accepted, not checked"));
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
        // Validate any optional memory contribution completely BEFORE mutating task state (`[OE-06]`).
        let prepared_memory = memory
            .map(|contrib| self.prepare_task_memory_contribution(caller, project.id, MemoryOrigin::Check, contrib))
            .transpose()?;
        let now = self.now();
        let prev_outcome = task.effective_outcome();
        let final_outcome = outcome.unwrap_or(prev_outcome);
        self.ledger.task_set_outcome(task.id, Some(final_outcome), now)?;
        self.ledger.task_set_check(task.id, Some((what, caller.party())), now)?;
        self.ledger.task_set_state(task.id, TaskState::Checked, now)?;
        if let Some(prepared) = &prepared_memory {
            self.persist_prepared_memory(prepared, task.id, final_outcome, now)?;
        }
        self.refresh_held_notes(&[&task], now)?;
        self.ledger.mark_task_questions_read_by_members(task.id, now)?;
        if final_outcome == TaskOutcome::Success {
            self.refresh_held_notes_about(task.id, now)?;
            self.release_unblocked_dependents(task.id)?;
            self.dispatch_all_free_slots(task.project_id)?;
        } else {
            self.notify_outcome_held(&task, final_outcome, prev_outcome != final_outcome, now)?;
        }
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
                    "{label} was finished by its lead, {}; a feature is checked, not accepted. Check it \
                     with what you verified yourself, and how; or send it back for rework with the defect, \
                     and how to see it",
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
        self.accepted_with_outcome(task_id, None)
    }

    /// [`Board::accepted`], optionally confirming or overriding the worker's reported outcome
    /// (`TO-02`). Leaving `outcome` `None` preserves what the worker reported (defaulting legacy
    /// `None` to [`TaskOutcome::Success`]).
    pub fn accepted_with_outcome(&self, task_id: i64, outcome: Option<TaskOutcome>) -> Result<Task, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.accepted_as_one(task_id, outcome))
    }

    /// Ending the work also ends its operation and any reserved reply. Its
    /// execution protection belongs to the run, even after the task is gone.
    fn end_task_attempt(&self, task_id: i64) -> Result<(), BoardError> {
        if let Some(stage) = self.ledger.pending_handoff_get(task_id)? {
            self.ledger.pending_handoff_discard(task_id, stage.stage_id)?;
        }
        self.ledger.task_refusals_end(task_id)?;
        Ok(())
    }

    fn accepted_as_one(&self, task_id: i64, outcome: Option<TaskOutcome>) -> Result<Task, BoardError> {
        let now = self.now();
        self.end_task_attempt(task_id)?;
        let before = self.reread(task_id)?;
        let final_outcome = outcome.unwrap_or_else(|| before.effective_outcome());
        self.ledger.task_set_outcome(task_id, Some(final_outcome), now)?;
        self.ledger.task_set_state(task_id, TaskState::Finished, now)?;
        // Nobody is brought a question about it any more: its asker is done with it (`T-378`).
        self.ledger.mark_task_questions_read_by_members(task_id, now)?;
        // Archive the task's conversation in `earlier_conversations` for `--after` reuse and Worker History (`A2-04`).
        self.ledger.conversation_archive_for_task(task_id, now, false)?;
        let task = self.reread(task_id)?;
        self.refresh_held_notes(&[&task], now)?;
        // Clear any leftover unread messages scoped to this accepted task so they never linger in
        // `unread` counts or leak into a subsequent task's terminal (`A1`).
        if let Some(assignee) = task.assignee {
            self.ledger.mark_task_messages_read(assignee, task.id, now)?;
            self.ledger.reminder_clear(assignee, Some(task.id))?;
            // What waits to continue it follows whoever ran it last, a backup it moved to included:
            // that member's archived session is the one continued (`A2-04`).
            if self.ledger.member(assignee)?.is_some_and(|runner| !runner.left) {
                for next in self.ledger.tasks_continuing_from(task.project_id, task.id)? {
                    if next.state == TaskState::Lined && next.assignee != Some(assignee) {
                        self.ledger.task_set_assignee(next.id, Some(assignee), now)?;
                    }
                }
            }
        }
        // Release dependents only on Success; hold and notify owners on Partial/Blocked (`TO-02`).
        // Always sweep free slots in FIFO order so unrelated lined tasks still dispatch.
        if final_outcome == TaskOutcome::Success {
            self.refresh_held_notes_about(task.id, now)?;
            self.release_unblocked_dependents(task_id)?;
        } else {
            self.notify_outcome_held(&task, final_outcome, true, now)?;
        }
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
        if task.blind == Some(true) {
            return refused(format!(
                "{label} is a blind task and cannot be reworked with prior conclusions; open a separate informed task \
                 instead"
            ));
        }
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
                    "{label} is not finished by its lead, {name}, yet; to tell it something, write to @{name}",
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
        self.ledger.task_set_outcome(task.id, None, now)?;
        let body = match &lead {
            Some(lead) => {
                // Out of its hand: the feature the lead holds now stays as it is.
                self.ledger.task_set_state(task.id, TaskState::Reopened, now)?;
                self.ledger.task_set_check(task.id, None, now)?;
                let in_hand = self.ledger.open_task_of(lead.id)?.map(|task| task_label(task.id));
                text::feature_rework_body(&label, &self.party_name(caller.party())?, note.trim(), in_hand.as_deref())
            }
            None => {
                self.ledger.task_set_state(task.id, TaskState::Queued, now)?;
                text::rework_body(&label, note.trim())
            }
        };
        self.refresh_held_notes_about(task.id, now)?;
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
                subject_member_id: None,
            },
            now,
        )?;
        self.reread(task.id)
    }

    /// Cancels an unfinished task or feature (`ARCH-21`), and with a feature every task of it
    /// still unfinished (`parent_feature_id`), in one change. Allowed for the person, Chief, or a
    /// Lead (for tasks the Lead gave or the Lead's own feature). A feature cancelled before is
    /// cancelled again for its tasks left unfinished, and refused once none is. Frees the slots
    /// they held and clears what waits unread on them. Returns the task, and the feature's tasks
    /// cancelled with it, oldest first.
    pub fn task_cancel(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        reason: Option<&str>,
    ) -> Result<(Task, Vec<Task>), BoardError> {
        self.ledger.atomic(|| self.task_cancel_as_one(caller, project, task_id, reason))
    }

    /// What a cancel of `task_id` cancels with it, oldest first: every task not finished yet under
    /// it (`parent_feature_id`), at any depth, so that nothing unfinished is left under anything
    /// cancelled. Followed down through each task cancelled, now or before; never into one
    /// finished, nor into one a lead holds: a feature of its own (given to it before its link was
    /// cleared on giving), left whole. Each task is looked at once: links in a circle end.
    pub fn cancel_scope(&self, project: &Project, task_id: i64) -> Result<Vec<Task>, BoardError> {
        let mut scope = Vec::new();
        let mut seen = std::collections::HashSet::from([task_id]);
        let mut under = vec![task_id];
        while let Some(parent) = under.pop() {
            for child in self.ledger.tasks_of_feature(project.id, parent)? {
                if !seen.insert(child.id) {
                    continue;
                }
                if let Some(holder) = child.assignee {
                    if self.ledger.member(holder)?.is_some_and(|member| member.role == MemberRole::Lead) {
                        continue;
                    }
                }
                match child.state {
                    TaskState::Finished | TaskState::Checked => {}
                    TaskState::Cancelled => under.push(child.id),
                    _ => {
                        under.push(child.id);
                        scope.push(child);
                    }
                }
            }
        }
        scope.sort_by_key(|task| task.id);
        Ok(scope)
    }

    fn is_held_prereq(task: Task) -> bool {
        matches!(task.state, TaskState::Finished | TaskState::Checked | TaskState::Cancelled) && !task.satisfies_need()
    }

    pub(super) fn waiting_dependents(&self, task_id: i64) -> Result<Vec<String>, BoardError> {
        let mut waiting = Vec::new();
        for id in self.ledger.task_dependents_of(task_id)? {
            if self.ledger.task(id)?.is_some_and(|task| {
                !matches!(task.state, TaskState::Finished | TaskState::Checked | TaskState::Cancelled)
            }) {
                waiting.push(task_label(id));
            }
        }
        Ok(waiting)
    }

    /// Pre-dispatch (`Backlog` or `Lined`) dependents of `task_id` grouped by each dependent's
    /// owner, in deterministic order.
    fn waiting_dependents_by_owner(&self, task_id: i64) -> Result<Vec<(Party, Vec<String>)>, BoardError> {
        let mut groups: Vec<(Party, Vec<String>)> = Vec::new();
        for id in self.ledger.task_dependents_of(task_id)? {
            let Some(dep) = self.ledger.task(id)? else { continue };
            if !matches!(dep.state, TaskState::Backlog | TaskState::Lined) {
                continue;
            }
            let owner = self.owner_of(&dep)?;
            let label = task_label(dep.id);
            if let Some((_, list)) = groups.iter_mut().find(|(who, _)| *who == owner) {
                list.push(label);
            } else {
                groups.push((owner, vec![label]));
            }
        }
        Ok(groups)
    }

    /// Pre-dispatch (`Backlog` or `Lined`) dependents of `task_id` owned by `owner`, ordered by
    /// task id.
    pub(super) fn waiting_dependents_for_owner(&self, task_id: i64, owner: Party) -> Result<Vec<String>, BoardError> {
        let mut waiting = Vec::new();
        for id in self.ledger.task_dependents_of(task_id)? {
            let Some(dep) = self.ledger.task(id)? else { continue };
            if !matches!(dep.state, TaskState::Backlog | TaskState::Lined) {
                continue;
            }
            if self.owner_of(&dep)? == owner {
                waiting.push(task_label(dep.id));
            }
        }
        Ok(waiting)
    }

    /// Update an unread held-prerequisite warning (cancelled or non-success outcome) in place,
    /// including the copy being delivered. Return false when nothing still waits or the
    /// prerequisite no longer holds dependents, and the warning is retired instead.
    pub(super) fn refresh_held_note(&self, msg: &mut Message, now: u64) -> Result<bool, BoardError> {
        if msg.read_at_ms.is_some() {
            return Ok(true);
        }
        if Self::is_cancel_note(msg) {
            if let Some(id) = msg.task_id {
                let waiting = self.waiting_dependents(id)?;
                if !waiting.is_empty() {
                    let body = text::cancelled_still_needed_body(&task_label(id), &waiting);
                    if msg.body != body {
                        self.ledger.message_set_body(msg.id, &body)?;
                        msg.body = body;
                    }
                    return Ok(true);
                }
            }
            self.ledger.mark_read(&[msg.id], now)?;
            return Ok(false);
        }
        if Self::is_outcome_note(msg) {
            if let Some(id) = msg.task_id {
                if let Some(prereq) = self.ledger.task(id)? {
                    let outcome = prereq.effective_outcome();
                    if matches!(prereq.state, TaskState::Finished | TaskState::Checked)
                        && outcome != TaskOutcome::Success
                    {
                        let waiting = self.waiting_dependents_for_owner(id, msg.to)?;
                        if !waiting.is_empty() {
                            let body = text::outcome_still_needed_body(&task_label(id), outcome, &waiting);
                            if msg.body != body {
                                self.ledger.message_set_body(msg.id, &body)?;
                                msg.body = body;
                            }
                            return Ok(true);
                        }
                    }
                }
            }
            self.ledger.mark_read(&[msg.id], now)?;
            return Ok(false);
        }
        Ok(true)
    }

    /// The tasks in `newly` have just finished, been checked or been cancelled. Update each
    /// held prerequisite's warning (cancelled or non-success outcome) once.
    fn refresh_held_notes(&self, newly: &[&Task], now: u64) -> Result<(), BoardError> {
        let mut seen: std::collections::HashSet<_> = newly.iter().map(|one| one.id).collect();
        for one in newly {
            for id in self.ledger.task_dependencies_of(one.id)? {
                if !seen.insert(id) || !self.ledger.task(id)?.is_some_and(Self::is_held_prereq) {
                    continue;
                }
                self.refresh_held_notes_about(id, now)?;
            }
        }
        Ok(())
    }

    /// Each unread held-prerequisite warning for `prereq_id`, written again for what waits on it
    /// now, or retired once nothing does or the prerequisite is no longer holding dependents.
    fn refresh_held_notes_about(&self, prereq_id: i64, now: u64) -> Result<(), BoardError> {
        for mut msg in self.ledger.task_messages(prereq_id)? {
            self.refresh_held_note(&mut msg, now)?;
        }
        Ok(())
    }

    /// Ensures the owner(s) of any pre-dispatch dependents waiting on `prereq` (finished/checked
    /// with non-success `outcome`) hold an up-to-date durable notice (`TO-02`). Refreshes any
    /// existing unread notice in place; sends a fresh one when none is unread (unless
    /// `!always_notify` and the latest notice to that owner already carries the same body).
    fn notify_outcome_held(
        &self,
        prereq: &Task,
        outcome: TaskOutcome,
        always_notify: bool,
        now: u64,
    ) -> Result<(), BoardError> {
        self.refresh_held_notes_about(prereq.id, now)?;
        let existing = self.ledger.task_messages(prereq.id)?;
        let label = task_label(prereq.id);
        for (owner, waiting) in self.waiting_dependents_by_owner(prereq.id)? {
            let body = text::outcome_still_needed_body(&label, outcome, &waiting);
            let has_unread =
                existing.iter().any(|m| m.to == owner && m.read_at_ms.is_none() && Self::is_outcome_note(m));
            if has_unread {
                continue;
            }
            if !always_notify {
                let latest = existing.iter().rev().find(|m| m.to == owner && Self::is_outcome_note(m));
                if latest.is_some_and(|m| m.body == body) {
                    continue;
                }
            }
            self.send(
                &NewMessage {
                    project_id: prereq.project_id,
                    to: owner,
                    from: Party::Board,
                    task_id: Some(prereq.id),
                    kind: MessageKind::Note,
                    body: &body,
                    reply_to: None,
                    subject_member_id: prereq.assignee,
                },
                now,
            )?;
        }
        Ok(())
    }

    fn task_cancel_as_one(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        reason: Option<&str>,
    ) -> Result<(Task, Vec<Task>), BoardError> {
        self.lead(caller, project, "cancel a task")?;
        let task = self.task_in(project, task_id)?;
        let label = task_label(task.id);
        match caller {
            Caller::Person => {}
            Caller::Member(m) if m.role == MemberRole::Chief => {}
            Caller::Member(lead) if lead.role == MemberRole::Lead => {
                if task.given_by != Some(lead.id) && task.assignee != Some(lead.id) {
                    return Err(BoardError::NotAllowed(format!(
                        "only the user, the Chief, or the lead who owns {label} may cancel it"
                    )));
                }
            }
            Caller::Member(_) => {
                return Err(BoardError::NotAllowed("only coordinators or the user may cancel a task".to_owned()))
            }
        }
        let cascaded = self.cancel_scope(project, task.id)?;
        let before = task.state == TaskState::Cancelled;
        if matches!(task.state, TaskState::Finished | TaskState::Checked) || before && cascaded.is_empty() {
            return refused(format!("{label} is already {} and cannot be cancelled", state_word(task.state)));
        }
        let now = self.now();
        let why_trimmed = reason.map(str::trim).filter(|s| !s.is_empty());
        // Every one of them cancelled before any is looked at again: a `--needs` between tasks
        // of the feature leaves nothing waiting.
        if !before {
            if let Some(why) = why_trimmed {
                self.ledger.task_set_result(task.id, &format!("Cancelled: {why}"), now)?;
            }
            self.ledger.task_set_state(task.id, TaskState::Cancelled, now)?;
        }
        for child in &cascaded {
            if let Some(result) = &child.result {
                self.ledger.task_set_result(child.id, &format!("{result}\n\n[Cancelled with {label}]"), now)?;
            }
            self.ledger.task_set_state(child.id, TaskState::Cancelled, now)?;
        }
        let newly: Vec<&Task> = (!before).then_some(&task).into_iter().chain(&cascaded).collect();
        // Nothing of them waits to be read by a team member, before the notes below are written.
        for one in &newly {
            self.ledger.task_set_outcome(one.id, None, now)?;
            self.end_task_attempt(one.id)?;
            self.ledger.conversation_archive_for_task(one.id, now, true)?;
            self.ledger.mark_task_messages_read_by_members(one.id, now)?;
            self.refresh_held_notes_about(one.id, now)?;
            self.ledger.reminder_clear_for_task(one.id)?;
        }
        self.refresh_held_notes(&newly, now)?;
        // Tell the owner when a cancelled task still blocks `--needs` dependents (`A2-01`).
        for one in &newly {
            let waiting_deps = self.waiting_dependents(one.id)?;
            if !waiting_deps.is_empty() {
                let owner = self.owner_of(one)?;
                let note = text::cancelled_still_needed_body(&task_label(one.id), &waiting_deps);
                self.send(
                    &NewMessage {
                        project_id: project.id,
                        to: owner,
                        from: Party::Board,
                        task_id: Some(one.id),
                        kind: MessageKind::Note,
                        body: &note,
                        reply_to: None,
                        subject_member_id: one.assignee,
                    },
                    now,
                )?;
            }
        }
        // A cancel is told once: to the lead that holds it, and to its owner; never to whoever
        // cancelled it.
        let mut told: Vec<Party> = self.a_leads(&task)?.map(|lead| Party::Member(lead.id)).into_iter().collect();
        told.push(self.owner_of(&task)?);
        told.dedup();
        told.retain(|to| *to != caller.party());
        let names: Vec<String> = cascaded.iter().map(|child| task_label(child.id)).collect();
        let note = text::cancelled_body(&label, why_trimmed, &names, before);
        for to in told {
            self.send(
                &NewMessage {
                    project_id: project.id,
                    to,
                    from: Party::Board,
                    task_id: Some(task.id),
                    kind: MessageKind::Note,
                    body: &note,
                    reply_to: None,
                    subject_member_id: task.assignee,
                },
                now,
            )?;
        }
        // The slots they held are free: what waits for one is given now, once.
        if newly.iter().any(|one| one.assignee.is_some()) {
            self.dispatch_all_free_slots(project.id)?;
        }
        let cascaded = cascaded.iter().map(|child| self.reread(child.id)).collect::<Result<_, _>>()?;
        Ok((self.reread(task.id)?, cascaded))
    }

    /// Whether a terminal task (`finished`, `checked`, or `cancelled`) must stay on the board
    /// because an unfinished task still references it (`m-3576`: cancelled, partial, or blocked
    /// prerequisites cannot be deleted while needed by an unfinished task).
    fn finished_task_keep_reason(
        task: &Task,
        all_tasks: &[Task],
        deps_by_needed: &std::collections::HashMap<i64, Vec<i64>>,
    ) -> Option<String> {
        let is_terminal = |s: TaskState| matches!(s, TaskState::Finished | TaskState::Checked | TaskState::Cancelled);
        if !task.satisfies_need() {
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
                other.id != task.id && other.continue_from_task_id == Some(task.id) && !is_terminal(other.state)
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
            self.ledger.task_delete(task.id, self.now())?;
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
                    self.ledger.task_delete(task.id, self.now())?;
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
