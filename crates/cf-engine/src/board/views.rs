use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use cf_ledger::{Check, Member, MemberBlock, Message, Party, PendingHandoff, Project, Task};
use cf_ledger::{RefusalKind, RefusalProvenance, Resolution};
use cf_proto::board::{message_label, task_label, BOARD, PERSON};
use cf_proto::{
    Availability, CheckView, Coverage, LimitKind, LimitView, MessageKind, MessageView, OutcomeNeed, ProjectView,
    RetryKey, RouteView, SlotWait, TaskOutcome, TaskRefusalView, TaskState, TaskView,
};

use super::{Board, BoardError, Caller};

/// What a refused attempt is headed by, from what the host stored of it (`QM-07`): one set of
/// fixed words for each kind and scope. A model family's name, which only an adapter gives, is
/// kept; nothing else that was stored is passed on.
fn refusal_heading(kind: RefusalKind, stored: &str) -> String {
    let family = |name: &str| {
        (1..=24).contains(&name.len())
            && name.starts_with(|c: char| c.is_ascii_uppercase())
            && name.chars().all(|c| c.is_ascii_alphanumeric())
    };
    match kind {
        RefusalKind::Credit => "Out of credit".to_owned(),
        RefusalKind::Usage => match stored {
            "account quota reached" | "Account usage limit reached" => "Account usage limit reached".to_owned(),
            _ if stored.strip_suffix(" limit reached").is_some_and(family) => stored.to_owned(),
            _ => "Usage limit reached".to_owned(),
        },
    }
}

/// What a timed rest is, and its heading (`QM-07`), by the board's exact words for it. Its stored
/// reason is never shown: one the board does not recognise is only `legacy`.
fn rest_shown(reason: &str) -> (LimitKind, &'static str) {
    match reason {
        "model unavailable or moved" | "its model is unavailable or has been moved" => {
            (LimitKind::Model, "Model unavailable")
        }
        "repeated harness errors" => (LimitKind::Errors, "Paused after errors"),
        _ => (LimitKind::Legacy, "On hold"),
    }
}

fn limit_kind(kind: RefusalKind) -> LimitKind {
    match kind {
        RefusalKind::Usage => LimitKind::Usage,
        RefusalKind::Credit => LimitKind::Credit,
    }
}

/// A block's retry key as its view carries it (`QM-11`): its incident and version, which the
/// person's retry calls copy back verbatim. The member is the one the view is of.
pub fn retry_key_shown(block: &MemberBlock) -> RetryKey {
    let wire = |stored: i64| u64::try_from(stored).unwrap_or_default();
    RetryKey { incident: wire(block.incident), version: wire(block.version) }
}

/// A member's block as every reader sees it (`QM-15`): no provider text, and no action yet (the
/// host adds those for its reader).
fn blocked_shown(block: &MemberBlock) -> Availability {
    Availability::Blocked {
        kind: limit_kind(block.kind),
        key: retry_key_shown(block),
        task: block.task_id.map(task_label),
        since_ms: block.blocked_at_ms,
        retry_at_ms: block.scheduled.map(|schedule| schedule.at_ms),
        retrying: block.attempt.is_some(),
        actions: Vec::new(),
    }
}

/// The refused attempt `task` carries (`QM-07`, `QM-14`): while its assignee's block holds it,
/// that block's, held or with its staged reassignment (`stage`, moving, or not confirmed
/// stopped: blocked); else the latest reassignment away from a block onto its assignee now
/// (`moved`, the task's provenance, oldest first). Members by `name`.
fn refusal_shown(
    task: &Task,
    block: Option<&MemberBlock>,
    stage: Option<&PendingHandoff>,
    moved: &[RefusalProvenance],
    name: impl Fn(Party) -> String,
) -> Option<TaskRefusalView> {
    let member = |id| name(Party::Member(id));
    let held = block.and_then(|block| Some((block, block.tasks.iter().find(|held| held.task_id == task.id)?)));
    if let Some((block, held)) = held {
        let coverage = match stage.filter(|stage| stage.task_id == task.id && stage.from_member == block.member_id) {
            Some(stage) if stage.blocked => Coverage::Blocked { to: member(stage.to_member) },
            Some(stage) => Coverage::Moving { to: member(stage.to_member) },
            None => Coverage::Held { not_moved_to: held.not_moved_to.map(member) },
        };
        return Some(TaskRefusalView {
            member: member(block.member_id),
            heading: refusal_heading(block.kind, &block.heading),
            at_ms: held.interrupted_at_ms,
            coverage,
        });
    }
    let fact = moved.iter().rev().find(|fact| {
        fact.resolution == Resolution::Moved
            && fact.task_id == Some(task.id)
            && fact.to_member_id.is_some()
            && fact.to_member_id == task.assignee
    })?;
    Some(TaskRefusalView {
        member: member(fact.member_id),
        heading: refusal_heading(fact.kind, &fact.heading),
        at_ms: fact.at_ms,
        coverage: Coverage::Moved {
            to: fact.to_member_id.map(member).unwrap_or_default(),
            // A move an earlier build made of its own has no requester.
            by: (fact.by != Party::Board).then(|| name(fact.by)),
        },
    })
}

fn party_name_from_map(party: Party, members: &HashMap<i64, Member>) -> String {
    match party {
        Party::Person => PERSON.to_owned(),
        Party::Board => BOARD.to_owned(),
        Party::Member(id) => members.get(&id).map_or_else(|| format!("member-{id}"), |member| member.name.clone()),
    }
}

fn message_unreached(message: &Message) -> bool {
    message.said_unreached && message.read_at_ms.is_none() && message.withheld.is_none()
}

/// The revision shown of a message (`T-606`): of a draft waiting for the person's approval,
/// which the person approves as reviewed, and of one written again before it was approved.
fn revision_shown(message: &Message) -> Option<u32> {
    (message.withheld == Some(cf_proto::Withheld::Pending) || message.revision > 0).then_some(message.revision)
}

/// Whether `message` is the answer that unblocks `task`, waiting unread for `assignee`.
fn answers_waiting_task(message: &Message, task: &Task, assignee: i64) -> bool {
    message.kind == MessageKind::Answer
        && message.project_id == task.project_id
        && message.task_id == Some(task.id)
        && message.to == Party::Member(assignee)
        && message.read_at_ms.is_none()
        && message.withheld.is_none()
}

fn is_in_hand_task(state: TaskState) -> bool {
    matches!(state, TaskState::Queued | TaskState::Working | TaskState::Waiting | TaskState::Done)
}

/// Structured execution outcome shown on a task view (`TO-01`): present once reported/finished/checked.
fn task_outcome_shown(task: &Task) -> Option<TaskOutcome> {
    matches!(task.state, TaskState::Done | TaskState::Finished | TaskState::Checked).then(|| task.effective_outcome())
}

