use cf_ledger::{Member, Message, NewMessage, Party, Project, Task};
use cf_proto::board::{message_label, parse_label, task_label};
use cf_proto::{MemberRole, MessageKind, TaskState};

use super::{in_hand, is_person_target, refused, state_word, Board, BoardError, Caller, Said};
use crate::text;

/// The task a `say` is written to: `T-<n>` alone, with its capital `T`, which no member's
/// lowercase name can be (`member_name_is_plain`).
fn task_named(to: &str) -> Option<i64> {
    to.trim().starts_with("T-").then(|| parse_label('T', to)).flatten()
}

/// The most body text one read brings together, in bytes (`T-415`): well under what one reply
/// may be (`MAX_IPC_LINE_BYTES`, 16 MiB), with room for JSON escaping and what goes beside
/// it. The first message is brought whatever its size, as it always was.
pub(super) const BATCH_BODY_LIMIT: usize = 2 * 1024 * 1024;

/// The most messages one read brings together (`T-415`).
pub(super) const BATCH_MESSAGES_LIMIT: usize = 32;

/// How many of the messages at the head of a coordinator's queue are brought in one read
/// (`T-415`): one, or a run of notes from the team about one task with the result of that
/// task that comes right after them, if one does. Nothing else is brought with another: not
/// a note about no task, nor one about another task, nor what the person wrote (it has a
/// turn of its own), nor a question (it waits for its answer in a turn of its own), nor a
/// task, a hand-over, an answer or a reminder. A run is cut short at [`BATCH_BODY_LIMIT`]
/// bytes of body or [`BATCH_MESSAGES_LIMIT`] messages: the rest waits, unread, for the next
/// read, which starts a run of its own.
fn brought_together(queue: &[Message]) -> usize {
    let Some(head) = queue.first() else {
        return 0;
    };
    let from_the_team = |message: &Message| matches!(message.from, Party::Member(_));
    let Some(task) = head.task_id.filter(|_| head.kind == MessageKind::Note && from_the_team(head)) else {
        return 1;
    };
    let mut together = 1;
    let mut bytes = head.body.len();
    for next in &queue[1..] {
        if next.task_id != Some(task) || !from_the_team(next) {
            break;
        }
        if !matches!(next.kind, MessageKind::Note | MessageKind::Result) {
            break;
        }
        let more = bytes.saturating_add(next.body.len());
        if together >= BATCH_MESSAGES_LIMIT || more > BATCH_BODY_LIMIT {
            break;
        }
        together += 1;
        bytes = more;
        // The result ends the run: what comes after it is brought on its own.
        if next.kind == MessageKind::Result {
            break;
        }
    }
    together
}

/// Where an answer to a question goes ([`Board::answer_route`]).
enum AnswerRoute {
    /// To its asker, as written.
    Asker,
    /// To `to`, which holds `task` now, as the answer to `asker`'s question about it.
    Moved { to: i64, asker: String, task: i64 },
    /// As `Moved`, to `to`, in whose line `task` waits by a held move (QM-05): kept for the brief
    /// `to` is given with it, read as it is written, so nothing is brought to `to` before then.
    InLine { to: i64, asker: String, task: i64 },
}

/// Whether a task is over: finished, checked or cancelled.
fn is_terminal(state: TaskState) -> bool {
    matches!(state, TaskState::Finished | TaskState::Checked | TaskState::Cancelled)
}

pub(crate) const DEFAULT_LOG_PAGE_LIMIT: usize = 50;
pub(crate) const MAX_LOG_PAGE_LIMIT: usize = 500;

impl Board {
    // Messages

    /// Whom `name` names: the person by one of its names; a member by its exact name; and only
    /// when no member is so named, `chief` (any case) for the project's active Chief.
    pub(super) fn party_named(&self, project: &Project, name: &str) -> Result<Party, BoardError> {
        if is_person_target(name) {
            return Ok(Party::Person);
        }
        if let Some(member) = self.ledger.member_by_name(project.id, name)? {
            return Ok(Party::Member(member.id));
        }
        if name.eq_ignore_ascii_case("chief") {
            return Ok(Party::Member(self.chief_of(project.id)?.id));
        }
        Err(BoardError::NotFound(format!("no team member is named {name}")))
    }

    /// A plain message from the caller to a member, or to the person.
    pub fn say(&self, caller: &Caller, project: &Project, to: &str, body: &str) -> Result<Message, BoardError> {
        self.say_about(caller, project, to, body, None)
    }

