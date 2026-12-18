use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use cf_ledger::{BackupHold as KeptHold, HeldWhy as KeptWhy, Refusal, RefusalCoverage, RefusalKind};
use cf_ledger::{Check, Member, Message, Party, Project, Task};
use cf_proto::board::{message_label, task_label, BackupHold, HeldWhy, BOARD, PERSON};
use cf_proto::{
    CheckView, MessageKind, MessageView, OutcomeNeed, ProjectView, RouteView, SlotWait, TaskOutcome, TaskState,
    TaskView,
};
use cf_proto::{Coverage, LimitKind, LimitView, MoveOutcome, MoveView, NextTry, TaskRefusalView};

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

/// What an operative hold is, and its heading (`QM-07`), by the board's exact words for it. Its
/// stored reason is never shown: one the board does not recognise is only `legacy`.
fn hold_shown(reason: &str) -> (LimitKind, &'static str) {
    match reason {
        "model unavailable or moved" | "its model is unavailable or has been moved" => {
            (LimitKind::Model, "Model unavailable")
        }
        "repeated harness errors" => (LimitKind::Errors, "Paused after errors"),
        _ => (LimitKind::Legacy, "On hold"),
    }
}

/// What the host recorded doing with `fact`'s attempt (`QM-07`), its members by `name`. A move's
/// member is empty where it was removed and the ledger let go of it.
fn coverage_shown(fact: &Refusal, name: impl Fn(Party) -> Result<String, BoardError>) -> Result<Coverage, BoardError> {
    let to = match fact.to_member_id {
        Some(id) => name(Party::Member(id))?,
        None => String::new(),
    };
    Ok(match fact.coverage {
        RefusalCoverage::Held(why) => Coverage::Held {
            why: match why {
                KeptWhy::NoBackup => HeldWhy::NoBackup,
                KeptWhy::BackupLeft => HeldWhy::BackupLeft,
                KeptWhy::BackupStopped => HeldWhy::BackupStopped,
                KeptWhy::BackupBusy(task) => HeldWhy::BackupBusy { task: task_label(task) },
                KeptWhy::BackupHeld(hold) => HeldWhy::BackupHeld {
                    hold: match hold {
                        KeptHold::Model => BackupHold::Model,
                        KeptHold::Errors => BackupHold::Errors,
                        KeptHold::Other => BackupHold::Other,
                    },
                },
                KeptWhy::AlreadyMoved => HeldWhy::AlreadyMoved,
                KeptWhy::AlreadySwapped => HeldWhy::AlreadySwapped,
                KeptWhy::MoveNotCommitted => HeldWhy::MoveNotCommitted { to },
            },
        },
        RefusalCoverage::Moving => Coverage::Moving { to },
        RefusalCoverage::Blocked => Coverage::Blocked { to },
        RefusalCoverage::Moved(by) => Coverage::Moved {
            to,
            by: match by {
                Party::Board => None,
                by => Some(name(by)?),
            },
        },
        RefusalCoverage::Swapped => Coverage::Swapped { runs_on: to },
    })
}