/// Of a pre-dispatch (`Backlog` or `Lined`) `task`'s `needs`, those cancelled (`BCC-04`) and those
/// finished/checked with a non-success outcome (`TO-01`); `info_of` gives each need's
/// `(state, effective_outcome)`, or `None` where it is gone.
fn held_needs(
    task: &Task,
    needs: &[i64],
    mut info_of: impl FnMut(i64) -> Result<Option<(TaskState, TaskOutcome)>, BoardError>,
) -> Result<(Vec<String>, Vec<OutcomeNeed>), BoardError> {
    if !matches!(task.state, TaskState::Backlog | TaskState::Lined) {
        return Ok((Vec::new(), Vec::new()));
    }
    let mut cancelled = Vec::new();
    let mut outcomes = Vec::new();
    for &need in needs {
        match info_of(need)? {
            Some((TaskState::Cancelled, _)) => cancelled.push(task_label(need)),
            Some((TaskState::Finished | TaskState::Checked, outcome)) if outcome != TaskOutcome::Success => {
                outcomes.push(OutcomeNeed { id: task_label(need), outcome });
            }
            _ => {}
        }
    }
    Ok((cancelled, outcomes))
}

fn route_view(route: cf_ledger::Route) -> RouteView {
    let effective = route.role.effective();
    RouteView {
        role: effective,
        tier: route.tier,
        asked: route.asked,
        stored_role: (route.role != effective).then_some(route.role),
    }
}

/// Why a `Lined` task has not started, by the one availability decision of each member that may
/// run it (`QM-15`): its assignee alone (a continuation or named work waits for its own member),
/// or every member holding its route. Nothing while one of them is free to take it (the task then
/// waits on something else) or its project is paused (the project says so). Otherwise what frees
/// it soonest: a busy member's work in hand, the earliest end of a rest, a block, a reservation, a Stop.
fn slot_wait_from(
    board: &Board,
    task: &Task,
    active_members: &[&Member],
    all_tasks: &[Task],
    mut availability: impl FnMut(&Member) -> Result<Availability, BoardError>,
) -> Result<Option<SlotWait>, BoardError> {
    if task.state != TaskState::Lined {
        return Ok(None);
    }
    let holders: Vec<&Member> = match (task.assignee, task.route) {
        (Some(id), _) => active_members.iter().copied().filter(|m| m.id == id).collect(),
        (None, Some(route)) => active_members.iter().copied().filter(|m| m.holds(route.role, route.tier)).collect(),
        (None, None) => Vec::new(),
    };
    if holders.is_empty() {
        return Ok(task.route.map(|_| SlotWait::Empty));
    }
    let in_hand = |member_id: i64| -> Vec<String> {
        all_tasks
            .iter()
            .filter(|t| t.id != task.id && t.assignee == Some(member_id) && is_in_hand_task(t.state))
            .map(|t| task_label(t.id))
            .collect()
    };
    let names = |members: &[&Member]| members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ");
    let (mut busy, mut holding, mut resting, mut blocked, mut stopped) =
        (Vec::new(), Vec::new(), Vec::new(), Vec::new(), Vec::new());
    let mut reserved = Vec::new();
    let mut resting_until: Option<u64> = None;
    for holder in holders {
        match availability(holder)? {
            Availability::Paused => return Ok(None),
            Availability::Stopped => stopped.push(holder),
            Availability::Blocked { .. } => blocked.push(holder),
            Availability::Resting { until_ms, .. } => {
                resting.push(holder);
                resting_until = Some(resting_until.map_or(until_ms, |was| was.min(until_ms)));
            }
            Availability::Stopping { task: stopping, .. } => {
                busy.push(holder);
                let mut held = in_hand(holder.id);
                if held.is_empty() {
                    held.extend(stopping);
                }
                holding.extend(held);
            }
            Availability::Available => {
                let held = in_hand(holder.id);
                if !held.is_empty() {
                    busy.push(holder);
                    holding.extend(held);
                } else if board.is_quota_reserved(holder) {
                    reserved.push(holder);
                } else {
                    return Ok(None);
                }
            }
        }
    }
    Ok(Some(if !busy.is_empty() {
        SlotWait::Busy { member: names(&busy), holding }
    } else if !resting.is_empty() {
        SlotWait::Resting { member: names(&resting), until_ms: resting_until }
    } else if !blocked.is_empty() {
        SlotWait::Blocked { member: names(&blocked) }
    } else if !reserved.is_empty() {
        SlotWait::QuotaThreshold { member: names(&reserved) }
    } else {
        SlotWait::Stopped { member: names(&stopped) }
    }))
}

impl Board {
    // How things are shown

    /// Whether `member` can be given work now (`QM-15`, `TEAM-5`): the one decision the scheduler
    /// routes by, a launch is checked against, and every client shows. The first that applies of:
    /// - `stopped`: the person stopped it (or it left the team);
    /// - `paused`: its project is archived, or closed as this host keeps it;
    /// - `blocked`: its own confirmed usage or credit exhaustion, until an authorized attempt
    ///   succeeds;
    /// - `stopping`: a stop or reassignment of its own that bars a launch, as this host knows it
    ///   now, or as the store keeps it (a staged reassignment of work in its hand, a run of its
    ///   terminals whose stop is not proven);
    /// - `resting`: a timed rest after an error that is no exhaustion;
    /// - else `available`.
    ///
    /// The host adds actions for each reader. The router checks spare capacity and quota
    /// reservations separately, so a reservation never interrupts a running task.
    /// Never call this with the host's terminal slots held, since the host's own state is
    /// read through [`Board::with_runtime_state`].
    pub fn availability(&self, member: &Member) -> Result<Availability, BoardError> {
        if member.stopped || member.left {
            return Ok(Availability::Stopped);
        }
        let runtime = self.runtime_state.as_ref().and_then(|state| state(member));
        let archived = self.ledger.project(member.project_id)?.is_none_or(|project| project.archived);
        if archived || matches!(runtime, Some(Availability::Paused)) {
            return Ok(Availability::Paused);
        }
        if let Some(block) = self.ledger.member_block(member.id)? {
            return Ok(blocked_shown(&block));
        }
        if let Some(stopping) = runtime.filter(|state| matches!(state, Availability::Stopping { .. })) {
            return Ok(stopping);
        }
        if let Some(stopping) = self.stopping_kept(member)? {
            return Ok(stopping);
        }
        Ok(match self.ledger.member_cooldown_active(member.id, self.now())? {
            Some(rest) => Availability::Resting { kind: rest_shown(&rest.reason).0, until_ms: rest.until_ms },
            None => Availability::Available,
        })
    }

    /// A stop or reassignment of `member`'s that bars a launch, as the store keeps it: a staged
    /// reassignment of a task in its hand, not yet made or given up; or a run of its own terminal,
    /// or of a task in its hand, whose stop is not proven.
    fn stopping_kept(&self, member: &Member) -> Result<Option<Availability>, BoardError> {
        let open = self.ledger.open_task_ids_of(member.id)?;
        for &task in &open {
            if let Some(stage) = self.ledger.pending_handoff_get(task)?.filter(|stage| stage.from_member == member.id) {
                let to = self.party_name(Party::Member(stage.to_member))?;
                return Ok(Some(Availability::Stopping { task: Some(task_label(task)), to: Some(to) }));
            }
        }
        if member.standing() && self.ledger.stop_unproven(member.id, None)? {
            return Ok(Some(Availability::Stopping { task: None, to: None }));
        }
        for task in open {
            if self.ledger.stop_unproven(member.id, Some(task))? {
                return Ok(Some(Availability::Stopping { task: Some(task_label(task)), to: None }));
            }
        }
        Ok(None)
    }