    /// A plain message from the caller to a member (optionally targeting a specific open task
    /// terminal `task_id` when the member holds multiple concurrent tasks, `ARCH-19`), or to the person.
    pub fn say_about(
        &self,
        caller: &Caller,
        project: &Project,
        to: &str,
        body: &str,
        task_id: Option<i64>,
    ) -> Result<Message, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.say_as_one(caller, project, to, body, task_id))
    }

    /// What the caller writes with `say` (`BFR-07`): to a member or the person, as
    /// [`Board::say_about`]; or about a task, named as `to` (`T-<n>`), or `--task` of a member
    /// it waits in line for ([`Board::tell_task`]).
    pub fn say_or_tell(
        &self,
        caller: &Caller,
        project: &Project,
        to: &str,
        body: &str,
        task_id: Option<i64>,
    ) -> Result<Said, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| {
            let named = task_named(to);
            if let (Some(named), Some(other)) = (named, task_id) {
                if named != other {
                    return refused(format!("{} and {} are two tasks: name one", task_label(named), task_label(other)));
                }
            }
            if let Some(id) = named {
                return self.tell_task(caller, project, id, None, body);
            }
            let coordinates = !matches!(caller, Caller::Member(member) if member.role.takes_tasks());
            if let Some(id) = task_id.filter(|_| coordinates) {
                let lined =
                    self.ledger.task(id)?.is_some_and(|t| t.project_id == project.id && t.state == TaskState::Lined);
                if let (true, Ok(Party::Member(reader))) = (lined, self.party_named(project, to)) {
                    if let Some(worker) = self.ledger.member(reader)?.filter(|m| m.role.takes_tasks()) {
                        return self.tell_task(caller, project, id, Some(&worker), body);
                    }
                }
            }
            self.say_as_one(caller, project, to, body, task_id).map(Said::Message)
        })
    }

    /// What the caller tells a task (`BFR-07`): added to its brief while no member has it to
    /// read (in the backlog, in line, or given with its task message still unread, rewritten
    /// in place); else a note to whoever holds it. `worker`: the member named with `--task`
    /// for a task in line, which must be the one it waits for.
    fn tell_task(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        worker: Option<&Member>,
        body: &str,
    ) -> Result<Said, BoardError> {
        let label = task_label(task_id);
        match caller {
            Caller::Member(member) if member.role.takes_tasks() => {
                return refused(format!(
                    "a member that takes tasks writes to whoever gave it its task, not to a task: say it without {label}"
                ));
            }
            Caller::Member(member) if member.role.is_counsel() => {
                return refused("Counsel writes to the Chief: the Chief decides what a task is told");
            }
            _ => {}
        }
        let task = self.task_in(project, task_id)?;
        if matches!(task.state, TaskState::Finished | TaskState::Checked | TaskState::Cancelled) {
            return refused(format!("{label} is closed: nothing more is told to it"));
        }
        let holder = match task.assignee {
            Some(id) => self.ledger.member(id)?,
            None => None,
        };
        let route_role = task.route.as_ref().map(|route| route.role);
        if holder.as_ref().map(|holder| holder.role).or(route_role).is_some_and(|role| !role.takes_tasks()) {
            return refused(format!("{label} is a lead's feature: write to its lead"));
        }
        if matches!(caller, Caller::Member(member) if member.role == MemberRole::Lead)
            && self.owner_of(&task)? != caller.party()
        {
            return refused(format!("{label} is not a task you gave: a lead tells only its own tasks"));
        }
        if let Some(worker) = worker {
            // Nobody's yet, after a task (`--after`): it waits for whoever holds that one, or its role.
            let source = self.session_from(project, task.clone())?;
            let holder = match source.assignee {
                Some(id) => self.ledger.member(id)?,
                None => None,
            };
            let route_role = source.route.as_ref().map(|route| route.role);
            let meant = match &holder {
                Some(holder) => holder.id == worker.id,
                None => route_role.map(MemberRole::effective) == Some(worker.role.effective()),
            };
            if !meant {
                let waits_for = holder.as_ref().map_or_else(
                    || {
                        route_role
                            .map_or_else(|| "its member".to_owned(), |role| format!("a {}", role.effective().word()))
                    },
                    |holder| holder.name.clone(),
                );
                return refused(format!(
                    "{label} waits in line for {waits_for}, not {}: say it to {label} itself, and it is added to its brief",
                    worker.name
                ));
            }
        }
        let told = || -> Result<Task, BoardError> {
            let brief = text::brief_told(&task.brief, &self.writer_name(caller.party())?, body);
            self.ledger.task_set_brief(task.id, &brief)?;
            self.reread(task.id)
        };
        match (task.state, &holder) {
            (TaskState::Backlog | TaskState::Lined, _) => return told().map(Said::Brief),
            // Given, and its task message not read yet: what it is told is read with the task.
            (TaskState::Queued, Some(holder)) => {
                let given = self.given_body(&task)?;
                let unread = self.ledger.unread_for_member(holder.id)?.into_iter().find(|message| {
                    message.task_id == Some(task.id) && message.kind == MessageKind::Task && message.body == given
                });
                if let Some(unread) = unread {
                    let task = told()?;
                    self.ledger.message_set_body(unread.id, &self.given_body(&task)?)?;
                    return Ok(Said::Brief(task));
                }
            }
            _ => {}
        }
        let Some(holder) = holder else {
            return refused(format!("{label} is held by nobody"));
        };
        self.say_as_one(caller, project, &holder.name, body, Some(task.id)).map(Said::Message)
    }

    fn say_as_one(
        &self,
        caller: &Caller,
        project: &Project,
        to: &str,
        body: &str,
        task_id: Option<i64>,
    ) -> Result<Message, BoardError> {
        // A member that takes tasks writes to whoever gave the task it holds, whatever name it
        // writes (ConsensFlow 3's rule): cf4 says where it went.
        let (to, mut about) = match caller {
            Caller::Member(member) if member.role.takes_tasks() => self.note_goes_to(member)?,
            _ => (self.party_named(project, to)?, None),
        };
        if let Caller::Member(member) = caller {
            if to == Party::Member(member.id) {
                return refused("a team member does not write to itself");
            }
        }
        // Refuse writing to a Lead's backup row: it is a set of runs, not a standing seat.
        if let Party::Member(id) = to {
            if let Some(reader) = self.ledger.member(id)?.filter(|m| !m.left) {
                if let Some(of_id) = reader.backup_of.filter(|_| !reader.role.takes_tasks()) {
                    let of = self.party_name(Party::Member(of_id))?;
                    return refused(format!("{} is {of}'s backup: write to {of}", reader.name));
                }
            }
        }
        // The human talks only to the Chief and Counsel on the board (Leads hear from the Chief).
        if matches!(caller, Caller::Person) {
            if let Party::Member(id) = to {
                if self.ledger.member(id)?.is_some_and(|m| !m.left && m.standing() && m.role == MemberRole::Lead) {
                    return refused("tell the Chief: a lead hears from the Chief");
                }
            }
        }
        // A Lead writes only to the Chief and to workers holding tasks it gave.
        if let Caller::Member(sender) = caller {
            if sender.role == MemberRole::Lead {
                let chief = self.chief_of(project.id)?.name;
                match to {
                    Party::Person | Party::Board => {
                        return refused(format!(
                            "a lead writes to the Chief (@{chief}) or to a worker holding a task it gave"
                        ));
                    }
                    Party::Member(id) => {
                        let reader =
                            self.ledger.member(id)?.filter(|m| !m.left).ok_or_else(|| {
                                BoardError::NotFound(format!("no active team member is named {to:?}"))
                            })?;
                        if reader.role != MemberRole::Chief && !reader.role.takes_tasks() {
                            return refused(format!(
                                "a lead writes to the Chief (@{chief}) or to a worker holding a task it gave"
                            ));
                        }
                    }
                }
            }
        }
        let counsel_gated = match caller {
            Caller::Member(member) if member.role.is_counsel() => match to {
                Party::Person => false,
                Party::Member(id) => {
                    let reader = self
                        .ledger
                        .member(id)?
                        .filter(|m| !m.left)
                        .ok_or_else(|| BoardError::NotFound(format!("no active team member is named {to:?}")))?;
                    if !(reader.standing() && reader.role == MemberRole::Chief) {
                        return refused(if reader.role.is_counsel() {
                            "Counsel cannot write to another Counsel".to_owned()
                        } else {
                            "Counsel writes to the Chief: the Chief decides what a lead hears".to_owned()
                        });
                    }
                    true
                }
                Party::Board => return refused("cannot write to the board"),
            },
            _ => false,
        };
        if let Party::Member(id) = to {
            let reader = self.ledger.member(id)?;
            if let Some(worker) = reader.as_ref().filter(|member| member.role.takes_tasks()) {
                match task_id {
                    Some(tid) => {
                        let task = self.task_in(project, tid)?;
                        if task.assignee != Some(worker.id) || !in_hand(task.state) {
                            return refused(format!(
                                "{} does not hold {} open; name an open task of {}",
                                worker.name,
                                task_label(tid),
                                worker.name
                            ));
                        }
                        if matches!(caller, Caller::Member(sender) if sender.role == MemberRole::Lead)
                            && self.owner_of(&task)? != caller.party()
                        {
                            return refused(format!(
                                "{} does not hold a task you gave: a lead only writes to workers on its own tasks",
                                worker.name
                            ));
                        }
                        self.new_round(task.id)?;
                        about = Some(task.id);
                    }
                    None => {
                        let open = self.ledger.open_tasks_of(worker.id)?;
                        match open.as_slice() {
                            [] => {
                                return refused(format!(
                                    "{name} holds no task, and a worker with no task has no terminal \
                                     to read in. Put what it should know into the brief of its next task, \
                                     given to {name}",
                                    name = worker.name
                                ));
                            }
                            [only] => {
                                if matches!(caller, Caller::Member(sender) if sender.role == MemberRole::Lead)
                                    && self.owner_of(only)? != caller.party()
                                {
                                    return refused(format!(
                                        "{} does not hold a task you gave: a lead only writes to workers on its own tasks",
                                        worker.name
                                    ));
                                }
                                self.new_round(only.id)?;
                                about = Some(only.id);
                            }
                            many => {
                                let labels: Vec<String> = many.iter().map(|t| task_label(t.id)).collect();
                                return refused(format!(
                                    "{name} holds {} open tasks ({}); name the task you are writing about",
                                    many.len(),
                                    labels.join(", "),
                                    name = worker.name
                                ));
                            }
                        }
                    }
                }
            } else {
                if let Some(tid) = task_id {
                    let task = self.task_in(project, tid)?;
                    about = Some(task.id);
                }
                if !counsel_gated {
                    if let Some(task) = self.ledger.open_task_of(id)? {
                        self.new_round(task.id)?;
                    }
                }
            }
        }
        let mut msg = self.send(
            &NewMessage {
                project_id: project.id,
                to,
                from: caller.party(),
                task_id: about,
                kind: MessageKind::Note,
                body,
                reply_to: None,
                subject_member_id: None,
            },
            self.now(),
        )?;
        if counsel_gated {
            self.ledger.message_set_withheld(msg.id, Some(cf_proto::Withheld::Pending))?;
            msg.withheld = Some(cf_proto::Withheld::Pending);
        }
        Ok(msg)
    }

    /// Where a note of a member that takes tasks goes, and the task it is about: whoever gave
    /// the task it holds (the person, when the person gave it); the Chief when it holds none,
    /// or when whoever gave it is no longer on the team.
    fn note_goes_to(&self, member: &Member) -> Result<(Party, Option<i64>), BoardError> {
        let chief = || self.chief_of(member.project_id).map(|chief| Party::Member(chief.id));
        let Some(task) = self.held_task(member)? else {
            return Ok((chief()?, None));
        };
        let to = match task.given_by {
            None => Party::Person,
            Some(giver) => match self.ledger.member(giver)? {
                Some(giver) if giver.project_id == member.project_id && !giver.left => Party::Member(giver.id),
                _ => chief()?,
            },
        };
        Ok((to, Some(task.id)))
    }

    /// What the caller has not read, now read. Reading a task is what starts it.
    /// What is new for the caller, read now: for the person, everything; for a member, the
    /// one message it is brought next (see [`Board::next_unread`]), or nothing. A coordinator
    /// is brought a run of notes about one task, with that task's result right after them,
    /// together (`T-415`).
    pub fn inbox(&self, caller: &Caller, project: &Project) -> Result<Vec<Message>, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.inbox_as_one(caller, project))
    }

    /// What waits for a member in one terminal of its ([`Board::unread_in`]), in the order it is
    /// brought there: its task first (given, or sent back), which is the work itself; then what
    /// the person wrote; then the rest. Each as it came, oldest first.
    pub(super) fn queue_of(&self, member: &Member) -> Result<Vec<Message>, BoardError> {
        let mut waiting = self.unread_in(member)?;
        // Kept in the order they came within each kind: the sort is a stable one.
        // A Switch's hand-over goes ahead of all: it says what the rest is. An answer
        // goes ahead of the rest, and a nudge behind it: it only repeats what waited.
        waiting.sort_by_key(|message| match (message.kind, message.from) {
            (MessageKind::Handover, _) => 0,
            (MessageKind::Task, _) => 1,
            (_, Party::Person) => 2,
            (MessageKind::Answer, _) => 3,
            (MessageKind::Nudge, _) => 5,
            _ => 4,
        });
        Ok(waiting)
    }

    /// How many messages wait in the terminal of `task` and the ID of the one brought next
    /// (the head of the ordered queue), computed from a single queue pass.
    pub fn unread_queue_summary(&self, member_id: i64, task: Option<i64>) -> Result<(usize, Option<i64>), BoardError> {
        let Some(member) = self.in_terminal(member_id, task)? else {
            return Ok((0, None));
        };
        let queue = self.queue_of(&member)?;
        Ok((queue.len(), queue.first().map(|message| message.id)))
    }

    /// The message a member is brought next in the terminal of `task` (the Chief's or a lead's
    /// one terminal, whatever `task` says): the head of what waits there.
    pub fn next_unread(&self, member_id: i64, task: Option<i64>) -> Result<Option<i64>, BoardError> {
        Ok(self.unread_queue_summary(member_id, task)?.1)
    }

    /// The newest message that waits in the terminal of `task`.
    pub fn newest_unread(&self, member_id: i64, task: Option<i64>) -> Result<Option<i64>, BoardError> {
        let Some(member) = self.in_terminal(member_id, task)? else {
            return Ok(None);
        };
        Ok(self.unread_in(&member)?.iter().map(|message| message.id).max())
    }

    /// How many messages wait in the terminal of `task`.
    pub fn waiting_for(&self, member_id: i64, task: Option<i64>) -> Result<usize, BoardError> {
        let Some(member) = self.in_terminal(member_id, task)? else {
            return Ok(0);
        };
        Ok(self.unread_in(&member)?.len())
    }

    fn inbox_as_one(&self, caller: &Caller, project: &Project) -> Result<Vec<Message>, BoardError> {
        let now = self.now();
        let unread: Vec<Message> = match caller {
            Caller::Person => self.ledger.unread_for_person(project.id)?,
            // A member is brought one message at a time: each gets a turn of its own, and
            // none is skimmed past in a pile. The rest wait, and stay unread. A member that
            // takes tasks reads in each task's terminal what is that task's. A coordinator is
            // brought the notes a member sent about one task, and the result of that task
            // that follows them, in one turn: a turn for each would only wake it to read on
            // (`T-415`).
            Caller::Member(member) => {
                let queue = self.queue_of(member)?;
                let take = if member.role.takes_tasks() { 1 } else { brought_together(&queue) };
                queue.into_iter().take(take).collect()
            }
        };
        let mut messages = Vec::with_capacity(unread.len());
        let mut ids = Vec::new();
        for mut message in unread {
            // Earlier stores may still name dependents that have since finished or outcomes since resolved.
            if !self.refresh_held_note(&mut message, now)? {
                continue;
            }
            // Keep a person's open question unread until answered or dismissed. Show a closed one
            // once, already marked read so the person isn't offered an answer (`T-378`).
            if caller == &Caller::Person && message.kind == MessageKind::Question {
                if self.question_waits(&message)? {
                    messages.push(message);
                    continue;
                }
                message.read_at_ms = Some(now);
            }
            ids.push(message.id);
            messages.push(message);
        }
        self.ledger.mark_read(&ids, now)?;
        if let Caller::Member(member) = caller {
            for message in &messages {
                let starts = match message.kind {
                    MessageKind::Task => Some(TaskState::Queued),
                    MessageKind::Answer => Some(TaskState::Waiting),
                    _ => None,
                };
                let Some(from_state) = starts else { continue };
                let task = match (message.task_id, message.kind) {
                    (Some(id), _) => self.ledger.task(id)?,
                    // The answer to a question about no task frees no task: one waiting in its
                    // hand waits for the answer to its own question (`T-378`).
                    (None, MessageKind::Answer) => None,
                    (None, _) => self.held_task(member)?,
                };
                if let Some(task) = task {
                    if task.assignee == Some(member.id) && task.state == from_state {
                        self.ledger.task_set_state(task.id, TaskState::Working, now)?;
                    }
                }
            }
            // Somebody was told that this very message did not get to the member, and it is
            // read now: they are told that as well, so that nobody looks into what is over.
            // Said of the message that had not arrived, and of no other: a member is brought
            // one message at a time, and what it reads first may be the person's line that
            // went ahead, with the one that did not arrive still waiting.
            for message in messages.iter().filter(|message| message.said_unreached) {
                self.ledger.message_set_said_unreached(message.id, false)?;
                // The task named is the one the message is about, when it is about one (a
                // task given or sent back, the board's reminder). Not the task the member
                // holds now: a line that waited through an accept is read under the next
                // task, and is not that task's.
                let about = match message.task_id {
                    Some(id) => self.ledger.task(id)?.filter(|t| {
                        !matches!(t.state, TaskState::Finished | TaskState::Checked | TaskState::Cancelled)
                    }),
                    None => None,
                };
                self.read_after_all(member, about.as_ref())?;
                // What its worker does from here is told of anew.
                if member.role.takes_tasks() {
                    if let Some(task) = self.held_task(member)? {
                        self.ledger.task_set_told(task.id, false)?;
                    }
                }
            }
        }
        Ok(messages)
    }

    /// A question from a member about the work it holds: `task`, named, or with none named
    /// the one it holds. It goes to whoever owns that work: a worker's to the coordinator
    /// that gave its task, a lead's to the Chief, the Chief's to the person. A lead with a feature
    /// sent back to it beside the one in its hand names which feature it asks about; a question
    /// about the one sent back changes nothing of the one in its hand.
    pub fn ask(&self, caller: &Caller, task: Option<i64>, question: &str) -> Result<Message, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.ask_as_one(caller, task, question))
    }

    fn ask_as_one(&self, caller: &Caller, task_id: Option<i64>, question: &str) -> Result<Message, BoardError> {
        let Caller::Member(member) = caller else {
            return refused("ask is for a team member; to write to a team member, say it to them instead");
        };
        if member.role.is_counsel() {
            return refused(
                "Counsel answers directly in its terminal or writes to the user — ask is not available to Counsel",
            );
        }
        let now = self.now();
        let task_id = self.resolve_scoped_task(member, task_id)?;
        let task = match task_id {
            Some(id) => {
                let named = self.ledger.task(id)?.filter(|task| {
                    task.assignee == Some(member.id)
                        && !matches!(
                            task.state,
                            TaskState::Backlog | TaskState::Finished | TaskState::Checked | TaskState::Cancelled
                        )
                });
                match named {
                    Some(task) => Some(task),
                    None => {
                        return refused(format!(
                            "{} holds no open {}; a question is about work it holds",
                            member.name,
                            task_label(id)
                        ))
                    }
                }
            }
            None => self.the_one_meant(member, "name the feature your question is about by its task id")?,
        };
        // A member that takes tasks reads an answer in the terminal of the task it asked about:
        // with none, it would have nowhere to read one (`T-378`).
        if task.is_none() && member.role.takes_tasks() {
            return refused(format!("{} holds no task; a question is about work it holds", member.name));
        }
        // A question goes to whoever owns the work it is about.
        let to = self.answers_to(member, task.as_ref())?;
        if let Some(task) = &task {
            // The work in its hand waits for the answer. A feature sent back is not in its
            // hand: it stays as it is, and so does the feature that is.
            if matches!(task.state, TaskState::Queued | TaskState::Working) {
                self.ledger.task_set_state(task.id, TaskState::Waiting, now)?;
            }
            // It said something: it is not silent.
            self.ledger.task_set_told(task.id, false)?;
            self.ledger.task_set_said(task.id, None)?;
        }
        self.send(
            &NewMessage {
                project_id: member.project_id,
                to,
                from: Party::Member(member.id),
                task_id: task.map(|task| task.id),
                kind: MessageKind::Question,
                body: question,
                reply_to: None,
                subject_member_id: None,
            },
            now,
        )
    }

    /// Where an answer to `question` would go, or why none is sent: the one rule [`Board::answer`]
    /// sends by, and [`Board::question_waits`] lists and hands over by, so that a question is
    /// offered to be answered exactly while an answer would still reach its asker (`T-378`).
    ///
    /// Not after its task was deleted (the question closed with it), nor once the task is
    /// finished, checked or cancelled: its asker is done with it. A worker that no longer holds
    /// the task it asked about has no terminal of that task's to read the answer in: where the
    /// task moved to the worker's backup, the answer goes there, as the answer to the worker's
    /// question; where it was moved on by whoever asked, from a member that held it then, the
    /// answer goes to whoever holds it by that move ([`Board::carried_to`]): while the task
    /// waits in that member's line, kept for the brief it is given with the task; otherwise none
    /// is sent, as it would be read at the head of other work. A worker
    /// asks only in a task's terminal, so one of its questions about no task lost its task to a
    /// delete made before such a question was closed. A removed lead's goes to whichever standing
    /// lead now holds the feature (`T-132 #4` / `T-134 F-05`).
    fn answer_route(&self, question: &Message) -> Result<Result<AnswerRoute, String>, BoardError> {
        let label = message_label(question.id);
        let deleted = || {
            Ok(Err(format!(
                "{label} was about a task deleted since, and closed with it. Nothing was sent. If it \
                 still matters, say it as a message of its own"
            )))
        };
        if self.ledger.question_closed(question.id)? {
            return deleted();
        }
        let task = match question.task_id {
            Some(id) => self.ledger.task(id)?,
            None => None,
        };
        let Party::Member(asker) = question.from else {
            return Ok(Ok(AnswerRoute::Asker));
        };
        let Some(asker) = self.ledger.member(asker)? else {
            return Ok(Ok(AnswerRoute::Asker));
        };
        if asker.role.takes_tasks() {
            let Some(task) = task else {
                return deleted();
            };
            let holds = |member_id: i64| task.assignee == Some(member_id) && in_hand(task.state);
            if holds(asker.id) {
                return Ok(Ok(AnswerRoute::Asker));
            }
            // A blind task never forwards a prior worker's question/answer to a backup or
            // reassigned worker (`B2`).
            if task.blind != Some(true) {
                if let Some(backup) = self.ledger.backup_of(asker.id)?.filter(|backup| holds(backup.id)) {
                    return Ok(Ok(AnswerRoute::Moved { to: backup.id, asker: asker.name, task: task.id }));
                }
                if let Some(holder) = self.carried_to(question, &task)? {
                    return Ok(Ok(if task.state == TaskState::Lined {
                        AnswerRoute::InLine { to: holder.id, asker: asker.name, task: task.id }
                    } else {
                        AnswerRoute::Moved { to: holder.id, asker: asker.name, task: task.id }
                    }));
                }
            }
            let about = if in_hand(task.state) {
                format!("{}, which it no longer holds", task_label(task.id))
            } else {
                format!("{}, which is {}", task_label(task.id), state_word(task.state))
            };
            return Ok(Err(format!(
                "{name} asked this about {about}, and that task's terminal is gone: it would read an \
                 answer at the head of other work, or nowhere. Nothing was sent. If it still matters, \
                 put it into the brief of a new task given to {name}",
                name = asker.name
            )));
        }
        if asker.role == MemberRole::Lead && asker.left {
            let holder = match &task {
                Some(task) if in_hand(task.state) => match task.assignee {
                    Some(id) => self.ledger.member(id)?.filter(|m| !m.left && m.standing()),
                    None => None,
                },
                _ => None,
            };
            return Ok(match (holder, &task) {
                (Some(holder), Some(task)) => {
                    Ok(AnswerRoute::Moved { to: holder.id, asker: asker.name, task: task.id })
                }
                (_, Some(task)) => Err(format!(
                    "{} has left the team and {} has no active lead assigned. Nothing was sent.",
                    asker.name,
                    task_label(task.id)
                )),
                (_, None) => Err(format!(
                    "{} has left the team and it was not attached to an active feature. Nothing was sent.",
                    asker.name
                )),
            });
        }
        if let Some(task) = task.filter(|task| is_terminal(task.state)) {
            return Ok(Err(format!(
                "{label} is about {}, which is {}: @{} is done with it. Nothing was sent. If it still \
                 matters, say it to @{} as a message of its own",
                task_label(task.id),
                state_word(task.state),
                asker.name,
                asker.name
            )));
        }
        Ok(Ok(AnswerRoute::Asker))
    }

    /// Whether a question still waits for its answer: nobody has answered it, and an answer would
    /// still reach its asker ([`Board::answer_route`]). One that does not is not handed over, listed
    /// as open, kept unread for the person, nor brought again after a cut turn (`T-378`).
    pub fn question_waits(&self, question: &Message) -> Result<bool, BoardError> {
        Ok(question.kind == MessageKind::Question
            && !self.ledger.question_answered(question.id)?
            && self.answer_route(question)?.is_ok())
    }

    /// Clears just this question from the person's Inbox. The question stays open and any
    /// task waiting for an answer keeps waiting.
    pub fn question_dismiss(&self, caller: &Caller, project: &Project, message_id: i64) -> Result<Message, BoardError> {
        Self::person_only(caller, "dismiss a question")?;
        self.ledger.atomic(|| {
            let question =
                self.ledger.message(message_id)?.filter(|message| message.project_id == project.id).ok_or_else(
                    || BoardError::NotFound(format!("{} is not on this board", message_label(message_id))),
                )?;
            if question.to != Party::Person
                || question.read_at_ms.is_some()
                || question.withheld.is_some()
                || !self.question_waits(&question)?
            {
                return refused(format!("{} is not an open question in your Inbox", message_label(message_id)));
            }
            let now = self.now();
            self.ledger.mark_read(&[question.id], now)?;
            Ok(Message { read_at_ms: Some(now), ..question })
        })
    }

    /// The answer to a question, from whoever it was put to (or from the person).
    pub fn answer(
        &self,
        caller: &Caller,
        project: &Project,
        message_id: i64,
        body: &str,
    ) -> Result<Message, BoardError> {
        // One change: kept whole, or not at all.
        self.ledger.atomic(|| self.answer_as_one(caller, project, message_id, body))
    }

    fn answer_as_one(
        &self,
        caller: &Caller,
        project: &Project,
        message_id: i64,
        body: &str,
    ) -> Result<Message, BoardError> {
        let question = self
            .ledger
            .message(message_id)?
            .filter(|message| message.project_id == project.id)
            .ok_or_else(|| BoardError::NotFound(format!("{} is not on this board", message_label(message_id))))?;
        if question.kind != MessageKind::Question {
            return refused(format!("{} is not a question", message_label(message_id)));
        }
        let asked = match caller {
            Caller::Person => true,
            Caller::Member(member) => question.to == Party::Member(member.id),
        };
        if !asked {
            return Err(BoardError::NotAllowed(format!(
                "{} was not put to this team member",
                message_label(message_id)
            )));
        }
        let moved = |to: i64, asker: &str, task: i64| {
            let said = text::moved_question_answer(
                &message_label(question.id),
                asker,
                &task_label(task),
                question.body.trim(),
                body,
            );
            (Party::Member(to), said)
        };
        let ((to, said), in_line) = match self.answer_route(&question)? {
            Err(why) => return refused(why),
            Ok(AnswerRoute::Asker) => ((question.from, body.to_owned()), false),
            Ok(AnswerRoute::Moved { to, asker, task }) => (moved(to, &asker, task), false),
            Ok(AnswerRoute::InLine { to, asker, task }) => (moved(to, &asker, task), true),
        };
        let now = self.now();
        self.ledger.mark_read(&[question.id], now)?;
        if let Some(task_id) = question.task_id {
            self.new_round(task_id)?;
        }
        let answer = self.send(
            &NewMessage {
                project_id: project.id,
                to,
                from: caller.party(),
                task_id: question.task_id,
                kind: MessageKind::Answer,
                body: &said,
                reply_to: Some(question.id),
                subject_member_id: None,
            },
            now,
        )?;
        if !in_line {
            return Ok(answer);
        }
        // Its task waits in line: the answer comes with it, in its brief, and wakes nobody now.
        self.ledger.mark_read(&[answer.id], now)?;
        Ok(Message { read_at_ms: Some(now), ..answer })
    }

    /// Approves a pending Counsel draft message and releases it for delivery to the Chief or lead.
    /// Optional `body_override` replaces the draft text before sending. The person's alone.
    /// `reviewed`: the revision of the draft the person reviewed, none for the draft as first
    /// written. Approval of another revision is refused and sends nothing, even with
    /// `body_override`: the person's edit was made against what they read (`T-606`).
    pub fn message_approve(
        &self,
        caller: &Caller,
        project: &Project,
        message_id: i64,
        body_override: Option<&str>,
        reviewed: Option<u32>,
    ) -> Result<Message, BoardError> {
        Self::person_only(caller, "approve a pending message")?;
        let edited = match body_override {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return refused("an approved message cannot be empty");
                }
                Some(trimmed.to_owned())
            }
            None => None,
        };
        self.ledger.atomic(|| {
            let msg = self.ledger.message(message_id)?.filter(|m| m.project_id == project.id).ok_or_else(|| {
                BoardError::NotFound(format!("{} does not exist in this project", message_label(message_id)))
            })?;
            if msg.withheld != Some(cf_proto::Withheld::Pending) {
                return refused(format!("{} is not waiting for approval", message_label(msg.id)));
            }
            if reviewed.unwrap_or(0) != msg.revision {
                return refused(self.not_the_revision_reviewed(&msg, reviewed));
            }
            if let Party::Member(to_id) = msg.to {
                let recipient = self.ledger.member(to_id)?;
                let Some(recipient) = recipient.filter(|m| !m.left) else {
                    return refused(format!("the recipient of {} is no longer on the team", message_label(msg.id)));
                };
                if let Party::Member(from_id) = msg.from {
                    if self.ledger.member(from_id)?.is_some_and(|m| m.role.is_counsel())
                        && !(recipient.standing() && recipient.role == MemberRole::Chief)
                    {
                        return refused("Counsel writes to the Chief only now: decline it");
                    }
                }
                if let Some(task) = self.ledger.open_task_of(to_id)? {
                    self.new_round(task.id)?;
                }
            }
            if !self.ledger.message_approve(msg.id, edited.as_deref(), msg.revision)? {
                return refused(format!("{} is not waiting for approval", message_label(msg.id)));
            }
            // Released unread, as the store now has it: a draft marked read with its task by
            // an earlier store is brought to the Chief too (`T-666`).
            Ok(Message { body: edited.unwrap_or(msg.body), withheld: None, read_at_ms: None, ..msg })
        })
    }

    /// Why an approval of a draft as of another revision than it is at sends nothing, and how it
    /// is approved instead (`T-606`).
    fn not_the_revision_reviewed(&self, draft: &Message, reviewed: Option<u32>) -> String {
        let (label, now) = (message_label(draft.id), draft.revision);
        let by = self.party_name(draft.from).map_or_else(|_| "its Counsel".to_owned(), |name| format!("@{name}"));
        match reviewed {
            Some(asked) if asked > now => format!(
                "{label} has no revision {asked} (it is at revision {now}): nothing was sent. Review its current \
                 text and approve revision {now}"
            ),
            Some(asked) => format!(
                "{label} was revised by {by} after revision {asked}, which you reviewed (it is now revision \
                 {now}): nothing was sent. Review its current text and approve revision {now}"
            ),
            None => format!(
                "{label} was revised by {by} (it is now revision {now}), and this approval does not say which \
                 revision you reviewed: nothing was sent. Review its current text and approve revision {now}; \
                 a ConsensFlow from before revised drafts cannot, so update it or decline the draft"
            ),
        }
    }

    /// Writes a Counsel's own draft to its project's Chief again, in place, while it still waits
    /// for the person's approval (`T-606`): the same message, sender, recipient and place in
    /// line, its revision one more, so that an approval of what was reviewed before sends
    /// nothing. Text the same as it says already changes nothing. Nothing is delivered, read or
    /// rearmed, and nobody is woken: the person approves, edits or declines it, as before. The
    /// active Counsel that wrote it alone.
    pub fn message_revise(
        &self,
        caller: &Caller,
        project: &Project,
        message_id: i64,
        body: &str,
    ) -> Result<Message, BoardError> {
        let counsel = match caller {
            Caller::Member(member) if member.role.is_counsel() && member.project_id == project.id && !member.left => {
                member
            }
            _ => {
                return Err(BoardError::NotAllowed(
                    "only the Counsel that wrote a draft to the Chief may revise it".to_owned(),
                ))
            }
        };
        let body = body.trim();
        if body.is_empty() {
            return refused("a revised draft cannot be empty");
        }
        let label = message_label(message_id);
        self.ledger.atomic(|| {
            // Said alike of a message that is on no board, on another, or another's (another
            // Counsel's among them): whether it is there is not told.
            let draft = self
                .ledger
                .message(message_id)?
                .filter(|message| message.project_id == project.id && message.from == Party::Member(counsel.id))
                .ok_or_else(|| BoardError::NotFound(format!("{label} is not a draft of yours on this board")))?;
            match draft.withheld {
                Some(cf_proto::Withheld::Pending) => {}
                Some(cf_proto::Withheld::Declined) => {
                    return refused(format!(
                        "{label} was declined by the user and is not revised: write a new draft if it is still needed"
                    ));
                }
                None => {
                    return refused(format!(
                        "{label} was already delivered and is not revised: write a new note if more is needed"
                    ));
                }
                Some(cf_proto::Withheld::Replaced) => return refused(format!("{label} is not waiting for approval")),
            }
            let to_the_chief = match draft.to {
                Party::Member(id) => self
                    .ledger
                    .member(id)?
                    .filter(|chief| !chief.left && chief.standing() && chief.role == MemberRole::Chief),
                Party::Person | Party::Board => None,
            };
            let Some(chief) = to_the_chief.filter(|_| draft.kind == MessageKind::Note) else {
                return refused(format!(
                    "{label} is not a draft to this project's Chief: it is not revised; the user declines it"
                ));
            };
            if draft.body == body {
                return Ok(draft);
            }
            let Some(revision) = self.ledger.message_revise(draft.id, project.id, counsel.id, chief.id, body)? else {
                return refused(format!("{label} is not waiting for approval"));
            };
            Ok(Message { body: body.to_owned(), revision, ..draft })
        })
    }

    /// Declines a pending Counsel draft message so it is never delivered, and writes a brief
    /// board note back to Counsel. The person's alone.
    pub fn message_decline(
        &self,
        caller: &Caller,
        project: &Project,
        message_id: i64,
        reason: Option<&str>,
    ) -> Result<Message, BoardError> {
        Self::person_only(caller, "decline a pending message")?;
        let reason = reason.map(str::trim).filter(|s| !s.is_empty()).map(str::to_owned);
        self.ledger.atomic(|| {
            let msg = self.ledger.message(message_id)?.filter(|m| m.project_id == project.id).ok_or_else(|| {
                BoardError::NotFound(format!("{} does not exist in this project", message_label(message_id)))
            })?;
            if msg.withheld != Some(cf_proto::Withheld::Pending) {
                return refused(format!("{} is not waiting for approval", message_label(msg.id)));
            }
            self.ledger.message_set_withheld(msg.id, Some(cf_proto::Withheld::Declined))?;
            if let Party::Member(from_id) = msg.from {
                if self.ledger.member(from_id)?.is_some_and(|m| !m.left) {
                    let target_name = self.party_name(msg.to).unwrap_or_else(|_| "its recipient".to_owned());
                    let suffix = reason.as_deref().map_or_else(String::new, |r| format!(" ({r})"));
                    let note = format!(
                        "The person declined your draft message {} to @{target_name}{suffix}. It was not delivered.",
                        message_label(msg.id),
                    );
                    let _ = self.send(
                        &NewMessage {
                            project_id: project.id,
                            to: Party::Member(from_id),
                            from: Party::Board,
                            task_id: None,
                            kind: MessageKind::Note,
                            body: &note,
                            reply_to: Some(msg.id),
                            subject_member_id: Some(from_id),
                        },
                        self.now(),
                    );
                }
            }
            Ok(Message { withheld: Some(cf_proto::Withheld::Declined), ..msg })
        })
    }

    /// Every draft message waiting for the person's approval in `project`, oldest first.
    pub fn pending_approvals(&self, caller: &Caller, project: &Project) -> Result<Vec<Message>, BoardError> {
        Self::person_only(caller, "read messages awaiting approval")?;
        Ok(self.ledger.pending_approvals(project.id)?)
    }

    /// One page of a project's messages, oldest first within the page, reading backwards
    /// from `before_id` (exclusive) and optionally restricted to `task_id` and to messages
    /// whose body contains `find` (case-insensitive substring; empty or whitespace-only
    /// `find` is unfiltered). Marks nothing read. Allowed for the person and for Counsel
    /// (filtering sibling Counsels, without ever returning a prematurely short page or a
    /// wrong `has_more`).
    pub fn log_page(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: Option<i64>,
        before_id: Option<i64>,
        limit: Option<u32>,
        find: Option<&str>,
    ) -> Result<(Vec<Message>, bool), BoardError> {
        if !Self::can_read_project_log(caller, project) {
            return Err(BoardError::NotAllowed(
                "only the user or Counsel may read every message of the project".to_owned(),
            ));
        }
        let want = match limit {
            None | Some(0) => DEFAULT_LOG_PAGE_LIMIT,
            Some(n) => usize::try_from(n).unwrap_or(MAX_LOG_PAGE_LIMIT).min(MAX_LOG_PAGE_LIMIT),
        };
        let wanted = find.map(str::trim).filter(|s| !s.is_empty()).map(str::to_lowercase);
        let batch_size = if wanted.is_some() { (want + 1).max(MAX_LOG_PAGE_LIMIT) } else { want + 1 };
        let mut visible: Vec<Message> = Vec::new();
        let mut cursor = before_id;
        loop {
            let raw = self.ledger.history_page(project.id, task_id, cursor, batch_size)?;
            let raw_len = raw.len();
            let Some(oldest_raw_id) = raw.last().map(|message| message.id) else {
                break;
            };
            let mut filtered = self.without_sibling_counsels(caller, project.id, raw)?;
            if let Some(ref needle) = wanted {
                filtered.retain(|m| m.body.to_lowercase().contains(needle));
            }
            let dropped = raw_len.saturating_sub(filtered.len());
            visible.extend(filtered);
            if visible.len() > want {
                break;
            }
            if wanted.is_some() {
                if raw_len < batch_size {
                    break;
                }
            } else if raw_len < batch_size || dropped == 0 {
                break;
            }
            cursor = Some(oldest_raw_id);
        }
        let has_more = visible.len() > want;
        visible.truncate(want);
        visible.reverse();
        Ok((visible, has_more))
    }

    /// `messages` of a project as a Counsel caller may read them: none to, from, or about another
    /// Counsel of the project, no draft of one (`CCB-10` / §5), and no legacy pre-45 unscoped
    /// `Board -> Person` alert (`T-1512`). Whole for anyone else.
    pub fn without_sibling_counsels(
        &self,
        caller: &Caller,
        project_id: i64,
        messages: Vec<Message>,
    ) -> Result<Vec<Message>, BoardError> {
        let Caller::Member(c) = caller else {
            return Ok(messages);
        };
        if !c.role.is_counsel() {
            return Ok(messages);
        }
        let other_counsels = self.sibling_counsel_ids(caller, project_id)?;
        Ok(messages.into_iter().filter(|m| !Self::hidden_from_counsel(caller, m, &other_counsels)).collect())
    }

    /// Every message written to the person in a project, read or not, oldest first.
    /// Nothing is marked read. The person's alone: an agent reads its own inbox.
    pub fn for_you(&self, caller: &Caller, project: &Project) -> Result<Vec<Message>, BoardError> {
        if caller != &Caller::Person {
            return Err(BoardError::NotAllowed("what was written to the person is the person's to read".to_owned()));
        }
        Ok(self.ledger.messages_for_person(project.id)?)
    }
}