/// The refused attempt a task carries, as its card shows it (`QM-07`).
fn task_refusal_shown(
    fact: &Refusal,
    name: impl Fn(Party) -> Result<String, BoardError>,
) -> Result<TaskRefusalView, BoardError> {
    Ok(TaskRefusalView {
        member: name(Party::Member(fact.member_id))?,
        heading: refusal_heading(fact.kind, &fact.heading),
        at_ms: fact.at_ms,
        coverage: coverage_shown(fact, name)?,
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

/// Why a `Lined` task has not started. `resting`: the members on an active cooldown, with when
/// each cooldown ends; a task does not go to a resting holder (it goes to its free backup, or
/// waits; a continuation waits), so a resting holder is no free one (`A11-06`). A `Resting`
/// wait carries the earliest end among the rests that hold the slot back: whichever of those
/// members wakes first frees it. `moved_by_hand`: the task is a held one moved to its member by
/// hand ([`Board::held_move_waits_for_its_member`], QM-05), which, like a continuation, waits
/// for that member alone, its backup free or not.
fn slot_wait_from(
    task: &Task,
    active_members: &[&Member],
    all_tasks: &[Task],
    resting: &HashMap<i64, u64>,
    moved_by_hand: bool,
) -> Option<SlotWait> {
    if task.state != TaskState::Lined {
        return None;
    }
    let holders: Vec<&Member> = match (task.assignee, task.route) {
        (Some(id), _) => active_members.iter().copied().filter(|m| m.id == id).collect(),
        (None, Some(route)) => active_members.iter().copied().filter(|m| m.holds(route.role, route.tier)).collect(),
        (None, None) => Vec::new(),
    };
    if holders.is_empty() {
        return task.route.map(|_| SlotWait::Empty);
    }
    let unstopped: Vec<&Member> = holders.iter().copied().filter(|m| !m.stopped).collect();
    if unstopped.is_empty() {
        let member = holders.iter().map(|m| m.name.as_str()).collect::<Vec<_>>().join(", ");
        return Some(SlotWait::Stopped { member });
    }
    let active_of = |member_id: i64| -> Vec<String> {
        all_tasks
            .iter()
            .filter(|t| t.id != task.id && t.assignee == Some(member_id) && is_in_hand_task(t.state))
            .map(|t| task_label(t.id))
            .collect()
    };
    let mut busy_names: Vec<String> = Vec::new();
    let mut holding: Vec<String> = Vec::new();
    let mut resting_names: Vec<String> = Vec::new();
    let mut resting_until: Option<u64> = None;
    for holder in &unstopped {
        let direct = active_of(holder.id);
        if !direct.is_empty() {
            busy_names.push(holder.name.clone());
            holding.extend(direct);
            continue;
        }
        // A member and its backup share one slot: either one's task in hand holds it.
        let backup = active_members.iter().copied().find(|m| m.backup_of == Some(holder.id));
        let primary = holder.backup_of.and_then(|id| active_members.iter().copied().find(|m| m.id == id));
        let partner_busy =
            backup.into_iter().chain(primary).map(|m| (m, active_of(m.id))).find(|(_, held)| !held.is_empty());
        if let Some((partner, partner_holding)) = partner_busy {
            busy_names.push(partner.name.clone());
            holding.extend(partner_holding);
            continue;
        }
        // A task skips a resting holder: its unstopped, non-resting backup runs it, or nobody does.
        // A continuation waits for its own member's session, and a held task moved by hand for
        // the member its move named, backup or not (`Board::named_runner`).
        let rests = resting.get(&holder.id).copied();
        let may_go_to_backup = task.continue_from_task_id.is_none() && !moved_by_hand && holder.role.takes_tasks();
        let backup = backup.filter(|b| may_go_to_backup && !b.stopped);
        let backup_free = backup.is_some_and(|b| !resting.contains_key(&b.id));
        if let (Some(until), false) = (rests, backup_free) {
            resting_names.push(holder.name.clone());
            // The holder's own rest ending frees it; so does its resting backup's.
            let backup_until = backup.and_then(|b| resting.get(&b.id).copied());
            let wakes = backup_until.map_or(until, |b| b.min(until));
            resting_until = Some(resting_until.map_or(wakes, |was| was.min(wakes)));
            continue;
        }
        // At least one unstopped instance is free (e.g. task is waiting on `--needs` dependencies).
        return None;
    }
    if !holding.is_empty() {
        Some(SlotWait::Busy { member: busy_names.join(", "), holding })
    } else if !resting_names.is_empty() {
        Some(SlotWait::Resting { member: resting_names.join(", "), until_ms: resting_until })
    } else {
        None
    }
}

impl Board {
    // How things are shown

    /// The members among `members` on an active cooldown now, with when each one ends.
    fn resting(&self, members: &[&Member]) -> Result<HashMap<i64, u64>, BoardError> {
        let now = self.now();
        let mut resting = HashMap::new();
        for member in members {
            if let Some(cooldown) = self.ledger.member_cooldown_active(member.id, now)? {
                resting.insert(member.id, cooldown.until_ms);
            }
        }
        Ok(resting)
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

    /// `member`'s own limit as the board shows it (`QM-07`, `m-6074`), the first there is of:
    /// - an attempt of its own that its provider refused, as the host recorded it, that keeps
    ///   its task with it (held, blocked or moving), the newest first; then a Lead's swapped seat;
    /// - `rate_task`, the task whose terminal shows a live rate-limit error now, as the host alone
    ///   knows it (never kept in the ledger, and never with coverage);
    /// - its operative hold: a model, repeated-errors or unrecognised one. An old usage or credit
    ///   hold is history, and gives nothing.
    ///
    /// A refusal whose move has committed (`RefusalCoverage::Moved(_)`) is retired immediately
    /// from active member warnings so the member shows its real current worker state without
    /// waiting for task acceptance or provider reset; the refusal row remains in SQLite so
    /// `TaskView.refusal`, task history, and `TaskDrawer` keep full provenance.
    ///
    /// Its `next` is [`Self::next_try`]'s, or [`NextTry::NotRunning`] while its project is
    /// `paused`.
    pub fn member_limit(
        &self,
        member: &Member,
        rate_task: Option<i64>,
        paused: bool,
    ) -> Result<Option<LimitView>, BoardError> {
        let next = || if paused { Ok(NextTry::NotRunning) } else { self.next_try(member) };
        let facts = self.ledger.member_refusals(member.id)?;
        let refused = |fact: &Refusal| -> Result<Option<LimitView>, BoardError> {
            Ok(Some(LimitView {
                kind: match fact.kind {
                    RefusalKind::Usage => LimitKind::Usage,
                    RefusalKind::Credit => LimitKind::Credit,
                },
                heading: refusal_heading(fact.kind, &fact.heading),
                at_ms: Some(fact.at_ms),
                task: fact.task_id.map(task_label),
                provider_reset_ms: fact.provider_reset_ms,
                pause_until_ms: None,
                coverage: Some(coverage_shown(fact, |party| self.party_name(party))?),
                next: next()?,
            }))
        };
        let keeps = |fact: &&Refusal| {
            matches!(fact.coverage, RefusalCoverage::Held(_) | RefusalCoverage::Blocked | RefusalCoverage::Moving)
        };
        let swapped = |fact: &&Refusal| matches!(fact.coverage, RefusalCoverage::Swapped);
        if let Some(fact) = facts.iter().find(keeps).or_else(|| facts.iter().find(swapped)) {
            return refused(fact);
        }
        if let Some(task) = rate_task {
            return Ok(Some(LimitView {
                kind: LimitKind::Rate,
                heading: "Rate limited by provider".to_owned(),
                at_ms: None,
                task: Some(task_label(task)),
                provider_reset_ms: None,
                pause_until_ms: None,
                coverage: None,
                next: next()?,
            }));
        }
        let Some(hold) = self.ledger.member_cooldown_active(member.id, self.now())? else {
            return Ok(None);
        };
        let (kind, heading) = hold_shown(&hold.reason);
        Ok(Some(LimitView {
            kind,
            heading: heading.to_owned(),
            at_ms: None,
            task: None,
            provider_reset_ms: None,
            pause_until_ms: Some(hold.until_ms),
            coverage: None,
            next: next()?,
        }))
    }

    /// One task's move as a reply says it (`QM-07`): `to` is the member it was asked to go to;
    /// its assignee is read from the ledger now, after the call, and never taken from `to`.
    pub fn move_view(
        &self,
        task: i64,
        to: i64,
        outcome: MoveOutcome,
        why: Option<String>,
    ) -> Result<MoveView, BoardError> {
        let assignee = match self.ledger.task(task)?.and_then(|task| task.assignee) {
            Some(id) => self.party_name(Party::Member(id))?,
            None => String::new(),
        };
        Ok(MoveView { task: task_label(task), to: self.party_name(Party::Member(to))?, assignee, outcome, why })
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

    pub fn task_view(&self, task: &Task) -> Result<TaskView, BoardError> {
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
                let resting = self.resting(&active_refs)?;
                let moved_by_hand = task.assignee.is_some() && self.held_move_waits_for_its_member(task)?;
                slot_wait_from(task, &active_refs, all_tasks, &resting, moved_by_hand)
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
        let refusal = match self.ledger.task_refusal(task.id)? {
            Some(fact) => Some(task_refusal_shown(&fact, |party| self.party_name(party))?),
            None => None,
        };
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
        let mut view = self.task_view(task)?;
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
    /// lookup, eliminating N+1 queries on board refresh (`ARCH-24`).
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
        let resting = self.resting(&active_sorted)?;
        let answers_queued = self.answers_queued(tasks)?;
        // The tasks any refused attempt names, read once per member; which attempt a task shows
        // is then the ledger's one rule ([`cf_ledger::Ledger::task_refusal`]).
        let mut refused: HashSet<i64> = HashSet::new();
        for member in members.values() {
            refused.extend(self.ledger.member_refusals(member.id)?.into_iter().filter_map(|fact| fact.task_id));
        }
        let name = |party: Party| -> Result<String, BoardError> { Ok(party_name_from_map(party, &members)) };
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
            let slot_wait = if unmet_needs || task.state != TaskState::Lined {
                None
            } else {
                // Only a task a refused attempt names can have been moved by hand: no other is read.
                let moved_by_hand = task.assignee.is_some()
                    && refused.contains(&task.id)
                    && self.held_move_waits_for_its_member(task)?;
                slot_wait_from(task, &active_sorted, tasks, &resting, moved_by_hand)
            };
            let refusal = if refused.contains(&task.id) {
                self.ledger.task_refusal(task.id)?.map(|fact| task_refusal_shown(&fact, name)).transpose()?
            } else {
                None
            };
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
    use std::sync::Arc;

    use cf_base::time::ManualClock;
    use cf_ledger::{HandoffOutcome, HandoffRequest, HandoffRun, Ledger, NewMember, StopRun};
    use cf_proto::{MemberRole, Tier};

    use super::*;

    const NOW: u64 = 1_765_500_000_000;
    const RESET: u64 = NOW + 12_000_000;

    struct Team {
        board: Board,
        project: Project,
    }

    impl Team {
        fn new() -> Self {
            let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(NOW)));
            let project = board.ledger().project_add("p", "p", "/work/p", 1).unwrap();
            Self { board, project }
        }

        fn ledger(&self) -> &Ledger {
            self.board.ledger()
        }

        fn member(&self, name: &str, role: MemberRole, backup_of: Option<&Member>) -> Member {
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
                backup_of: backup_of.map(|of| of.id),
            };
            self.ledger().member_add(&new, 1).unwrap()
        }

        /// A worker and its backup.
        fn pair(&self, name: &str) -> (Member, Member) {
            let primary = self.member(name, MemberRole::Worker, None);
            let backup = self.member(&format!("{name}-b"), MemberRole::Worker, Some(&primary));
            (primary, backup)
        }

        /// A task under way on `on`.
        fn task(&self, on: &Member) -> i64 {
            let task = self.ledger().task_add(self.project.id, "Build", "Build it.", 2).unwrap();
            self.ledger().task_set_assignee(task.id, Some(on.id), 3).unwrap();
            self.ledger().task_set_state(task.id, TaskState::Working, 3).unwrap();
            task.id
        }

        fn refused(&self, member: &Member, task: Option<i64>, coverage: RefusalCoverage, to: Option<&Member>) {
            self.fact(member, task, coverage, to, None);
        }

        fn fact(
            &self,
            member: &Member,
            task: Option<i64>,
            coverage: RefusalCoverage,
            to: Option<&Member>,
            stage: Option<i64>,
        ) {
            let fact = Refusal {
                member_id: member.id,
                task_id: task,
                kind: RefusalKind::Usage,
                heading: "Fable limit reached".to_owned(),
                at_ms: NOW,
                provider_reset_ms: Some(RESET),
                coverage,
                to_member_id: to.map(|to| to.id),
                told: false,
                stage_id: stage,
            };
            self.ledger().refusal_record(&fact).unwrap();
        }

        /// `task` staged to move from `from` to `to` by the board, its refusal `moving`; its run.
        fn staged(&self, from: &Member, to: &Member, task: i64) -> (i64, StopRun) {
            let run = StopRun {
                member_id: from.id,
                task_id: Some(task),
                pane_id: format!("pane-{task}"),
                run_gen: 1,
                host_open: self.ledger().host_open(),
            };
            let request = HandoffRequest {
                task_id: task,
                from_member: from.id,
                to_member: to.id,
                why: "limit",
                asked_by: Party::Board,
                run: HandoffRun::Begin(&run),
                reservation: None,
            };
            let stage = self.ledger().pending_handoff_stage(request, None, None, NOW).unwrap();
            self.fact(from, Some(task), RefusalCoverage::Moving, Some(to), Some(stage));
            (stage, run)
        }

        /// Its stop proven, the move committed, and the task with `to`.
        fn moved(&self, from: &Member, to: &Member, task: i64) {
            let (stage, run) = self.staged(from, to, task);
            assert!(self.ledger().record_stop_proof(&run, NOW).unwrap());
            self.ledger().pending_handoff_finish(task, stage, HandoffOutcome::Moved, None, NOW).unwrap();
            self.ledger().task_set_assignee(task, Some(to.id), NOW).unwrap();
        }

        fn limit(&self, member: &Member) -> Option<LimitView> {
            let member = self.ledger().member(member.id).unwrap().unwrap();
            self.board.member_limit(&member, None, false).unwrap()
        }

        fn next(&self, member: &Member) -> NextTry {
            self.board.next_try(&self.ledger().member(member.id).unwrap().unwrap()).unwrap()
        }

        /// The task's refusal, the same alone and in the board's batch.
        fn shown(&self, task: i64) -> Option<TaskRefusalView> {
            let alone = self.board.task_view(&self.ledger().task(task).unwrap().unwrap()).unwrap();
            let tasks = self.ledger().tasks(self.project.id).unwrap();
            let batched = self.board.task_views(self.project.id, &tasks).unwrap();
            assert_eq!(batched.iter().find(|view| view.id == alone.id), Some(&alone));
            alone.refusal
        }
    }

    fn usage(task: i64, coverage: Coverage, next: NextTry) -> LimitView {
        LimitView {
            kind: LimitKind::Usage,
            heading: "Fable limit reached".to_owned(),
            at_ms: Some(NOW),
            task: Some(task_label(task)),
            provider_reset_ms: Some(RESET),
            pause_until_ms: None,
            coverage: Some(coverage),
            next,
        }
    }

    fn on_task(member: &str, coverage: Coverage) -> Option<TaskRefusalView> {
        Some(TaskRefusalView {
            member: member.to_owned(),
            heading: "Fable limit reached".to_owned(),
            at_ms: NOW,
            coverage,
        })
    }

    fn to(name: &str) -> String {
        name.to_owned()
    }

    /// `QM-07`, `QM-A34`, `m-6074`: an automatic move shows on the member while it is staged
    /// (`Moving`), and retires immediately from `member_limit` once the move commits (`Moved`)
    /// while staying on the task (`TaskView.refusal`) as provenance; never on the backup that took
    /// it over. Slot occupancy (`next_try`) stays intact until the task finishes, and once the
    /// task ends the provenance clears too.
    #[test]
    fn an_automatic_move_shows_on_its_origin_and_its_task_and_never_on_the_backup() {
        let team = Team::new();
        let (w0, w0b) = team.pair("w0");
        let staged = team.task(&w0);
        assert_eq!((team.limit(&w0), team.shown(staged)), (None, None));
        let next = NextTry::AfterTask { task: task_label(staged), on: to("w0") };
        assert_eq!(team.next(&w0), next);
        team.staged(&w0, &w0b, staged);
        let moving = Coverage::Moving { to: to("w0-b") };
        assert_eq!(team.limit(&w0), Some(usage(staged, moving.clone(), next)));
        assert_eq!(team.shown(staged), on_task("w0", moving));
        assert_eq!(team.limit(&w0b), None);

        let (w1, b) = team.pair("w1");
        let t = team.task(&w1);
        team.moved(&w1, &b, t);
        let moved = Coverage::Moved { to: to("w1-b"), by: None };
        let next = NextTry::AfterTask { task: task_label(t), on: to("w1-b") };
        assert_eq!(team.limit(&w1), None, "committed move retires active member warning immediately");
        assert_eq!(team.next(&w1), next, "real slot occupancy remains intact while backup runs the task");
        assert_eq!(team.shown(t), on_task("w1", moved), "task provenance stays intact");
        assert_eq!(team.limit(&b), None);
        assert_eq!(team.next(&b), next);

        // Accepted: the attempt ends with it, and the slot's next task tries the primary.
        team.ledger().task_set_state(t, TaskState::Finished, NOW).unwrap();
        team.ledger().task_refusals_end(t).unwrap();
        assert_eq!((team.limit(&w1), team.limit(&b), team.shown(t)), (None, None, None));
        assert_eq!((team.next(&w1), team.next(&b)), (NextTry::TriesFirst, NextTry::NotRunning));
    }

    /// `QM-07`, `QM-A34`: a held or blocked task keeps its slot waiting for it, which the member
    /// view alone would not show; a backup refused too holds the task it took, and the task shows
    /// the backup's own attempt. Each held reason is said by its kind, with tasks and members by
    /// name.
    #[test]
    fn held_and_blocked_tasks_keep_their_slot_waiting_and_say_why() {
        let team = Team::new();
        let (w1, w1b) = team.pair("w1");
        let t1 = team.task(&w1);
        let held = |why| Coverage::Held { why };
        let waits = |task| NextTry::AfterHeld { task: task_label(task) };
        let other = team.task(&team.member("w9", MemberRole::Worker, None));
        for (kept, shown) in [
            (KeptWhy::NoBackup, HeldWhy::NoBackup),
            (KeptWhy::BackupLeft, HeldWhy::BackupLeft),
            (KeptWhy::BackupStopped, HeldWhy::BackupStopped),
            (KeptWhy::BackupBusy(other), HeldWhy::BackupBusy { task: task_label(other) }),
            (KeptWhy::BackupHeld(KeptHold::Model), HeldWhy::BackupHeld { hold: BackupHold::Model }),
            (KeptWhy::BackupHeld(KeptHold::Errors), HeldWhy::BackupHeld { hold: BackupHold::Errors }),
            (KeptWhy::BackupHeld(KeptHold::Other), HeldWhy::BackupHeld { hold: BackupHold::Other }),
            (KeptWhy::AlreadyMoved, HeldWhy::AlreadyMoved),
            (KeptWhy::AlreadySwapped, HeldWhy::AlreadySwapped),
            (KeptWhy::MoveNotCommitted, HeldWhy::MoveNotCommitted { to: to("w1-b") }),
        ] {
            let target = matches!(kept, KeptWhy::MoveNotCommitted).then_some(&w1b);
            team.refused(&w1, Some(t1), RefusalCoverage::Held(kept), target);
            assert_eq!(team.limit(&w1), Some(usage(t1, held(shown.clone()), waits(t1))), "{kept:?}");
            assert_eq!(team.shown(t1), on_task("w1", held(shown)));
            assert_eq!((team.limit(&w1b), team.next(&w1b)), (None, waits(t1)));
            team.ledger().refusal_end(w1.id, Some(t1)).unwrap();
        }
        // An interrupted move whose target the ledger no longer names is said without one: the
        // view stays, and no other member, the backup included, is named for it.
        team.refused(&w1, Some(t1), RefusalCoverage::Held(KeptWhy::MoveNotCommitted), None);
        let untargeted = held(HeldWhy::MoveNotCommitted { to: String::new() });
        assert_eq!(team.limit(&w1), Some(usage(t1, untargeted.clone(), waits(t1))));
        assert_eq!(team.shown(t1), on_task("w1", untargeted));
        team.ledger().refusal_end(w1.id, Some(t1)).unwrap();

        let (w2, w2b) = team.pair("w2");
        let t2 = team.task(&w2);
        let (stage, _) = team.staged(&w2, &w2b, t2);
        team.ledger().pending_handoff_finish(t2, stage, HandoffOutcome::Blocked, None, NOW).unwrap();
        let blocked = Coverage::Blocked { to: to("w2-b") };
        assert_eq!(team.limit(&w2), Some(usage(t2, blocked.clone(), waits(t2))));
        assert_eq!(team.shown(t2), on_task("w2", blocked));

        let (w3, w3b) = team.pair("w3");
        let t3 = team.task(&w3);
        team.moved(&w3, &w3b, t3);
        team.refused(&w3b, Some(t3), RefusalCoverage::Held(KeptWhy::AlreadyMoved), None);
        assert_eq!(team.limit(&w3), None, "primary's moved refusal is retired from active member warnings");
        assert_eq!(team.next(&w3), waits(t3), "primary slot still waits on backup's held task");
        let again = held(HeldWhy::AlreadyMoved);
        assert_eq!(team.limit(&w3b), Some(usage(t3, again.clone(), waits(t3))));
        assert_eq!(team.shown(t3), on_task("w3-b", again));
    }

    /// `QM-07`, `QM-A07`, `QM-A31`: a Lead's swapped seat names where its refused runs are; a live
    /// rate limit is its task alone, with no coverage or time; a model, errors or unrecognised hold
    /// is its pause, never its stored words; old usage and credit holds give nothing; a paused
    /// project, a stopped member and a Chief take nothing next.
    #[test]
    fn a_seat_a_rate_limit_and_a_pause_each_say_only_their_own() {
        let team = Team::new();
        let lead = team.member("lead1", MemberRole::Lead, None);
        let lead_b = team.member("lead1-b", MemberRole::Lead, Some(&lead));
        team.refused(&lead, None, RefusalCoverage::Swapped, Some(&lead_b));
        let swapped = team.limit(&lead).unwrap();
        assert_eq!(swapped.coverage, Some(Coverage::Swapped { runs_on: to("lead1-b") }));
        assert_eq!((swapped.task, swapped.next), (None, NextTry::TriesFirst));
        assert_eq!((team.limit(&lead_b), team.next(&lead_b)), (None, NextTry::NotRunning));
        // An exchange interrupted after its proven stop, its target not kept: no backup is named.
        team.ledger().refusal_end(lead.id, None).unwrap();
        team.refused(&lead, None, RefusalCoverage::Held(KeptWhy::MoveNotCommitted), None);
        let interrupted = team.limit(&lead).unwrap();
        let untargeted = Coverage::Held { why: HeldWhy::MoveNotCommitted { to: String::new() } };
        assert_eq!((interrupted.coverage, interrupted.task), (Some(untargeted), None));

        let w4 = team.member("w4", MemberRole::Worker, None);
        let t4 = team.task(&w4);
        let rate = |paused| team.board.member_limit(&w4, Some(t4), paused).unwrap();
        let next = NextTry::AfterTask { task: task_label(t4), on: to("w4") };
        assert_eq!(
            rate(false),
            Some(LimitView {
                kind: LimitKind::Rate,
                heading: "Rate limited by provider".to_owned(),
                at_ms: None,
                task: Some(task_label(t4)),
                provider_reset_ms: None,
                pause_until_ms: None,
                coverage: None,
                next,
            })
        );
        assert_eq!(rate(true).map(|limit| limit.next), Some(NextTry::NotRunning));
        assert_eq!(team.limit(&w4), None, "nothing kept of a rate limit");

        let w5 = team.member("w5", MemberRole::Worker, None);
        let until = NOW + 3_600_000;
        for (reason, shown) in [
            ("model unavailable or moved", Some((LimitKind::Model, "Model unavailable"))),
            ("its model is unavailable or has been moved", Some((LimitKind::Model, "Model unavailable"))),
            ("repeated harness errors", Some((LimitKind::Errors, "Paused after errors"))),
            ("quota exceeded for key sk-SECRET", Some((LimitKind::Legacy, "On hold"))),
            ("Fable limit reached · routing pause 60 min", Some((LimitKind::Legacy, "On hold"))),
            ("quota reached; resets in about 2 h 0 min", None),
            ("Fable limit reached · routing pause 15 min", None),
            ("account out of credit: provider words", None),
        ] {
            team.ledger().member_cooldown_set(w5.id, until, reason).unwrap();
            let expected = shown.map(|(kind, heading)| LimitView {
                kind,
                heading: heading.to_owned(),
                at_ms: None,
                task: None,
                provider_reset_ms: None,
                pause_until_ms: Some(until),
                coverage: None,
                next: NextTry::NotRunning,
            });
            assert_eq!(team.limit(&w5), expected, "{reason}");
        }
        team.ledger().member_cooldown_clear(w5.id).unwrap();
        assert_eq!((team.limit(&w5), team.next(&w5)), (None, NextTry::TriesFirst));
        team.ledger().member_set_stopped(w5.id, true).unwrap();
        assert_eq!(team.next(&w5), NextTry::NotRunning);
        assert_eq!(team.next(&team.member("chief", cf_proto::MemberRole::Chief, None)), NextTry::NotRunning);
    }

    /// `QM-07`, `QM-A07`, `QM-A32`, `m-6074`: once a held task moves to another member, the
    /// origin member's active warning retires immediately (never falling back to `Moved`, even
    /// after later rate limits or operative holds clear), while the moved task keeps its origin
    /// provenance (`TaskView.refusal`) untouched. Newer indications on new work (`Rate`, operative
    /// pauses, `Held`, `Moving`, `Blocked`) all render normally on the origin member.
    #[test]
    fn a_current_indication_on_new_work_comes_before_an_older_move() {
        let team = Team::new();
        let w3 = team.member("w3", MemberRole::Worker, None);
        let w4 = team.member("w4", MemberRole::Worker, None);
        let t9 = team.task(&w3);
        team.refused(&w3, Some(t9), RefusalCoverage::Held(KeptWhy::NoBackup), None);
        let run = StopRun {
            member_id: w3.id,
            task_id: Some(t9),
            pane_id: format!("pane-{t9}"),
            run_gen: 1,
            host_open: team.ledger().host_open(),
        };
        let request = HandoffRequest {
            task_id: t9,
            from_member: w3.id,
            to_member: w4.id,
            why: "reassigned",
            asked_by: Party::Person,
            run: HandoffRun::Begin(&run),
            reservation: None,
        };
        let stage = team.ledger().pending_handoff_stage(request, None, None, NOW).unwrap();
        assert!(team.ledger().record_stop_proof(&run, NOW).unwrap());
        team.ledger().pending_handoff_finish(t9, stage, HandoffOutcome::Moved, None, NOW).unwrap();
        team.ledger().task_set_assignee(t9, Some(w4.id), NOW).unwrap();
        let t10 = team.task(&w3);

        let limit =
            |rate| team.board.member_limit(&team.ledger().member(w3.id).unwrap().unwrap(), rate, false).unwrap();
        let on_t10 = NextTry::AfterTask { task: task_label(t10), on: to("w3") };
        let moved = Coverage::Moved { to: to("w4"), by: Some(to("you")) };
        let projections = || {
            assert_eq!(team.shown(t9), on_task("w3", moved.clone()), "the moved task keeps its origin");
            assert_eq!(team.limit(&w4), None, "its new holder is not marked");
        };
        assert_eq!(limit(None), None, "committed move retires active member warning immediately");
        assert_eq!(team.shown(t10), None);
        projections();

        let rate = Some(LimitView {
            kind: LimitKind::Rate,
            heading: "Rate limited by provider".to_owned(),
            at_ms: None,
            task: Some(task_label(t10)),
            provider_reset_ms: None,
            pause_until_ms: None,
            coverage: None,
            next: on_t10.clone(),
        });
        assert_eq!(limit(Some(t10)), rate, "the new work's live rate limit, not the moved task");
        assert_eq!(team.shown(t10), None);
        projections();
        assert_eq!(limit(None), None, "once the rate limit clears, old moved refusal stays retired");

        let until = NOW + 3_600_000;
        for (reason, kind, heading) in [
            ("repeated harness errors", LimitKind::Errors, "Paused after errors"),
            ("model unavailable or moved", LimitKind::Model, "Model unavailable"),
            ("quota exceeded for key sk-SECRET", LimitKind::Legacy, "On hold"),
        ] {
            team.ledger().member_cooldown_set(w3.id, until, reason).unwrap();
            let paused = LimitView {
                kind,
                heading: heading.to_owned(),
                at_ms: None,
                task: None,
                provider_reset_ms: None,
                pause_until_ms: Some(until),
                coverage: None,
                next: on_t10.clone(),
            };
            assert_eq!(limit(None), Some(paused), "{reason}");
            assert_eq!(limit(Some(t10)), rate, "{reason}: a live rate limit first");
            projections();
        }
        // An old usage hold is history, and the committed move stays retired too.
        team.ledger().member_cooldown_set(w3.id, until, "quota reached; resets in about 2 h 0 min").unwrap();
        assert_eq!(limit(None), None);
        team.ledger().member_cooldown_clear(w3.id).unwrap();
        assert_eq!(limit(None), None, "once the pause clears, old moved refusal stays retired");

        // An attempt of its own that keeps the new work comes before a rate limit and a pause.
        team.ledger().member_cooldown_set(w3.id, until, "repeated harness errors").unwrap();
        team.refused(&w3, Some(t10), RefusalCoverage::Held(KeptWhy::NoBackup), None);
        let held = Coverage::Held { why: HeldWhy::NoBackup };
        let waits = NextTry::AfterHeld { task: task_label(t10) };
        let kept = Some(usage(t10, held.clone(), waits.clone()));
        assert_eq!((limit(None), limit(Some(t10))), (kept.clone(), kept));
        assert_eq!(team.shown(t10), on_task("w3", held));
        projections();
        team.ledger().refusal_end(w3.id, Some(t10)).unwrap();
        team.ledger().member_cooldown_clear(w3.id).unwrap();
        let (stage, _) = team.staged(&w3, &w4, t10);
        let moving = Coverage::Moving { to: to("w4") };
        assert_eq!(limit(Some(t10)), Some(usage(t10, moving.clone(), on_t10)));
        assert_eq!(team.shown(t10), on_task("w3", moving));
        team.ledger().pending_handoff_finish(t10, stage, HandoffOutcome::Blocked, None, NOW).unwrap();
        let blocked = Coverage::Blocked { to: to("w4") };
        assert_eq!(limit(Some(t10)), Some(usage(t10, blocked.clone(), waits)));
        assert_eq!(team.shown(t10), on_task("w3", blocked));
        projections();
    }

    /// `m-6074`: owner repro — `@fe2` hit quota on a task, `@chief` reassigned it to `@fe1`
    /// (now `Done` awaiting acceptance), and `@fe2-backup` was configured. `@fe2` must have no
    /// active `member_limit` immediately (before acceptance), while the task keeps its `Moved`
    /// provenance (`TaskView.refusal`) intact.
    #[test]
    fn moved_refusal_retires_member_limit_immediately_before_acceptance_while_keeping_task_provenance() {
        let team = Team::new();
        let chief = team.member("chief", MemberRole::Chief, None);
        let fe1 = team.member("fe1", MemberRole::Frontend, None);
        let fe2 = team.member("fe2", MemberRole::Frontend, None);
        let task = team.task(&fe2);
        team.refused(&fe2, Some(task), RefusalCoverage::Held(KeptWhy::NoBackup), None);
        assert!(team.limit(&fe2).is_some(), "active hold shows while task is held");

        let run = StopRun {
            member_id: fe2.id,
            task_id: Some(task),
            pane_id: format!("pane-{task}"),
            run_gen: 1,
            host_open: team.ledger().host_open(),
        };
        let stage = team
            .ledger()
            .pending_handoff_stage(
                HandoffRequest {
                    task_id: task,
                    from_member: fe2.id,
                    to_member: fe1.id,
                    why: "Fable limit reached",
                    asked_by: Party::Member(chief.id),
                    run: HandoffRun::Begin(&run),
                    reservation: None,
                },
                None,
                None,
                NOW,
            )
            .unwrap();
        assert!(team.ledger().record_stop_proof(&run, NOW).unwrap());
        team.ledger().pending_handoff_finish(task, stage, HandoffOutcome::Moved, None, NOW).unwrap();
        team.ledger().task_set_assignee(task, Some(fe1.id), NOW).unwrap();
        team.ledger().task_set_state(task, TaskState::Done, NOW).unwrap();
        let fe2_backup = team.member("fe2-backup", MemberRole::Frontend, Some(&fe2));

        assert_eq!(team.limit(&fe2), None, "@fe2 active limit retires immediately on move commit");
        assert_eq!(team.limit(&fe2_backup), None);
        assert_eq!(team.limit(&fe1), None);
        assert_eq!(team.next(&fe2), NextTry::TriesFirst);
        assert_eq!(
            team.shown(task),
            on_task("fe2", Coverage::Moved { to: to("fe1"), by: Some(to("chief")) }),
            "task refusal provenance stays intact while awaiting acceptance"
        );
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

    /// `QM-07`: a move's reply names the member it was asked to go to, and its assignee as the
    /// ledger holds it when the reply is made, not as asked.
    #[test]
    fn a_moves_assignee_is_read_from_the_ledger_and_never_from_its_target() {
        let team = Team::new();
        let (w1, b) = team.pair("w1");
        let t = team.task(&w1);
        let waits = team.board.move_view(t, b.id, MoveOutcome::AfterTurn, None).unwrap();
        assert_eq!((waits.to.as_str(), waits.assignee.as_str()), ("w1-b", "w1"));
        team.ledger().task_set_assignee(t, Some(b.id), NOW).unwrap();
        let moved = team.board.move_view(t, b.id, MoveOutcome::Moved, None).unwrap();
        assert_eq!(
            moved,
            MoveView {
                task: task_label(t),
                to: to("w1-b"),
                assignee: to("w1-b"),
                outcome: MoveOutcome::Moved,
                why: None
            }
        );
    }
}