    /// The `Waiting` tasks among `tasks` whose answer already waits unread for their assignee
    /// (`AAD-04`): a hint only, the task turns `Working` when that answer is read. Looks at no
    /// message when none of them waits, and at each waiting assignee's unread ones once.
    fn answers_queued(&self, tasks: &[Task]) -> Result<HashSet<i64>, BoardError> {
        let mut queued = HashSet::new();
        let mut unread: HashMap<i64, Vec<Message>> = HashMap::new();
        for task in tasks.iter().filter(|task| task.state == TaskState::Waiting) {
            let Some(assignee) = task.assignee else { continue };
            let theirs = match unread.entry(assignee) {
                Entry::Occupied(seen) => seen.into_mut(),
                Entry::Vacant(slot) => slot.insert(self.ledger.unread_for_member(assignee)?),
            };
            if theirs.iter().any(|message| answers_waiting_task(message, task, assignee)) {
                queued.insert(task.id);
            }
        }
        Ok(queued)
    }

    pub fn party_name(&self, party: Party) -> Result<String, BoardError> {
        Ok(match party {
            Party::Person => PERSON.to_owned(),
            Party::Board => BOARD.to_owned(),
            Party::Member(id) => self.ledger.member(id)?.map_or_else(|| format!("member-{id}"), |member| member.name),
        })
    }

    /// The technical details of `member`'s own limit, for the person's drawer (`QM-07`): the first
    /// there is of
    /// - its block: the latest refusal of its incident, by the host's fixed words, with the work
    ///   its retry is for and the reset its provider stated;
    /// - `rate_task`, the task whose terminal shows a live rate-limit error now, as the host alone
    ///   knows it (never kept in the ledger);
    /// - its timed rest: a model, repeated-errors or unrecognised one, never by its stored words.
    ///
    /// Never a sibling's, nor a reassignment's: where work came from is its task's.
    pub fn member_limit(&self, member: &Member, rate_task: Option<i64>) -> Result<Option<LimitView>, BoardError> {
        if let Some(block) = self.ledger.member_block(member.id)? {
            return Ok(Some(LimitView {
                kind: limit_kind(block.kind),
                heading: refusal_heading(block.kind, &block.heading),
                at_ms: Some(block.at_ms),
                task: block.task_id.map(task_label),
                provider_reset_ms: block.provider_reset_ms,
                pause_until_ms: None,
            }));
        }
        if let Some(task) = rate_task {
            return Ok(Some(LimitView {
                kind: LimitKind::Rate,
                heading: "Rate limited by provider".to_owned(),
                at_ms: None,
                task: Some(task_label(task)),
                provider_reset_ms: None,
                pause_until_ms: None,
            }));
        }
        let Some(rest) = self.ledger.member_cooldown_active(member.id, self.now())? else {
            return Ok(None);
        };
        let (kind, heading) = rest_shown(&rest.reason);
        Ok(Some(LimitView {
            kind,
            heading: heading.to_owned(),
            at_ms: None,
            task: None,
            provider_reset_ms: None,
            pause_until_ms: Some(rest.until_ms),
        }))
    }

    /// Who wrote a line, as a task's brief or hand-over says it: `the user`, or `@<name>`.
    pub(super) fn writer_name(&self, party: Party) -> Result<String, BoardError> {
        Ok(match party {
            Party::Person => "the user".to_owned(),
            party => format!("@{}", self.party_name(party)?),
        })
    }

    /// A project as it is shown to `caller`. What the person wrote of it is the person's
    /// alone: no member is told it.
    pub fn project_view(project: &Project, caller: &Caller) -> ProjectView {
        ProjectView {
            auto_quota_recovery: matches!(caller, Caller::Person).then_some(project.auto_quota_recovery),
            slug: project.slug.clone(),
            name: project.name.clone(),
            dir: project.dir.clone(),
            description: match caller {
                Caller::Person => project.description.clone(),
                Caller::Member(_) => None,
            },
            // Whether it is paused is the host's to say: it is so for one run of the host.
            paused: false,
            specs: match caller {
                Caller::Person => project.specs_override(),
                Caller::Member(_) => None,
            },
            // What waits for the person is the host's to count (`BoardRuntime::project_shown`).
            inbox_for_you: None,
            archived: project.archived,
        }
    }

    /// The refused attempt `task` carries, read for it alone ([`refusal_shown`]).
    fn task_refusal(&self, task: &Task, settling: Option<i64>) -> Result<Option<TaskRefusalView>, BoardError> {
        let block = match task.assignee {
            Some(assignee) => self.ledger.member_block(assignee)?,
            None => None,
        };
        let holds = block.as_ref().is_some_and(|block| block.tasks.iter().any(|held| held.task_id == task.id));
        let stage = if holds { self.ledger.pending_handoff_get(task.id)? } else { None };
        let moved = if holds { Vec::new() } else { self.ledger.refusal_provenance_of_task(task.id)? };
        if !holds && moved.is_empty() {
            return Ok(None);
        }
        let members: HashMap<i64, Member> =
            self.ledger.all_members_in_project(task.project_id)?.into_iter().map(|m| (m.id, m)).collect();
        Ok(refusal_shown(
            task,
            block.as_ref(),
            stage.as_ref().filter(|h| Some(h.stage_id) != settling),
            &moved,
            |party| party_name_from_map(party, &members),
        ))
    }

    pub fn task_view(&self, task: &Task) -> Result<TaskView, BoardError> {
        self.task_view_inner(task, None)
    }

