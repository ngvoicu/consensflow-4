use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use cf_ledger::{Check, Member, Message, Party, Project, Task};
use cf_proto::board::{message_label, task_label, BOARD, PERSON};
use cf_proto::{CheckView, MessageKind, MessageView, ProjectView, RouteView, SlotWait, TaskState, TaskView};

use super::{Board, BoardError, Caller};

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

/// Why a `Lined` task has not started. `resting`: the members on an active cooldown, with when
/// each cooldown ends; a task does not go to a resting holder (it goes to its free backup, or
/// waits; a continuation waits), so a resting holder is no free one (`A11-06`). A `Resting`
/// wait carries the earliest end among the rests that hold the slot back: whichever of those
/// members wakes first frees it.
fn slot_wait_from(
    task: &Task,
    active_members: &[&Member],
    all_tasks: &[Task],
    resting: &HashMap<i64, u64>,
) -> Option<SlotWait> {
    if task.state != TaskState::Lined {
        return None;
    }
    let holders: Vec<&Member> = match (task.assignee, task.route) {
        (Some(id), _) => active_members.iter().copied().filter(|m| m.id == id).collect(),
        (None, Some(route)) => active_members
            .iter()
            .copied()
            .filter(|m| {
                m.backup_of.is_none() && m.role == route.role && (!route.role.has_tier() || m.tier == route.tier)
            })
            .collect(),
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
        // A continuation waits for its own member's session, backup or not.
        let rests = resting.get(&holder.id).copied();
        let may_go_to_backup = task.continue_from_task_id.is_none() && holder.role.takes_tasks();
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
        }
    }

    pub fn task_view(&self, task: &Task) -> Result<TaskView, BoardError> {
        let (assignee, assignee_role) = match task.assignee {
            Some(id) => match self.ledger.member(id)? {
                Some(member) => (Some(member.name), Some(member.role)),
                None => (Some(format!("member-{id}")), None),
            },
            None => (None, None),
        };
        let needs_ids = self.ledger.task_dependencies_of(task.id)?;
        let slot_wait = if task.state == TaskState::Lined {
            let all_tasks = self.ledger.tasks(task.project_id)?;
            let unmet_needs = needs_ids.iter().any(|need_id| {
                all_tasks
                    .iter()
                    .find(|t| t.id == *need_id)
                    .is_some_and(|t| !matches!(t.state, TaskState::Finished | TaskState::Checked))
            });
            if unmet_needs {
                None
            } else {
                let active = self.ledger.members(task.project_id)?;
                let active_refs: Vec<&Member> = active.iter().collect();
                let resting = self.resting(&active_refs)?;
                slot_wait_from(task, &active_refs, &all_tasks, &resting)
            }
        } else {
            None
        };
        let needs = (!needs_ids.is_empty()).then(|| needs_ids.into_iter().map(task_label).collect());
        let answer_queued = self.answers_queued(std::slice::from_ref(task))?.contains(&task.id);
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
            routed: task.route.map(|route| RouteView { role: route.role, tier: route.tier, asked: route.asked }),
            assignee_role,
            parent_feature_id: task.parent_feature_id.map(task_label),
            needs,
            continue_from: task.continue_from_task_id.map(task_label),
            slot_wait,
            answer_queued,
        })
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
        let task_states: HashMap<i64, TaskState> = tasks.iter().map(|t| (t.id, t.state)).collect();
        let mut active_sorted: Vec<&Member> = members.values().filter(|m| !m.left).collect();
        active_sorted.sort_by_key(|m| m.id);
        let resting = self.resting(&active_sorted)?;
        let answers_queued = self.answers_queued(tasks)?;
        let mut out = Vec::with_capacity(tasks.len());
        for task in tasks {
            let (assignee, assignee_role) = match task.assignee {
                Some(id) => match members.get(&id) {
                    Some(member) => (Some(member.name.clone()), Some(member.role)),
                    None => (Some(format!("member-{id}")), None),
                },
                None => (None, None),
            };
            let need_ids = deps_by_task.remove(&task.id).unwrap_or_default();
            let unmet_needs = need_ids.iter().any(|need_id| {
                task_states.get(need_id).is_some_and(|st| !matches!(st, TaskState::Finished | TaskState::Checked))
            });
            let needs = (!need_ids.is_empty()).then(|| need_ids.into_iter().map(task_label).collect());
            let slot_wait = if unmet_needs { None } else { slot_wait_from(task, &active_sorted, tasks, &resting) };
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
                routed: task.route.map(|route| RouteView { role: route.role, tier: route.tier, asked: route.asked }),
                assignee_role,
                parent_feature_id: task.parent_feature_id.map(task_label),
                needs,
                continue_from: task.continue_from_task_id.map(task_label),
                slot_wait,
                answer_queued: answers_queued.contains(&task.id),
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
            });
        }
        Ok(out)
    }
}