    fn task_view_inner(&self, task: &Task, settling: Option<i64>) -> Result<TaskView, BoardError> {
        let (assignee, assignee_role) = match task.assignee {
            Some(id) => match self.ledger.member(id)? {
                Some(member) => (Some(member.name), Some(member.role.effective())),
                None => (Some(format!("member-{id}")), None),
            },
            None => (None, None),
        };
        let needs_ids = self.ledger.task_dependencies_of(task.id)?;
        let all_tasks = (task.state == TaskState::Lined).then(|| self.ledger.tasks(task.project_id)).transpose()?;
        let slot_wait = if let Some(all_tasks) = &all_tasks {
            let unmet_needs = needs_ids
                .iter()
                .any(|need_id| all_tasks.iter().find(|t| t.id == *need_id).is_some_and(|t| !t.satisfies_need()));
            if unmet_needs {
                None
            } else {
                let active = self.ledger.members(task.project_id)?;
                let active_refs: Vec<&Member> = active.iter().collect();
                slot_wait_from(self, task, &active_refs, all_tasks, |member| self.availability(member))?
            }
        } else {
            None
        };
        let (cancelled_needs, outcome_needs) = held_needs(task, &needs_ids, |id| {
            if let Some(all_tasks) = &all_tasks {
                if let Some(found) = all_tasks.iter().find(|t| t.id == id) {
                    return Ok(Some((found.state, found.effective_outcome())));
                }
            }
            Ok(self.ledger.task(id)?.map(|need| (need.state, need.effective_outcome())))
        })?;
        let needs = (!needs_ids.is_empty()).then(|| needs_ids.into_iter().map(task_label).collect());
        let answer_queued = self.answers_queued(std::slice::from_ref(task))?.contains(&task.id);
        let refusal = self.task_refusal(task, settling)?;
        let checks = self.ledger.task_checks_of(task.id)?.into_iter().map(task_label).collect();
        Ok(TaskView {
            id: task_label(task.id),
            title: task.title.clone(),
            brief: task.brief.clone(),
            state: task.state,
            assignee,
            result: task.result.clone(),
            changed_at_ms: task.changed_at_ms,
            checked: match &task.check {
                Some(Check { what, by }) => Some(CheckView { by: self.party_name(*by)?, what: what.clone() }),
                None => None,
            },
            routed: task.route.map(route_view),
            assignee_role,
            parent_feature_id: task.parent_feature_id.map(task_label),
            needs,
            continue_from: task.continue_from_task_id.map(task_label),
            slot_wait,
            answer_queued,
            refusal,
            cancelled_needs,
            owner: None,
            caller_owns: false,
            outcome: task_outcome_shown(task),
            outcome_needs,
            checks,
            blind: task.blind == Some(true),
        })
    }

    /// Single-task view with `owner` and `caller_owns` populated for `caller_party` (gracefully
    /// leaving `owner` unset if the project has no Chief).
    pub fn task_view_for_party(&self, task: &Task, caller_party: Party) -> Result<TaskView, BoardError> {
        self.task_view_for_receipt(task, caller_party, None)
    }

    /// A superseded or aborted handoff still owns its reservation while its final
    /// receipt is written. Do not report that outgoing stage as work still moving.
    pub fn task_view_for_receipt(
        &self,
        task: &Task,
        caller_party: Party,
        settling: Option<i64>,
    ) -> Result<TaskView, BoardError> {
        let mut view = self.task_view_inner(task, settling)?;
        if let Ok(owner) = self.owner_of(task) {
            view.owner = Some(self.party_name(owner)?);
            view.caller_owns = owner == caller_party;
        }
        Ok(view)
    }

    /// Populates `owner` and `caller_owns` on batch-rendered `views` that carry a `refusal`
    /// (matching `raw_tasks` 1:1) in a single member lookup, using the same ownership rules as
    /// [`Board::owner_of`]. Tasks without a refusal keep `owner: None, caller_owns: false` on
    /// `Show`, preserving the `BCC-04` invariant that `--json board` omits ownership on ordinary
    /// tasks while held/moving/blocked tasks render accurate owner-scoped actions.
    pub fn stamp_task_owners(
        &self,
        project_id: i64,
        caller: &Caller,
        raw_tasks: &[Task],
        views: &mut [TaskView],
    ) -> Result<(), BoardError> {
        if raw_tasks.is_empty() || !views.iter().any(|v| v.refusal.is_some()) {
            return Ok(());
        }
        let members: HashMap<i64, Member> =
            self.ledger.all_members_in_project(project_id)?.into_iter().map(|m| (m.id, m)).collect();
        let chief_id =
            members.values().find(|m| !m.left && m.standing() && m.role == cf_proto::MemberRole::Chief).map(|m| m.id);
        let caller_party = caller.party();
        for (task, view) in raw_tasks.iter().zip(views.iter_mut()) {
            if view.refusal.is_none() {
                continue;
            }
            let held_by_coord =
                task.assignee.and_then(|id| members.get(&id)).filter(|m| m.standing() && m.role.coordinates());
            let owner = if let Some(holder) = held_by_coord {
                if holder.role == cf_proto::MemberRole::Chief {
                    Some(Party::Person)
                } else {
                    chief_id.map(Party::Member)
                }
            } else if let Some(giver) = task
                .given_by
                .filter(|id| members.get(id).is_some_and(|m| !m.left && m.standing() && m.role.coordinates()))
            {
                Some(Party::Member(giver))
            } else {
                chief_id.map(Party::Member)
            };
            if let Some(owner) = owner {
                view.owner = Some(party_name_from_map(owner, &members));
                view.caller_owns = owner == caller_party;
            }
        }
        Ok(())
    }

    /// Batch-renders tasks for a project using a single member lookup and a single dependency
    /// lookup, eliminating N+1 queries on board refresh (`ARCH-24`). The project's blocks and
    /// reassignment provenance are read once; a member's availability only where a task in line
    /// asks it, and once.
    pub fn task_views(&self, project_id: i64, tasks: &[Task]) -> Result<Vec<TaskView>, BoardError> {
        if tasks.is_empty() {
            return Ok(Vec::new());
        }
        let members: HashMap<i64, Member> =
            self.ledger.all_members_in_project(project_id)?.into_iter().map(|m| (m.id, m)).collect();
        let mut deps_by_task: HashMap<i64, Vec<i64>> = HashMap::new();
        for (task_id, needs_id) in self.ledger.task_dependencies_in_project(project_id)? {
            deps_by_task.entry(task_id).or_default().push(needs_id);
        }
        let mut checks_by_task: HashMap<i64, Vec<i64>> = HashMap::new();
        for (task_id, target_id) in self.ledger.task_checks_for_project(project_id)? {
            checks_by_task.entry(task_id).or_default().push(target_id);
        }
        let task_map: HashMap<i64, &Task> = tasks.iter().map(|t| (t.id, t)).collect();
        let mut active_sorted: Vec<&Member> = members.values().filter(|m| !m.left).collect();
        active_sorted.sort_by_key(|m| m.id);
        let mut availability: HashMap<i64, Availability> = HashMap::new();
        let answers_queued = self.answers_queued(tasks)?;
        let blocks: HashMap<i64, MemberBlock> = self
            .ledger
            .member_blocks_in_project(project_id)?
            .into_iter()
            .map(|block| (block.member_id, block))
            .collect();
        let mut moved: HashMap<i64, Vec<RefusalProvenance>> = HashMap::new();
        for fact in self.ledger.refusal_provenance_in_project(project_id)? {
            if let Some(task) = fact.task_id {
                moved.entry(task).or_default().push(fact);
            }
        }
        let name = |party: Party| party_name_from_map(party, &members);
        let mut out = Vec::with_capacity(tasks.len());
        for task in tasks {
            let (assignee, assignee_role) = match task.assignee {
                Some(id) => match members.get(&id) {
                    Some(member) => (Some(member.name.clone()), Some(member.role.effective())),
                    None => (Some(format!("member-{id}")), None),
                },
                None => (None, None),
            };
            let need_ids = deps_by_task.remove(&task.id).unwrap_or_default();
            let mut unmet_needs = false;
            for &need_id in &need_ids {
                let satisfies = match task_map.get(&need_id) {
                    Some(need) => need.satisfies_need(),
                    None => self.ledger.task(need_id)?.is_none_or(|need| need.satisfies_need()),
                };
                if !satisfies {
                    unmet_needs = true;
                    break;
                }
            }
            // A need not among `tasks` is read from the ledger, as `task_view` reads it.
            let (cancelled_needs, outcome_needs) = held_needs(task, &need_ids, |id| match task_map.get(&id) {
                Some(need) => Ok(Some((need.state, need.effective_outcome()))),
                None => Ok(self.ledger.task(id)?.map(|need| (need.state, need.effective_outcome()))),
            })?;
            let needs = (!need_ids.is_empty()).then(|| need_ids.into_iter().map(task_label).collect());
            let slot_wait = if unmet_needs {
                None
            } else {
                slot_wait_from(self, task, &active_sorted, tasks, |member| match availability.entry(member.id) {
                    Entry::Occupied(known) => Ok(known.get().clone()),
                    Entry::Vacant(slot) => Ok(slot.insert(self.availability(member)?).clone()),
                })?
            };
            let block = task.assignee.and_then(|id| blocks.get(&id));
            let holds = block.is_some_and(|block| block.tasks.iter().any(|held| held.task_id == task.id));
            let stage = if holds { self.ledger.pending_handoff_get(task.id)? } else { None };
            let refusal =
                refusal_shown(task, block, stage.as_ref(), moved.get(&task.id).map_or(&[][..], Vec::as_slice), name);
            let checks = checks_by_task.remove(&task.id).unwrap_or_default().into_iter().map(task_label).collect();
            out.push(TaskView {
                id: task_label(task.id),
                title: task.title.clone(),
                brief: task.brief.clone(),
                state: task.state,
                assignee,
                result: task.result.clone(),
                changed_at_ms: task.changed_at_ms,
                checked: task
                    .check
                    .as_ref()
                    .map(|Check { what, by }| CheckView { by: party_name_from_map(*by, &members), what: what.clone() }),
                routed: task.route.map(route_view),
                assignee_role,
                parent_feature_id: task.parent_feature_id.map(task_label),
                needs,
                continue_from: task.continue_from_task_id.map(task_label),
                slot_wait,
                answer_queued: answers_queued.contains(&task.id),
                refusal,
                cancelled_needs,
                owner: None,
                caller_owns: false,
                outcome: task_outcome_shown(task),
                outcome_needs,
                checks,
                blind: task.blind == Some(true),
            });
        }
        Ok(out)
    }

    pub fn message_view(&self, message: &Message) -> Result<MessageView, BoardError> {
        Ok(MessageView {
            id: message_label(message.id),
            from: self.party_name(message.from)?,
            from_role: match message.from {
                Party::Member(id) => self.ledger.member(id)?.map(|member| member.role),
                Party::Person | Party::Board => None,
            },
            to: self.party_name(message.to)?,
            task_id: message.task_id.map(task_label),
            kind: message.kind,
            body: message.body.clone(),
            reply_to: message.reply_to.map(message_label),
            created_at_ms: message.created_at_ms,
            withheld: message.withheld,
            read_at_ms: message.read_at_ms,
            unreached: message_unreached(message),
            revision: revision_shown(message),
            truncated: false,
        })
    }

    /// Batch-renders messages for a project with a single member lookup instead of 3 SQL queries
    /// per message (`ARCH-24`).
    pub fn message_views(&self, project_id: i64, messages: &[Message]) -> Result<Vec<MessageView>, BoardError> {
        if messages.is_empty() {
            return Ok(Vec::new());
        }
        let members: HashMap<i64, Member> =
            self.ledger.all_members_in_project(project_id)?.into_iter().map(|m| (m.id, m)).collect();
        let mut out = Vec::with_capacity(messages.len());
        for message in messages {
            out.push(MessageView {
                id: message_label(message.id),
                from: party_name_from_map(message.from, &members),
                from_role: match message.from {
                    Party::Member(id) => members.get(&id).map(|member| member.role),
                    Party::Person | Party::Board => None,
                },
                to: party_name_from_map(message.to, &members),
                task_id: message.task_id.map(task_label),
                kind: message.kind,
                body: message.body.clone(),
                reply_to: message.reply_to.map(message_label),
                created_at_ms: message.created_at_ms,
                withheld: message.withheld,
                read_at_ms: message.read_at_ms,
                unreached: message_unreached(message),
                revision: revision_shown(message),
                truncated: false,
            });
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex};

    use cf_base::time::ManualClock;
    use cf_ledger::{
        BlockEvidence, HandoffOutcome, HandoffRequest, HandoffRun, Ledger, NewMember, RetryTrigger, RetryWhen, StopRun,
    };
    use cf_proto::{MemberRole, Tier};

    use super::*;

    const NOW: u64 = 1_765_500_000_000;
    const RESET: u64 = NOW + 12_000_000;
    const PRIVATE: &str = "Fable limit reached";

    struct Team {
        board: Board,
        project: Project,
        /// What the host says of a member now, as its runtime state.
        runtime: Arc<Mutex<HashMap<i64, Availability>>>,
    }

    impl Team {
        fn new() -> Self {
            let runtime: Arc<Mutex<HashMap<i64, Availability>>> = Arc::default();
            let said = Arc::clone(&runtime);
            let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(NOW)))
                .with_runtime_state(Arc::new(move |member| said.lock().unwrap().get(&member.id).cloned()));
            let project = board.ledger().project_add("p", "p", "/work/p", 1).unwrap();
            Self { board, project, runtime }
        }

        fn ledger(&self) -> &Ledger {
            self.board.ledger()
        }

        fn member(&self, name: &str, role: MemberRole) -> Member {
            let pass = format!("pass-{name}");
            let new = NewMember {
                project_id: self.project.id,
                name,
                role,
                harness: "pi",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: &pass,
                tier: role.has_tier().then_some(Tier::Standard),
                roles: &[],
            };
            self.ledger().member_add(&new, 1).unwrap()
        }

        fn reread(&self, member: &Member) -> Member {
            self.ledger().member(member.id).unwrap().unwrap()
        }

        fn availability(&self, member: &Member) -> Availability {
            self.board.availability(&self.reread(member)).unwrap()
        }

        /// A task under way on `on`.
        fn task(&self, on: &Member) -> i64 {
            let task = self.ledger().task_add(self.project.id, "Build", "Build it.", 2).unwrap();
            self.ledger().task_set_assignee(task.id, Some(on.id), 3).unwrap();
            self.ledger().task_set_state(task.id, TaskState::Working, 3).unwrap();
            task.id
        }

        /// `member`'s run on `task` refused at `at` (`kind`), its block recorded.
        fn refused(&self, member: &Member, task: Option<i64>, kind: RefusalKind, at: u64) -> MemberBlock {
            let evidence = BlockEvidence { kind, heading: PRIVATE, at_ms: at, provider_reset_ms: Some(RESET) };
            self.ledger().member_block_record(member.id, task, &evidence).unwrap().0
        }

        fn block(&self, member: &Member) -> MemberBlock {
            self.ledger().member_block(member.id).unwrap().unwrap()
        }

        fn run(&self, member: &Member, task: Option<i64>) -> StopRun {
            StopRun {
                member_id: member.id,
                task_id: task,
                pane_id: format!("pane-{}-{task:?}", member.id),
                run_gen: 1,
                host_open: self.ledger().host_open(),
            }
        }

        /// `task` staged to move from `from` to `to` at the person's word; its run.
        fn staged(&self, from: &Member, to: &Member, task: i64) -> (i64, StopRun) {
            let run = self.run(from, Some(task));
            let request = HandoffRequest {
                task_id: task,
                from_member: from.id,
                to_member: to.id,
                why: "reassigned",
                asked_by: Party::Person,
                run: HandoffRun::Begin(&run),
                reservation: None,
            };
            (self.ledger().pending_handoff_stage(request, None, None, NOW).unwrap(), run)
        }

        /// Its stop proven, the move committed, and the task with `to`.
        fn moved(&self, from: &Member, to: &Member, task: i64) {
            let (stage, run) = self.staged(from, to, task);
            assert!(self.ledger().record_stop_proof(&run, NOW).unwrap());
            self.ledger()
                .atomic(|| {
                    self.ledger().pending_handoff_finish(task, stage, HandoffOutcome::Moved, None, NOW)?;
                    self.ledger().task_set_assignee(task, Some(to.id), NOW)
                })
                .unwrap();
        }

        /// The task's refusal, the same alone and in the board's batch.
        fn shown(&self, task: i64) -> Option<TaskRefusalView> {
            let alone = self.board.task_view(&self.ledger().task(task).unwrap().unwrap()).unwrap();
            let tasks = self.ledger().tasks(self.project.id).unwrap();
            let batched = self.board.task_views(self.project.id, &tasks).unwrap();
            assert_eq!(batched.iter().find(|view| view.id == alone.id), Some(&alone));
            alone.refusal
        }

        /// A task in line on `member`'s route, and why it waits, the same alone and batched.
        fn waits(&self, member: &Member) -> Option<SlotWait> {
            let route = cf_ledger::Route { role: member.role, tier: member.tier, asked: None };
            let lined = self.ledger().task_add(self.project.id, "Next", "Then this.", 4).unwrap();
            self.ledger().task_set_route(lined.id, Some(route)).unwrap();
            self.ledger().task_line_up(lined.id, 4).unwrap();
            let lined = self.ledger().task(lined.id).unwrap().unwrap();
            let alone = self.board.task_view(&lined).unwrap();
            let tasks = self.ledger().tasks(self.project.id).unwrap();
            let batched = self.board.task_views(self.project.id, &tasks).unwrap();
            assert_eq!(batched.iter().find(|view| view.id == alone.id), Some(&alone));
            self.ledger().task_delete(lined.id, 4).unwrap();
            alone.slot_wait
        }
    }

    fn blocked(kind: LimitKind, block: &MemberBlock, task: Option<i64>) -> Availability {
        Availability::Blocked {
            kind,
            key: RetryKey { incident: block.incident as u64, version: block.version as u64 },
            task: task.map(task_label),
            since_ms: block.blocked_at_ms,
            retry_at_ms: None,
            retrying: false,
            actions: Vec::new(),
        }
    }

    /// `QM-15`, `TEAM-5`: one decision, by the contract's precedence stopped > paused > blocked >
    /// stopping > resting > available; it carries no provider text and no reader's actions.
    #[test]
    fn availability_is_the_first_that_applies_in_the_contracts_order() {
        let team = Team::new();
        let w1 = team.member("w1", MemberRole::Worker);
        let t1 = team.task(&w1);
        assert_eq!(team.availability(&w1), Availability::Available);

        // Resting: a timed rest by its kind, never its stored words.
        team.ledger().member_cooldown_set(w1.id, NOW + 60_000, "repeated harness errors").unwrap();
        let resting = Availability::Resting { kind: LimitKind::Errors, until_ms: NOW + 60_000 };
        assert_eq!(team.availability(&w1), resting);

        // Stopping, from the store: a run of a task in its hand whose stop is not proven.
        let run = team.run(&w1, Some(t1));
        team.ledger().protect_stop(&run).unwrap();
        let stopping = Availability::Stopping { task: Some(task_label(t1)), to: None };
        assert_eq!(team.availability(&w1), stopping);

        // Blocked comes before stopping and resting.
        let block = team.refused(&w1, Some(t1), RefusalKind::Usage, NOW);
        let shown = blocked(LimitKind::Usage, &block, Some(t1));
        assert_eq!(team.availability(&w1), shown);
        assert!(!format!("{shown:?}").contains("Fable"), "no provider text");

        // Paused (the host's) comes before blocked, and archived is paused too.
        team.runtime.lock().unwrap().insert(w1.id, Availability::Paused);
        assert_eq!(team.availability(&w1), Availability::Paused);
        team.runtime.lock().unwrap().clear();
        team.ledger().project_set_archived(team.project.id, Some(NOW)).unwrap();
        assert_eq!(team.availability(&w1), Availability::Paused);

        // Stopped comes first of all.
        team.ledger().member_set_stopped(w1.id, true).unwrap();
        assert_eq!(team.availability(&w1), Availability::Stopped);
        team.ledger().project_set_archived(team.project.id, None).unwrap();
        assert_eq!(team.availability(&w1), Availability::Stopped);
        team.ledger().member_set_stopped(w1.id, false).unwrap();
        // A Stop and Start bumped the version and left the block: still blocked, at the new key.
        assert_eq!(team.availability(&w1), blocked(LimitKind::Usage, &team.block(&w1), Some(t1)));
    }

    /// `QM-11`, `QM-14`: the host's transient state adds only `paused` and `stopping`; a stopping
    /// it reports never hides a block, and anything else it might say is not taken.
    #[test]
    fn the_hosts_runtime_state_adds_only_paused_and_stopping() {
        let team = Team::new();
        let w1 = team.member("w1", MemberRole::Worker);
        let stopping = Availability::Stopping { task: None, to: Some("w2".to_owned()) };
        team.runtime.lock().unwrap().insert(w1.id, stopping.clone());
        assert_eq!(team.availability(&w1), stopping);
        for ignored in [
            Availability::Stopped,
            Availability::Available,
            Availability::Resting { kind: LimitKind::Model, until_ms: NOW + 1 },
        ] {
            team.runtime.lock().unwrap().insert(w1.id, ignored.clone());
            assert_eq!(team.availability(&w1), Availability::Available, "{ignored:?}");
        }
        team.runtime.lock().unwrap().insert(w1.id, stopping);
        let block = team.refused(&w1, None, RefusalKind::Credit, NOW);
        assert_eq!(team.availability(&w1), blocked(LimitKind::Credit, &block, None));
    }

    /// `QM-14`: a staged reassignment of work in its hand keeps a member stopping, naming the
    /// target, until the move is made or given up; a standing seat's own unproven stop too.
    #[test]
    fn a_staged_move_and_a_seats_unproven_stop_are_stopping() {
        let team = Team::new();
        let (w1, w2) = (team.member("w1", MemberRole::Worker), team.member("w2", MemberRole::Worker));
        let t1 = team.task(&w1);
        let (_, run) = team.staged(&w1, &w2, t1);
        let moving = Availability::Stopping { task: Some(task_label(t1)), to: Some("w2".to_owned()) };
        assert_eq!(team.availability(&w1), moving);
        assert_eq!(team.availability(&w2), Availability::Available, "never its target");
        assert!(team.ledger().record_stop_proof(&run, NOW).unwrap());
        assert_eq!(team.availability(&w1), moving, "until the move is made");

        let lead = team.member("lead1", MemberRole::Lead);
        team.ledger().protect_stop(&team.run(&lead, None)).unwrap();
        assert_eq!(team.availability(&lead), Availability::Stopping { task: None, to: None });
    }

    /// `QM-03`, `QM-07`: a block's view names its retry target (the earliest held still in hand)
    /// and its schedule and attempt; a task taker with nothing left to retry is blocked with no
    /// task.
    #[test]
    fn a_block_names_its_target_schedule_and_attempt_and_no_target_when_its_work_left() {
        let team = Team::new();
        let (w1, w2) = (team.member("w1", MemberRole::Worker), team.member("w2", MemberRole::Worker));
        let (t1, t2) = (team.task(&w1), team.task(&w1));
        team.refused(&w1, Some(t2), RefusalKind::Usage, NOW);
        let block = team.refused(&w1, Some(t1), RefusalKind::Usage, NOW - 1_000);
        assert_eq!(block.task_id, Some(t1), "the earliest interrupted");
        let at = block.blocked_at_ms;
        assert_eq!(at, NOW - 1_000);

        let version = team.ledger().member_retry_schedule(block.key(), RetryWhen::ProviderReset).unwrap();
        let Availability::Blocked { task, since_ms, retry_at_ms, retrying, .. } = team.availability(&w1) else {
            panic!()
        };
        assert_eq!((task, since_ms, retry_at_ms, retrying), (Some(task_label(t1)), at, Some(RESET), false));
        let mut key = team.block(&w1).key();
        assert_eq!(key.version, version);
        team.ledger().member_retry_claim(key, RetryTrigger::Manual, NOW).unwrap();
        let Availability::Blocked { retry_at_ms, retrying, .. } = team.availability(&w1) else { panic!() };
        assert_eq!((retry_at_ms, retrying), (None, true), "a claim uses the schedule up");

        // Both tasks reassigned away: still blocked, with no task to retry.
        team.ledger().task_set_assignee(t1, Some(w2.id), NOW).unwrap();
        team.ledger().task_set_assignee(t2, Some(w2.id), NOW).unwrap();
        key = team.block(&w1).key();
        assert_eq!(team.availability(&w1), blocked(LimitKind::Usage, &team.block(&w1), None));
        assert_eq!(key.version, team.block(&w1).version);
        assert_eq!(team.availability(&w2), Availability::Available, "the block stays its own");
    }

    /// `QM-07`, `QM-14`: a held task carries its blocked member's refusal (held, moving, blocked,
    /// or not moved), with fixed words and its own interruption time; once moved it carries where
    /// it came from, `by` whoever asked; the new holder is never marked.
    #[test]
    fn a_tasks_refusal_is_held_moving_blocked_and_moved_with_fixed_words() {
        let team = Team::new();
        let chief = team.member("chief", MemberRole::Chief);
        let (w1, w2, w3) = (
            team.member("w1", MemberRole::Worker),
            team.member("w2", MemberRole::Worker),
            team.member("w3", MemberRole::Worker),
        );
        let t1 = team.task(&w1);
        assert_eq!(team.shown(t1), None);
        team.refused(&w1, Some(t1), RefusalKind::Usage, NOW);
        let view = |coverage| {
            Some(TaskRefusalView { member: "w1".to_owned(), heading: PRIVATE.to_owned(), at_ms: NOW, coverage })
        };
        assert_eq!(team.shown(t1), view(Coverage::Held { not_moved_to: None }));
        let (stage, _run) = team.staged(&w1, &w2, t1);
        assert_eq!(team.shown(t1), view(Coverage::Moving { to: "w2".to_owned() }));
        team.ledger().pending_handoff_finish(t1, stage, HandoffOutcome::Blocked, None, NOW).unwrap();
        assert_eq!(team.shown(t1), view(Coverage::Blocked { to: "w2".to_owned() }));

        // A move not made: held, naming who it was not moved to.
        let t2 = team.task(&w3);
        team.refused(&w3, Some(t2), RefusalKind::Credit, NOW);
        let (stage, run3) = team.staged(&w3, &w2, t2);
        assert!(team.ledger().record_stop_proof(&run3, NOW).unwrap());
        team.ledger().pending_handoff_finish(t2, stage, HandoffOutcome::MoveNotCommitted, None, NOW).unwrap();
        let not_moved = team.shown(t2).unwrap();
        assert_eq!(
            (not_moved.heading.as_str(), not_moved.coverage),
            ("Out of credit", Coverage::Held { not_moved_to: Some("w2".to_owned()) })
        );

        // Moved by the Chief: provenance on the task, nothing on its new holder.
        let t3 = team.task(&w3);
        let w4 = team.member("w4", MemberRole::Worker);
        team.refused(&w3, Some(t3), RefusalKind::Credit, NOW);
        let run = team.run(&w3, Some(t3));
        let request = HandoffRequest {
            task_id: t3,
            from_member: w3.id,
            to_member: w4.id,
            why: "reassigned",
            asked_by: Party::Member(chief.id),
            run: HandoffRun::Begin(&run),
            reservation: None,
        };
        let stage = team.ledger().pending_handoff_stage(request, None, None, NOW).unwrap();
        assert!(team.ledger().record_stop_proof(&run, NOW).unwrap());
        team.ledger().pending_handoff_finish(t3, stage, HandoffOutcome::Moved, None, NOW).unwrap();
        team.ledger().task_set_assignee(t3, Some(w4.id), NOW).unwrap();
        let moved = team.shown(t3).unwrap();
        assert_eq!(
            (moved.member.as_str(), moved.coverage),
            ("w3", Coverage::Moved { to: "w4".to_owned(), by: Some("chief".to_owned()) })
        );
        assert_eq!(team.availability(&w4), Availability::Available);
        assert!(matches!(team.availability(&w3), Availability::Blocked { task: Some(_), .. }), "t2 still held");
        drop(run);
    }

    /// `QM-14`: once a moved task goes on to another member (or back), its old provenance is not
    /// shown on it as if it had moved to that member.
    #[test]
    fn provenance_shows_only_while_the_task_is_with_the_member_it_moved_to() {
        let team = Team::new();
        let (w1, w2, w3) = (
            team.member("w1", MemberRole::Worker),
            team.member("w2", MemberRole::Worker),
            team.member("w3", MemberRole::Worker),
        );
        let t1 = team.task(&w1);
        team.refused(&w1, Some(t1), RefusalKind::Usage, NOW);
        team.moved(&w1, &w2, t1);
        assert_eq!(
            team.shown(t1).map(|refusal| refusal.coverage),
            Some(Coverage::Moved { to: "w2".to_owned(), by: Some(PERSON.to_owned()) })
        );
        team.ledger().task_set_assignee(t1, Some(w3.id), NOW).unwrap();
        assert_eq!(team.shown(t1), None);
    }

    /// `QM-15`, `TEAM-5`: a task in line waits by its holders' availability, never relaxing a tier:
    /// free (none), busy, resting (earliest end), blocked, stopped; nothing while paused.
    #[test]
    fn a_lined_task_waits_by_its_holders_availability() {
        let team = Team::new();
        let (w1, w2) = (team.member("w1", MemberRole::Worker), team.member("w2", MemberRole::Worker));
        assert_eq!(team.waits(&w1), None, "a free holder takes it");
        let t1 = team.task(&w1);
        team.ledger().member_cooldown_set(w2.id, NOW + 90_000, "model unavailable or moved").unwrap();
        assert_eq!(
            team.waits(&w1),
            Some(SlotWait::Busy { member: "w1".to_owned(), holding: vec![task_label(t1)] }),
            "busy before resting"
        );
        team.ledger().task_set_state(t1, TaskState::Finished, NOW).unwrap();
        team.ledger().member_cooldown_set(w1.id, NOW + 30_000, "repeated harness errors").unwrap();
        assert_eq!(
            team.waits(&w1),
            Some(SlotWait::Resting { member: "w1, w2".to_owned(), until_ms: Some(NOW + 30_000) })
        );
        team.ledger().member_cooldown_clear(w1.id).unwrap();
        team.refused(&w1, None, RefusalKind::Usage, NOW);
        assert_eq!(team.waits(&w1), Some(SlotWait::Resting { member: "w2".to_owned(), until_ms: Some(NOW + 90_000) }));
        team.ledger().member_cooldown_clear(w2.id).unwrap();
        team.ledger().member_set_stopped(w2.id, true).unwrap();
        assert_eq!(team.waits(&w1), Some(SlotWait::Blocked { member: "w1".to_owned() }));
        team.ledger().member_set_stopped(w2.id, false).unwrap();
        assert_eq!(team.waits(&w1), None, "w2 takes it: the block is w1's alone");
        team.runtime.lock().unwrap().insert(w2.id, Availability::Paused);
        assert_eq!(team.waits(&w1), None, "a paused project says why");
    }

    #[test]
    fn quota_threshold_waits_take_precedence_only_over_stopped_members() {
        let mut team = Team::new();
        let w1 = team.member("w1", MemberRole::Worker);
        let w2 = team.member("w2", MemberRole::Worker);
        team.board = team.board.with_quota_reserved(Arc::new(|m| m.name == "w1"));
        assert_eq!(team.waits(&w1), None, "w2 is free");
        team.ledger().member_set_stopped(w2.id, true).unwrap();
        assert_eq!(team.waits(&w1), Some(SlotWait::QuotaThreshold { member: "w1".into() }));
        let held = team.task(&w1);
        assert_eq!(team.waits(&w1), Some(SlotWait::Busy { member: "w1".into(), holding: vec![task_label(held)] }));
        team.ledger().task_set_state(held, TaskState::Finished, NOW).unwrap();
        team.ledger().member_set_stopped(w2.id, false).unwrap();
        team.ledger().member_cooldown_set(w2.id, NOW + 100, "repeated harness errors").unwrap();
        assert_eq!(team.waits(&w1), Some(SlotWait::Resting { member: "w2".into(), until_ms: Some(NOW + 100) }));
        team.refused(&w2, None, RefusalKind::Usage, NOW);
        assert_eq!(team.waits(&w1), Some(SlotWait::Blocked { member: "w2".into() }));
    }

    /// `QM-07`: the person's drawer details are the block's latest evidence by fixed words, then a
    /// live rate limit, then a timed rest; nothing for a reassignment's new holder.
    #[test]
    fn member_limit_is_its_block_then_a_live_rate_then_a_rest() {
        let team = Team::new();
        let (w1, w2) = (team.member("w1", MemberRole::Worker), team.member("w2", MemberRole::Worker));
        let t1 = team.task(&w1);
        let limit = |member: &Member, rate| team.board.member_limit(&team.reread(member), rate).unwrap();
        assert_eq!(limit(&w1, None), None);
        let rate = LimitView {
            kind: LimitKind::Rate,
            heading: "Rate limited by provider".to_owned(),
            at_ms: None,
            task: Some(task_label(t1)),
            provider_reset_ms: None,
            pause_until_ms: None,
        };
        assert_eq!(limit(&w1, Some(t1)), Some(rate.clone()));
        team.ledger().member_cooldown_set(w1.id, NOW + 5, "quota exceeded for key sk-SECRET").unwrap();
        let rest = limit(&w1, None).unwrap();
        assert_eq!(
            (rest.kind, rest.heading.as_str(), rest.pause_until_ms),
            (LimitKind::Legacy, "On hold", Some(NOW + 5))
        );
        assert_eq!(limit(&w1, Some(t1)), Some(rate), "a live rate limit first");
        team.refused(&w1, Some(t1), RefusalKind::Usage, NOW - 10);
        team.refused(&w1, Some(t1), RefusalKind::Credit, NOW);
        assert_eq!(
            limit(&w1, Some(t1)),
            Some(LimitView {
                kind: LimitKind::Credit,
                heading: "Out of credit".to_owned(),
                at_ms: Some(NOW),
                task: Some(task_label(t1)),
                provider_reset_ms: Some(RESET),
                pause_until_ms: None,
            })
        );
        team.moved(&w1, &w2, t1);
        assert_eq!(limit(&w2, None), None, "never on its new holder");
        assert_eq!(limit(&w1, None).map(|limit| limit.task), Some(None), "the block stays, with no task");
    }

    /// `QM-07`: the heading is the host's fixed words for the kind and scope it stored; a model
    /// family's name is kept, and anything else stored is not passed on.
    #[test]
    fn a_refusals_heading_is_one_of_the_hosts_fixed_words() {
        for (kind, stored, shown) in [
            (RefusalKind::Usage, "Fable limit reached", "Fable limit reached"),
            (RefusalKind::Usage, "Opus limit reached", "Opus limit reached"),
            (RefusalKind::Usage, "account quota reached", "Account usage limit reached"),
            (RefusalKind::Usage, "Account usage limit reached", "Account usage limit reached"),
            (RefusalKind::Usage, "quota reached", "Usage limit reached"),
            (RefusalKind::Usage, "Usage limit reached", "Usage limit reached"),
            (RefusalKind::Usage, "quota reached: You've hit your limit", "Usage limit reached"),
            (RefusalKind::Usage, "Your org's key limit reached", "Usage limit reached"),
            (RefusalKind::Usage, "fable limit reached", "Usage limit reached"),
            (RefusalKind::Credit, "account out of credit", "Out of credit"),
            (RefusalKind::Credit, "Fable limit reached", "Out of credit"),
        ] {
            assert_eq!(refusal_heading(kind, stored), shown, "{stored}");
        }
    }
}
