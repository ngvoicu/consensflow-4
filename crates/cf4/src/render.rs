//! A reply from the board as plain text, for a person or an agent to read.

use std::fmt::Write as _;

use cf_base::time::{Clock as _, SystemClock};
use cf_engine::text::{from_the_person, global_rules_changed_body, guidance_for, reread_role_brief, Channel};
use cf_proto::board::{BOARD, PERSON};
use cf_proto::{
    BoardCall, BoardReply, BoardView, GlobalRulesView, MemberRole, MemberView, MessageKind, MessageView, ProgramState,
    RouteView, TaskState, TaskView,
};

use crate::args::RulesBlock;

/// Who reads a reply, for the hints it carries: only the person reads how to see a screen
/// (`cf4 screen <member>`); any agent reads neither screen hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reader {
    /// The person, who starts, resumes and adds team members.
    person: bool,
    /// Whether this reader may be shown how to read a screen.
    screen: bool,
}

impl Reader {
    const PERSON: Self = Self { person: true, screen: true };

    fn of(caller_role: Option<MemberRole>, _channel: Channel) -> Self {
        match caller_role {
            None => Self::PERSON,
            Some(_) => Self { person: false, screen: false },
        }
    }

    /// How this reader sees `member`'s screen (of `task`'s terminal), where it may.
    fn screen_of(self, member: &str, task: Option<&str>) -> Option<String> {
        if !self.screen {
            return None;
        }
        Some(match task {
            Some(task) => format!("cf4 screen {member} {task}"),
            None => format!("cf4 screen {member}"),
        })
    }
}

fn state_word(state: TaskState) -> &'static str {
    match state {
        TaskState::Backlog => "backlog",
        TaskState::Queued => "queued",
        TaskState::Working => "working",
        TaskState::Waiting => "waiting for answer",
        TaskState::Lined => "in line",
        TaskState::Done => "done",
        TaskState::Finished => "finished",
        TaskState::Checked => "checked",
        TaskState::Reopened => "reopened",
        TaskState::Cancelled => "cancelled",
    }
}

fn kind_word(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Task => "task",
        MessageKind::Result => "result",
        MessageKind::Question => "question",
        MessageKind::Answer => "answer",
        MessageKind::Note => "note",
        MessageKind::Nudge => "nudge",
        MessageKind::Handover => "hand-over",
    }
}

fn member_status(member: &MemberView, held_tasks: &[&TaskView], reader: Reader, now_ms: u64) -> String {
    if member.role.takes_tasks() {
        // Strict worker status precedence (`A2-07`):
        // 1. active task held -> busy on <T-n> (live status or starting/held), or holding <T-n>
        //    (awaiting accept) when every task it holds is done
        // 2. member.stopped -> paused by person
        // 3. active cooldown -> cooling down (<reason>)
        // 4. otherwise -> available (never "not running")
        if !held_tasks.is_empty() {
            let tasks = task_ids(held_tasks);
            let detail = if member.stopped {
                "paused by person".to_owned()
            } else if let Some(status) = member.status.as_ref() {
                osc_status_words(status)
            } else if member.running {
                reports_nothing(reader.screen_of(&member.name, None))
            } else if member.held.is_some() {
                "held".to_owned()
            } else {
                "starting".to_owned()
            };
            if member.stopped {
                return format!("paused on {tasks} ({detail})");
            }
            if member.status.as_ref().is_some_and(|status| status.state == ProgramState::Error) {
                return if detail == "error" {
                    format!("error on {tasks}")
                } else {
                    format!("error on {tasks} ({detail})")
                };
            }
            if member.held.is_some() && member.status.as_ref().map(|status| status.state) != Some(ProgramState::Working)
            {
                return if detail == "held" {
                    format!("held on {tasks}")
                } else {
                    format!("held on {tasks} ({detail})")
                };
            }
            if member.held.is_none() && held_tasks.iter().all(|task| task.state == TaskState::Done) {
                return format!("holding {tasks} (awaiting accept)");
            }
            return format!("busy on {tasks} ({detail})");
        }
        if member.stopped {
            return "paused by person".to_owned();
        }
        if let Some(reason) = &member.cooldown_reason {
            return format!("cooling down ({})", cooldown_words(reason, member.cooldown_until_ms, now_ms));
        }
        return "available".to_owned();
    }
    terminal_status(member, member.running, member.status.as_ref(), None, reader)
}

fn task_ids(tasks: &[&TaskView]) -> String {
    tasks.iter().map(|task| task.id.as_str()).collect::<Vec<_>>().join(", ")
}

/// How long a cooldown that ends at `until_ms` has left at `now_ms`, roughly: `<1m left`,
/// `~14m left`, `~2h 5m left`, `~2d 3h left`. Nothing for one with no end, or one already over.
fn time_left(until_ms: Option<u64>, now_ms: u64) -> Option<String> {
    let left_ms = until_ms?.checked_sub(now_ms).filter(|left| *left > 0)?;
    let minutes = left_ms / 60_000;
    let (days, hours, minutes) = (minutes / (24 * 60), minutes / 60 % 24, minutes % 60);
    Some(match (days, hours, minutes) {
        (0, 0, 0) => "<1m left".to_owned(),
        (0, 0, m) => format!("~{m}m left"),
        (0, h, 0) => format!("~{h}h left"),
        (0, h, m) => format!("~{h}h {m}m left"),
        (d, 0, _) => format!("~{d}d left"),
        (d, h, _) => format!("~{d}d {h}h left"),
    })
}

/// A cooldown's reason, with how long it has left when it is to end.
fn cooldown_words(reason: &str, until_ms: Option<u64>, now_ms: u64) -> String {
    match time_left(until_ms, now_ms) {
        Some(left) => {
            let base = reason.split_once("; resets in about ").map_or(reason, |(head, _)| head);
            format!("{base}, {left}")
        }
        None => reason.to_owned(),
    }
}

/// "w1 is cooling down (~3d 16h left)": a resting member, with how long its rest has left
/// when that is known.
fn cooling_down_words(member: &str, until_ms: Option<u64>, now_ms: u64) -> String {
    match time_left(until_ms, now_ms) {
        Some(left) => format!("{member} is cooling down ({left})"),
        None => format!("{member} is cooling down"),
    }
}

fn reports_nothing(screen: Option<String>) -> String {
    match screen {
        Some(screen) => format!("reports nothing; see: {screen}"),
        None => "reports nothing".to_owned(),
    }
}

fn osc_status_words(status: &cf_proto::Osc7501Record) -> String {
    let mut word = match status.state {
        ProgramState::Idle => "idle",
        ProgramState::Working => "working",
        ProgramState::Done => "idle (turn ended)",
        ProgramState::Blocked => "blocked",
        ProgramState::Error => "error",
    }
    .to_owned();
    // What it said while working stays behind once it is idle: said only while it stands (the app's words too).
    let stands = matches!(status.state, ProgramState::Working | ProgramState::Blocked | ProgramState::Error);
    if let Some(msg) = status.msg.as_deref().filter(|msg| stands && !msg.is_empty()) {
        let _ = write!(word, ": {msg}");
    }
    word
}

/// What a terminal of a member's reports: its oldest task's, or `task`'s.
fn terminal_status(
    member: &MemberView,
    running: bool,
    status: Option<&cf_proto::Osc7501Record>,
    task: Option<&str>,
    reader: Reader,
) -> String {
    let Some(status) = status else {
        return if running {
            reports_nothing(reader.screen_of(&member.name, task))
        } else if member.stopped {
            "paused by person".to_owned()
        } else if task.is_some() {
            "starting".to_owned()
        } else {
            "not started".to_owned()
        };
    };
    osc_status_words(status)
}

/// A task's state as the board says it: a lead's feature is finished by its lead, and
/// checked by whoever checked it.
fn task_state(task: &TaskView, members: &[MemberView]) -> String {
    let by_a_lead = task.assignee_role == Some(MemberRole::Lead)
        || members
            .iter()
            .any(|member| Some(member.name.as_str()) == task.assignee.as_deref() && member.role == MemberRole::Lead);
    match (task.state, &task.checked) {
        (TaskState::Checked, Some(check)) => format!("checked by {}", check.by),
        (TaskState::Finished, _) if by_a_lead => {
            format!("finished by {}", task.assignee.as_deref().unwrap_or("its lead"))
        }
        // Its answer is there, unread: it turns working once its worker reads it (`AAD-05`).
        (TaskState::Waiting, _) if task.answer_queued => "waiting (answer queued)".to_owned(),
        (state, _) => state_word(state).to_owned(),
    }
}

/// "complex reviewer" or "lead" (tier-less): singular label of a routed slot.
fn route_slot_label(route: &RouteView) -> String {
    match route.tier {
        Some(tier) => format!("{} {}", tier.word(), route.role.word()),
        None => route.role.word().to_owned(),
    }
}

/// "complex reviewers" or "leads": the members a routed task is for.
fn route_words(route: &RouteView) -> String {
    format!("{}s", route_slot_label(route))
}

fn task_line(task: &TaskView, members: &[MemberView], tasks: &[TaskView], now_ms: u64) -> String {
    // One waiting in the line of a role and tier is nobody's yet: it is theirs.
    let holder = match (&task.assignee, &task.routed) {
        (Some(name), _) => name.clone(),
        (None, Some(route)) => format!("the {}", route_words(route)),
        // Nobody's until the task it continues is accepted: then whoever ran that one.
        (None, None) => task.continue_from.as_ref().map_or_else(|| "nobody".to_owned(), |prev| format!("after {prev}")),
    };
    let mut line = format!("{}  {}  {}  {}", task.id, task_state(task, members), holder, task.title);
    if task.state == TaskState::Lined {
        let mut waits = Vec::new();
        if let Some(needs) = &task.needs {
            let open_needs: Vec<&str> = needs
                .iter()
                .filter(|id| {
                    tasks
                        .iter()
                        .find(|t| &t.id == *id)
                        .is_none_or(|t| !matches!(t.state, TaskState::Finished | TaskState::Checked))
                })
                .map(String::as_str)
                .collect();
            if !open_needs.is_empty() {
                waits.push(format!("needs {}", open_needs.join(", ")));
            }
        }
        if waits.is_empty() {
            if let Some(reason) = &task.slot_wait {
                match reason {
                    cf_proto::SlotWait::Busy { member, holding } => {
                        waits.push(format!("waits for {member} holding {}", holding.join(", ")));
                    }
                    cf_proto::SlotWait::Stopped { member } => {
                        waits.push(format!("{member} is paused"));
                    }
                    cf_proto::SlotWait::Resting { member, until_ms } => {
                        waits.push(cooling_down_words(member, *until_ms, now_ms));
                    }
                    cf_proto::SlotWait::Empty => {
                        if let Some(route) = &task.routed {
                            waits.push(format!("empty {} slot", route_slot_label(route)));
                        }
                    }
                }
            } else if !members.is_empty() {
                let slot_holder = match (&task.assignee, &task.routed) {
                    (Some(name), _) => members.iter().find(|m| m.name == *name),
                    (None, Some(route)) => members.iter().find(|m| {
                        m.backup_of.is_none()
                            && m.role == route.role
                            && (!route.role.has_tier() || m.tier == route.tier)
                    }),
                    (None, None) => None,
                };
                if let Some(m) = slot_holder {
                    if m.stopped {
                        waits.push(format!("{} is paused", m.name));
                    } else {
                        let active: Vec<&str> = tasks
                            .iter()
                            .filter(|t| {
                                t.assignee.as_deref() == Some(m.name.as_str())
                                    && matches!(
                                        t.state,
                                        TaskState::Queued | TaskState::Working | TaskState::Waiting | TaskState::Done
                                    )
                            })
                            .map(|t| t.id.as_str())
                            .collect();
                        if !active.is_empty() {
                            waits.push(format!("waits for {} holding {}", m.name, active.join(", ")));
                        }
                    }
                } else if let Some(route) = &task.routed {
                    waits.push(format!("empty {} slot", route_slot_label(route)));
                }
            } else if let Some(route) = &task.routed {
                waits.push(format!("empty {} slot", route_slot_label(route)));
            }
        }
        if !waits.is_empty() {
            let _ = write!(line, "  ({})", waits.join("; "));
        }
    }
    line
}

/// Why a task in `name`'s line waits there.
fn waits_in_line_for(task: &TaskView, name: &str, now_ms: u64) -> String {
    match &task.slot_wait {
        Some(cf_proto::SlotWait::Busy { member, holding }) => {
            format!("It waits in line for {member} holding {}.", holding.join(", "))
        }
        Some(cf_proto::SlotWait::Stopped { member }) => format!("It waits in line for {member} ({member} is stopped)."),
        Some(cf_proto::SlotWait::Resting { member, until_ms }) => {
            format!("It waits in line for {member} ({}).", cooling_down_words(member, *until_ms, now_ms))
        }
        None => match task.needs.as_deref().filter(|needs| !needs.is_empty()) {
            Some(needs) => format!("It waits on {}, then goes to {name}.", needs.join(", ")),
            None => format!("It waits in line for {name}."),
        },
        Some(_) => format!("It waits in line for {name}."),
    }
}

/// How a task given by role and tier went: to whom, or into whose line; and the tier asked,
/// when it went to the nearest one held. One given by name says only why it waits in line.
fn route_line(task: &TaskView, now_ms: u64) -> Option<String> {
    let Some(route) = task.routed.as_ref() else {
        return match (&task.assignee, task.state) {
            (Some(name), TaskState::Lined) => Some(waits_in_line_for(task, name, now_ms)),
            _ => None,
        };
    };
    let slot = route_slot_label(route);
    let went = match (&task.assignee, task.state) {
        (None, TaskState::Lined) => match &task.slot_wait {
            Some(cf_proto::SlotWait::Busy { member, holding }) => format!(
                "It waits for the {slot} slot: waits for {member} holding {}. It goes to {member} as soon as it is free.",
                holding.join(", ")
            ),
            Some(cf_proto::SlotWait::Stopped { member }) => format!(
                "It waits for the {slot} slot: {member} holds the slot, and is stopped. It goes to {member} once started again."
            ),
            Some(cf_proto::SlotWait::Resting { member, until_ms }) => format!(
                "It waits for the {slot} slot: {}. It goes to the slot as soon as cooldown ends.",
                cooling_down_words(member, *until_ms, now_ms)
            ),
            Some(cf_proto::SlotWait::Empty) => format!(
                "It waits for the {slot} slot: no team member holds this slot yet. It goes to the slot's member as soon as one is added."
            ),
            None => match task.needs.as_deref().filter(|needs| !needs.is_empty()) {
                Some(needs) => format!("It waits on {}, then goes to the {slot} slot.", needs.join(", ")),
                None => format!("It waits in line for the {slot} slot."),
            },
        },
        (None, _) => return None,
        (Some(name), TaskState::Lined) => waits_in_line_for(task, name, now_ms),
        (Some(name), _) => match route.tier {
            Some(_) => format!("Given by role and tier to {name}, a {slot}."),
            None => format!("Given by role to {name}, a {slot}."),
        },
    };
    Some(match (route.asked, route.tier) {
        (Some(asked), Some(tier)) => format!(
            "{went} No {} is {}: it went to the nearest tier held, {}.",
            route.role.word(),
            asked.word(),
            tier.word()
        ),
        _ => went,
    })
}

/// The board as the person reads it on the command line.
pub fn board(view: &BoardView) -> String {
    board_for(view, None, Channel::Cli)
}

/// The board as `caller_role` reads it in `channel` (`None`: the person). An agent is never
/// shown what only the person does (start, resume, add, screen) nor the person's unread count.
pub fn board_for(view: &BoardView, caller_role: Option<MemberRole>, channel: Channel) -> String {
    board_as(view, Reader::of(caller_role, channel), SystemClock.now_ms())
}

/// The board as `reader` reads it at `now_ms`, which says how long each cooldown has left.
fn board_as(view: &BoardView, reader: Reader, now_ms: u64) -> String {
    let mut out = format!("{} ({})\n", view.project.name, view.project.dir);
    if view.project.paused {
        // Said first: nothing below is started by the board until it is resumed.
        out.push_str(if reader.person {
            "Paused: its team members are not started until it is resumed. Resume it with: cf4 project resume\n"
        } else {
            "Paused: its team members are not started until the user resumes it.\n"
        });
    }
    out.push_str("Team\n");
    if view.members.is_empty() {
        out.push_str(if reader.person {
            "  none yet; add one with: cf4 team add <name> --harness <harness>\n"
        } else {
            "  none yet\n"
        });
    }
    for member in &view.members {
        // "standard worker": a member that takes tasks with its tier. A backup is said as whose.
        let roles = member.role.word().to_owned();
        let role = match member.tier {
            Some(tier) => format!("{} {roles}", tier.word()),
            None => roles,
        };
        let role = match &member.backup_of {
            Some(of) => format!("backup of {of} ({role})"),
            None => role,
        };
        // Each task it holds: a member that takes tasks holds as many as it is given.
        let held: Vec<&TaskView> = view
            .tasks
            .iter()
            .filter(|task| {
                task.assignee.as_deref() == Some(member.name.as_str())
                    && !matches!(
                        task.state,
                        TaskState::Backlog
                            | TaskState::Lined
                            | TaskState::Finished
                            | TaskState::Checked
                            | TaskState::Reopened
                            | TaskState::Cancelled
                    )
            })
            .collect();
        let holds = if held.is_empty() || member.role.takes_tasks() {
            String::new()
        } else {
            format!("  holds {}", task_ids(&held))
        };
        // A member changed while its terminal runs: what is reported is that terminal's, and
        // it runs what it was started on.
        let runs_on = match &member.started_on {
            None => runs_on(member),
            Some(started_on) => {
                let next = runs_on(member);
                let when = if member.restarts_at_rest {
                    "as soon as its terminal is at rest, on its own conversation"
                } else {
                    "from its next start"
                };
                format!("{next}, {when}; its terminal runs {started_on}")
            }
        };
        let runs_on = match &member.switching_to {
            Some(to) => format!("{runs_on}; switched to {to} once its turn ends"),
            None => runs_on,
        };
        let hands = if member.role.has_own_hands() {
            if member.own_hands {
                " (own hands: on)"
            } else {
                " (own hands: off)"
            }
        } else {
            ""
        };
        let _ = write!(
            out,
            "  {}  {}{hands}  {}  {}{}",
            member.name,
            role,
            runs_on,
            member_status(member, &held, reader, now_ms),
            holds
        );
        if member.unread > 0 {
            let _ = write!(out, "  {} unread", member.unread);
        }
        if let Some(why) = &member.held {
            let _ = write!(out, "  held: {why}");
        }
        if let Some(why) = &member.cooldown_reason {
            let free = member.role.takes_tasks() && held.is_empty() && !member.stopped;
            let why = cooldown_words(why, member.cooldown_until_ms, now_ms);
            match (free, reader.person) {
                // A free member's status says the cooldown already, with its time left.
                (true, true) => {
                    let _ = write!(out, "  (clear with: cf4 team start {})", member.name);
                }
                (true, false) => {}
                (false, true) => {
                    let _ = write!(out, "  cooldown: {why} (clear with: cf4 team start {})", member.name);
                }
                (false, false) => {
                    let _ = write!(out, "  cooldown: {why}");
                }
            }
        }
        if let Some(note) = &member.note {
            let _ = write!(out, "  note: {note}");
        }
        out.push('\n');
        // Show per-task terminal sub-lines only when a member holds more than one terminal,
        // avoiding duplicating the same status and held text right beneath a single-task row (`B8`).
        let task_terminals: Vec<&cf_proto::TerminalView> =
            member.terminals.iter().filter(|terminal| terminal.task.is_some()).collect();
        if task_terminals.len() > 1 {
            for terminal in task_terminals {
                let task = terminal.task.as_deref().unwrap_or_default();
                let _ = write!(
                    out,
                    "    {task}'s terminal: {}",
                    terminal_status(member, terminal.running, terminal.status.as_ref(), Some(task), reader)
                );
                if let Some(why) = &terminal.held {
                    let _ = write!(out, "  held: {why}");
                }
                out.push('\n');
            }
        }
    }
    out.push_str("Tasks\n");
    if view.tasks.is_empty() {
        out.push_str("  none yet\n");
    }
    for task in &view.tasks {
        let _ = writeln!(out, "  {}", task_line(task, &view.members, &view.tasks, now_ms));
    }
    if view.unread_for_you > 0 && reader.person {
        let _ = writeln!(out, "For you: {} unread; read with: cf4 inbox", view.unread_for_you);
    }
    if let Some(pending) = view.pending_approvals.as_deref().filter(|list| !list.is_empty() && reader.person) {
        let _ = writeln!(out, "Pending approval ({}):", pending.len());
        for msg in pending {
            let body = msg.body.trim();
            let preview = body.lines().next().unwrap_or("").trim();
            // A draft its Counsel revised is approved as of the revision reviewed (`T-606`).
            let (revised, reviewed) = match msg.revision.filter(|revision| *revision > 0) {
                Some(revision) => (format!(", revision {revision}"), format!(" --reviewed {revision}")),
                None => (String::new(), String::new()),
            };
            let (id, from, to) = (&msg.id, &msg.from, &msg.to);
            if preview == body {
                // All of it is on the line: what is read here is what this approves.
                let _ = writeln!(
                    out,
                    "  {id} ({from} -> {to}{revised}): {preview}  [cf4 message approve {id}{reviewed} | cf4 message \
                     decline {id}]"
                );
            } else {
                // Only its first line: approved where it is read whole, with the revision read.
                let _ = writeln!(
                    out,
                    "  {id} ({from} -> {to}{revised}): {preview} …  [read it whole, and how to approve it: cf4 \
                     history --message {id} | cf4 message decline {id}]"
                );
            }
        }
        let _ = writeln!(out, "  A draft is read whole, with the revision to approve: cf4 history --message <m-n>");
    }
    out
}

fn message_for(channel: Channel, message: &MessageView) -> String {
    // To the agent that reads it, "you" is the agent: the person is named.
    let to_agent = message.to != PERSON;
    let from = if to_agent && message.from == PERSON { "the user" } else { message.from.as_str() };
    let mut out = format!("{} · {} from {from}", message.id, kind_word(message.kind));
    if let Some(task) = &message.task_id {
        let _ = write!(out, " · {task}");
    }
    if let Some(question) = &message.reply_to {
        let _ = write!(out, " · answers {question}");
    }
    let _ = write!(out, "\n{}\n", message.body);
    // What to do next is said to an agent; the person knows their own commands.
    if to_agent {
        let from_lead = message.from_role == Some(MemberRole::Lead);
        if let Some(next) = guidance_for(channel, message.kind, message.task_id.as_deref(), &message.id, from_lead) {
            let _ = write!(out, "\n{next}\n");
        } else if message.from == PERSON && message.kind == MessageKind::Note {
            let _ = write!(out, "\n{}\n", from_the_person(channel));
        } else if message.from == BOARD
            && message.kind == MessageKind::Note
            && message.body == global_rules_changed_body()
        {
            // The note is stored as it reads on either channel; how to re-read is said here.
            let _ = write!(out, "\n{}\n", reread_role_brief(channel));
        }
    } else if message.kind == MessageKind::Question && message.read_at_ms.is_none() {
        // A question to the person is kept unread while it waits for their answer; once read, it
        // was answered, or its task is over or deleted, and an answer is not sent (`T-378`).
        let _ = write!(out, "\nAnswer with: cf4 answer {} \"<your answer>\"\n", message.id);
    }
    out
}

/// What a block of the global rules is called: the word `cf4 rules` takes for it, and what it
/// is where that word does not say.
fn rules_label(block: RulesBlock) -> String {
    match block {
        RulesBlock::All => "all (every role)".to_owned(),
        RulesBlock::Role(role) if role.name() != role.word() => format!("{} ({})", role.word(), role.name()),
        RulesBlock::Role(role) => role.word().to_owned(),
    }
}

/// `cf4 --json rules show <all|role>`: that block alone, as the host's reply names its parts:
/// `{"block": "<all|role>", "text": "…", "blockMaxBytes": 2500}`, the text empty when none is set.
pub fn global_rules_block_json(view: &GlobalRulesView, block: RulesBlock) -> String {
    let one = serde_json::json!({
        "block": block.word(),
        "text": block.text_in(&view.rules),
        "blockMaxBytes": view.block_max_bytes,
    });
    serde_json::to_string_pretty(&one).unwrap_or_default() + "\n"
}

/// `cf4 rules`: the host's global rules and what one block may hold; every block, or `only` one.
pub fn global_rules(view: &GlobalRulesView, only: Option<RulesBlock>) -> String {
    let most = view.block_max_bytes;
    let rules = &view.rules;
    if let Some(block) = only {
        let text = block.text_in(rules);
        if text.is_empty() {
            return format!(
                "No global rules set for {} (a block holds at most {most} bytes).\nSet them with: cf4 rules set {} \"<text>\"\n",
                rules_label(block),
                block.word()
            );
        }
        return format!("Global rules for {} · {} of {most} bytes\n{text}\n", rules_label(block), text.len());
    }
    if rules.is_empty() {
        return format!(
            "No global rules set on this host (a block holds at most {most} bytes).\nSet one with: cf4 rules set <all|role> \"<text>\"\n"
        );
    }
    let mut out = format!(
        "Global rules on this host: each team member of every project reads the block for all roles and its \
         role's with its role brief (a block holds at most {most} bytes; keep secrets and tokens out).\n"
    );
    let blocks = std::iter::once(RulesBlock::All).chain(rules.roles.iter().map(|block| RulesBlock::Role(block.role)));
    for block in blocks {
        let text = block.text_in(rules);
        if !text.is_empty() {
            let _ = write!(out, "\n{} · {} bytes\n{text}\n", rules_label(block), text.len());
        }
    }
    out
}

/// What `cf4 rules set|clear <block>` did: the block as the host keeps it now, and who was told.
fn global_rules_set(view: &GlobalRulesView, block: RulesBlock, notified: &[String]) -> String {
    let text = block.text_in(&view.rules);
    let mut out = if text.is_empty() {
        format!("Global rules for {} cleared.\n", rules_label(block))
    } else {
        format!(
            "Global rules for {} set · {} of {} bytes\n{text}\n",
            rules_label(block),
            text.len(),
            view.block_max_bytes
        )
    };
    out.push_str(&rules_told(notified));
    out
}

/// Who a save of the global rules told to read its role brief again.
fn rules_told(notified: &[String]) -> String {
    if notified.is_empty() {
        "No running Chief, lead or Counsel was sent a note now; each team member reads the rules with its role brief.\n"
            .to_owned()
    } else {
        format!("Told to read their role brief again: {}.\n", notified.join(", "))
    }
}

/// A harness's models as a read listed them: one line each, as `--model` takes it, with its
/// efforts; or why none is listed.
fn models(harness: &str, listing: &cf_proto::ModelListing) -> String {
    let why = match &listing.freshness {
        cf_proto::Freshness::Stale { why } => Some(why.as_str()),
        cf_proto::Freshness::Fresh => None,
    };
    if listing.models.is_empty() {
        return match why {
            Some(why) if listing.read_at.is_none() => format!("{harness}'s models could not be read: {why}\n"),
            Some(why) => format!("{harness} lists no model: {why}\n"),
            None => format!("{harness} lists no model.\n"),
        };
    }
    let mut out = String::new();
    if let Some(why) = why {
        let _ = writeln!(out, "This list may be out of date: {why}");
    }
    let default = listing.default_model().map(cf_proto::ModelChoice::model);
    for model in &listing.models {
        let name = model.model();
        let _ = write!(out, "{name}");
        if model.label != model.id {
            let _ = write!(out, " ({})", model.label);
        }
        if default.as_deref() == Some(name.as_str()) {
            out.push_str(" · default");
        }
        if !model.efforts.is_empty() {
            let _ = write!(out, " · effort {}", model.efforts.join(", "));
            if let Some(effort) = &model.default_effort {
                let _ = write!(out, " (its own: {effort})");
            }
        }
        if model.contributor {
            out.push_str(" · contributor: Meta may train on what it sees");
        }
        if model.disabled {
            out.push_str(" · listed, and not run");
        }
        out.push('\n');
    }
    out
}

/// What a member runs on: its harness, and its model as its list names it and its effort, where
/// they were picked (`pi (openai/gpt-5.6-luna · low)`).
fn runs_on(member: &cf_proto::MemberView) -> String {
    match (member.model_name.as_deref().or(member.model.as_deref()), member.effort.as_deref()) {
        (Some(model), Some(effort)) => format!("{} ({model} · {effort})", member.harness),
        (Some(model), None) => format!("{} ({model})", member.harness),
        (None, _) => member.harness.clone(),
    }
}

pub fn reply(reply: &BoardReply) -> String {
    reply_for(Channel::Cli, reply)
}

/// Renders a [`BoardReply`] tailored for either the CLI (`cf4 ...`) or MCP (`task_finish`, etc.)
/// channel (`ARCH-18`), for the person, with every task's brief and result in full.
pub fn reply_for(channel: Channel, reply: &BoardReply) -> String {
    render(channel, Reader::of(None, channel), true, reply, SystemClock.now_ms())
}

/// Whether `call` changes a task: its reply then confirms it in a few lines, without the brief
/// and result the caller just wrote or can read with `task show` (`btb` #2).
fn changes_a_task(call: &BoardCall) -> bool {
    matches!(
        call,
        BoardCall::TaskNew { .. }
            | BoardCall::TaskAssign { .. }
            | BoardCall::TaskFinish { .. }
            | BoardCall::TaskAccept { .. }
            | BoardCall::TaskRework { .. }
            | BoardCall::TaskCheck { .. }
    )
}

/// Renders the reply to `call` for `caller_role` (`None`: the person) in `channel`, for both
/// `cf4` and `cf4 mcp`: a task's brief and result are shown in full by `task show` alone, and an
/// agent is never shown what only the person does.
pub fn reply_for_call(
    channel: Channel,
    caller_role: Option<MemberRole>,
    call: &BoardCall,
    reply: &BoardReply,
) -> String {
    reply_at(channel, caller_role, call, reply, SystemClock.now_ms())
}

/// [`reply_for_call`] at `now_ms`.
fn reply_at(
    channel: Channel,
    caller_role: Option<MemberRole>,
    call: &BoardCall,
    reply: &BoardReply,
    now_ms: u64,
) -> String {
    let mut out = match (call, reply) {
        (BoardCall::MemberSwitch { skip_history: true, .. }, BoardReply::MemberSwitched { member })
            if !member.role.takes_tasks() =>
        {
            fresh_switched(member)
        }
        // One block set or cleared, as `cf4 rules set|clear <block>` does it.
        (BoardCall::GlobalRulesSet { .. }, BoardReply::GlobalRules { settings, notified })
            if RulesBlock::set_by(call).is_some() =>
        {
            global_rules_set(settings, RulesBlock::set_by(call).unwrap_or(RulesBlock::All), notified)
        }
        // Told to a task nobody has read yet: it went into its brief, read with the task.
        (BoardCall::Say { .. }, BoardReply::Task { task }) => {
            format!("Added to {}'s brief: its member reads it with the task.\n", task.id)
        }
        // A Counsel's draft written again: the same one, still waiting (`T-606`).
        (BoardCall::MessageRevise { .. }, BoardReply::Message { message })
            if message.withheld == Some(cf_proto::Withheld::Pending) =>
        {
            format!(
                "{} is revised (revision {}) and still waits for the user's approval before delivery to {}.\n",
                message.id,
                message.revision.unwrap_or_default(),
                message.to
            )
        }
        _ => render(channel, Reader::of(caller_role, channel), !changes_a_task(call), reply, now_ms),
    };
    // A Counsel's draft, first written or written again: how it is changed while it waits.
    if let (Some(role), BoardCall::Say { .. } | BoardCall::MessageRevise { .. }, BoardReply::Message { message }) =
        (caller_role, call, reply)
    {
        if role.is_counsel() && message.withheld == Some(cf_proto::Withheld::Pending) {
            let _ = match channel {
                Channel::Cli => {
                    writeln!(out, "To change it while it waits: cf4 message revise {} \"<text>\"", message.id)
                }
                Channel::Mcp => writeln!(
                    out,
                    "To change it while it waits, call `message_revise` with `message_id: \"{}\"`.",
                    message.id
                ),
            };
        }
    }
    if let (Some(role), BoardCall::Ask { .. }, BoardReply::Message { message }) = (caller_role, call, reply) {
        if message.withheld.is_none() {
            if role.takes_tasks() {
                let _ = writeln!(
                    out,
                    "End your turn now. Read your inbox when notified. A note may arrive first. Follow its instructions, \
                     including any request to stop. Resume the blocked step only after reading an answer marked `answers {}`.",
                    message.id
                );
            } else {
                let _ = writeln!(out, "The reply will arrive in your inbox after your current turn ends.");
            }
        }
    }
    out
}

/// A Switch asked `--fresh` (the person's alone): its new conversation is handed nothing.
fn fresh_switched(member: &MemberView) -> String {
    match &member.switching_to {
        Some(to) => format!(
            "{} is switched to {to} once its turn ends: its terminal is then closed, and a new \
             conversation is started there with no hand-over, idle until it is told something.\n",
            member.name
        ),
        None => format!(
            "{} is switched to {}: a new conversation with no hand-over, idle until it is told something; \
             cf4 history reads the earlier ones.\n",
            member.name,
            runs_on(member)
        ),
    }
}

fn log_text(messages: &[MessageView]) -> String {
    messages.iter().fold(String::new(), |mut out, m| {
        let _ = write!(out, "{} · {} from {} to {}", m.id, kind_word(m.kind), m.from, m.to);
        if let Some(task) = &m.task_id {
            let _ = write!(out, " · {task}");
        }
        let _ = write!(out, "\n{}\n---\n", m.body);
        out
    })
}

fn render(channel: Channel, reader: Reader, task_in_full: bool, reply: &BoardReply, now_ms: u64) -> String {
    match reply {
        BoardReply::Heard => String::new(),
        BoardReply::ForYou { messages } if messages.is_empty() => "Nothing was written to you here.\n".to_owned(),
        BoardReply::ForYou { messages } => {
            messages.iter().map(|m| message_for(channel, m)).collect::<Vec<_>>().join("\n---\n")
        }
        BoardReply::LogPage { messages, .. } if messages.is_empty() => "Nothing was written here yet.\n".to_owned(),
        // Every message, with who it went to: the log is the person's, of everyone's.
        BoardReply::LogPage { messages, has_more } => {
            let mut out = log_text(messages);
            if *has_more {
                match messages.first() {
                    Some(oldest) => {
                        let _ = writeln!(out, "Older messages remain before {}.", oldest.id);
                    }
                    None => out.push_str("Older messages remain before these.\n"),
                }
            }
            out
        }
        BoardReply::Projects { projects } if projects.is_empty() => {
            "No projects yet. Add the folder you are in with: cf4 project add\n".to_owned()
        }
        // The short name first: it is what `--project` takes.
        BoardReply::Projects { projects } => projects.iter().fold(String::new(), |mut out, p| {
            let _ = write!(out, "{}  {}  {}", p.slug, p.name, p.dir);
            if let Some(description) = &p.description {
                let _ = write!(out, "  {description}");
            }
            out.push('\n');
            out
        }),
        BoardReply::Project { project } => {
            format!("Project {} ({}) is at {}.\n", project.name, project.slug, project.dir)
        }
        BoardReply::ProjectRenamed { project, was } if *was == project.name => {
            format!("{} keeps its name.\n", project.name)
        }
        BoardReply::ProjectRenamed { project, was } => {
            format!("{was} is now {}. Its short name for cf4 stays {}.\n", project.name, project.slug)
        }
        BoardReply::ProjectDescribed { project } => match &project.description {
            Some(_) => format!("The description of {} is saved.\n", project.name),
            None => format!("{} has no description.\n", project.name),
        },
        BoardReply::ProjectRemoved { project, ended, all_ended } => {
            let mut out = format!(
                "Removed {} ({}) from ConsensFlow. Its folder at {} was not touched.\n",
                project.name, project.slug, project.dir
            );
            if !ended.is_empty() {
                let _ = writeln!(out, "Ended terminals: {}.", ended.join(", "));
            }
            if !all_ended {
                out.push_str("Some processes started inside its terminals could not be confirmed ended.\n");
            }
            out
        }
        BoardReply::ProjectStarted { project, chief_failed, not_started } => {
            let mut out = match chief_failed {
                None => format!("Project {} ({}) is started at {}\n", project.name, project.slug, project.dir),
                Some(why) => format!(
                    "Project {} ({}) is added at {}, and its Chief could not be started: {why}\n",
                    project.name, project.slug, project.dir
                ),
            };
            for member in not_started {
                let _ = writeln!(out, "{} could not be started: {}", member.member, member.why);
            }
            out
        }
        BoardReply::MemberHands { member } => format!(
            "{}'s own hands is {}: {}. It is told so when it changes.\n",
            member.name,
            if member.own_hands { "on" } else { "off" },
            if member.own_hands { "it does the work itself" } else { "it has workers do the work" }
        ),
        BoardReply::ProjectResumed { project, started, not_started } => {
            let mut out = match started.as_slice() {
                [] => format!("{} is resumed. No team member had anything to be started for.\n", project.name),
                members => format!("{} is resumed. Started: {}.\n", project.name, members.join(", ")),
            };
            for member in not_started {
                let _ = writeln!(out, "{} was not started: {}", member.member, member.why);
            }
            out
        }
        BoardReply::ProjectClosed { project, ended, all_ended } => {
            let mut out = match ended.as_slice() {
                [] => format!("{} is closed. No terminal was running.", project.name),
                members => format!("{} is closed. Its terminals are ended: {}.", project.name, members.join(", ")),
            };
            if !all_ended {
                out.push_str(" Something one of them started may still be running.");
            }
            out.push_str(" Resume it with: cf4 project resume\n");
            out
        }
        BoardReply::Harnesses { harnesses } => harnesses.iter().fold(String::new(), |mut out, h| {
            let _ = writeln!(out, "{}  {}", h.id, if h.installed { "installed" } else { "not found" });
            out
        }),
        BoardReply::Models { harness, listing, .. } => models(harness, listing),
        BoardReply::Member { member } => match &member.backup_of {
            Some(of) => format!(
                "{} ({}) is {of}'s backup: it takes {of}'s tasks only when {of} cannot run them.\n",
                member.name, member.harness
            ),
            None => format!("Team member {} ({}) is on the board.\n", member.name, member.harness),
        },
        BoardReply::MemberRemoved { name, backup, handed_over_to, handed_over_tasks, handed_over_messages } => {
            match (backup, handed_over_to) {
                (Some(backup), _) => format!("{name} is taken off the team, and its backup {backup} with it.\n"),
                (None, Some(to)) => format!(
                    "{name} is taken off the team; open work handed over to @{to} ({handed_over_tasks} task{}, \
                     {handed_over_messages} message{}).\n",
                    if *handed_over_tasks == 1 { "" } else { "s" },
                    if *handed_over_messages == 1 { "" } else { "s" },
                ),
                (None, None) => format!("{name} is taken off the team.\n"),
            }
        }
        BoardReply::History { text, .. } => text.clone(),
        BoardReply::MemberSwitched { member } => match &member.switching_to {
            // A worker switched to its backup: its own runs stay, its open tasks go.
            _ if member.role.takes_tasks() => format!(
                "{} is switched to its backup: its open tasks move to the backup (each as its terminal comes \
                 to rest, or now), and {} rests for a while.\n",
                member.name, member.name
            ),
            Some(to) => format!(
                "{} is switched to {to} once its turn ends: its terminal is then closed, and a new \
                 conversation is started there and handed what is open.\n",
                member.name
            ),
            // Only the person reads another member's earlier conversations.
            None if reader.person => format!(
                "{} is switched to {}: a new conversation, handed what is open; cf4 history reads the \
                 earlier ones.\n",
                member.name,
                runs_on(member)
            ),
            None => format!(
                "{} is switched to {}: a new conversation, handed what is open.\n",
                member.name,
                runs_on(member)
            ),
        },
        BoardReply::MemberChanged { member } => {
            let on = runs_on(member);
            if member.restarts_at_rest {
                format!(
                    "{} runs on {on}: its terminal is started again on its own conversation as soon as it is at \
                     rest (between turns, nothing being told to it, nobody typing in it).\n",
                    member.name
                )
            } else {
                let still = if member.running { " The terminal it has now goes on as it was started." } else { "" };
                format!("{} runs on {on} from its next start.{still}\n", member.name)
            }
        }
        BoardReply::MemberStopped { member, all_ended: true } => format!(
            "{name} is stopped: its terminal is ended, and it is not started again until you \
             run: cf4 team start {name}\n",
            name = member.name
        ),
        BoardReply::MemberStopped { member, .. } => format!(
            "{name} is stopped, and is not started again until you run: cf4 team start {name}\n\
             Not everything its terminal started is seen to be gone: something could not be \
             ended, or the board could not tell.\n",
            name = member.name
        ),
        BoardReply::MemberStarted { member, failed: Some(why) } => {
            format!("{} could not be started: {why}\n", member.name)
        }
        BoardReply::MemberStarted { member, .. } if member.running => {
            format!("{} is started.\n", member.name)
        }
        // Not up, and not for a start that failed: a worker that holds no task, which has
        // nowhere to be started. Nothing it is written brings its terminal up; a task does.
        BoardReply::MemberStarted { member, .. } => {
            format!("{} is not stopped. It holds no task: its terminal comes up when it is given one.\n", member.name)
        }
        BoardReply::Board { board: view } => board_as(view, reader, now_ms),
        BoardReply::Task { task } => {
            // Shown alone, without the team: `task.assignee_role` still preserves Lead labels.
            let mut out = task_line(task, &[], &[], now_ms);
            out.push('\n');
            if let Some(parent) = &task.parent_feature_id {
                let _ = writeln!(out, "Feature: {parent}");
            }
            if let Some(prev) = &task.continue_from {
                let _ = writeln!(out, "Continues: {prev}");
            }
            if let Some(needs) = &task.needs {
                if !needs.is_empty() {
                    let _ = writeln!(out, "Needs: {}", needs.join(", "));
                }
            }
            if let Some(route) = route_line(task, now_ms) {
                let _ = writeln!(out, "{route}");
            }
            if task_in_full && !task.brief.is_empty() {
                let _ = writeln!(out, "{}", task.brief);
            }
            if let Some(result) = task.result.as_ref().filter(|_| task_in_full) {
                let _ = writeln!(out, "Result: {result}");
            }
            if let Some(check) = &task.checked {
                let _ = writeln!(out, "Checked by {}: {}", check.by, check.what);
            }
            out
        }
        BoardReply::TaskCancelled { task, cascaded, already_cancelled } => {
            match (cascaded.as_slice(), already_cancelled) {
                ([], _) => format!("{} is cancelled.\n", task.id),
                (_, false) => format!("{} is cancelled (along with subtasks: {}).\n", task.id, cascaded.join(", ")),
                (_, true) => {
                    format!(
                        "{} was already cancelled; cancelled remaining subtasks: {}.\n",
                        task.id,
                        cascaded.join(", ")
                    )
                }
            }
        }
        BoardReply::TasksDeleted { deleted, kept } => {
            let mut out = match deleted.len() {
                0 => "No finished tasks were deleted.\n".to_owned(),
                1 => format!("Deleted {}.\n", deleted[0]),
                n => format!("Deleted {n} finished tasks ({}).\n", deleted.join(", ")),
            };
            for item in kept {
                let _ = writeln!(out, "Kept {}: {}.", item.id, item.why);
            }
            out
        }
        BoardReply::Message { message } => match message.withheld {
            Some(cf_proto::Withheld::Pending) => {
                format!("{} is queued for the user's approval before delivery to {}.\n", message.id, message.to)
            }
            Some(cf_proto::Withheld::Declined) => {
                format!("{} to {} is declined (not delivered).\n", message.id, message.to)
            }
            _ => format!("{} is sent to {}.\n", message.id, message.to),
        },
        BoardReply::Inbox { messages, brief, standing, more, again } => {
            // A member is brought one message a turn (a coordinator, a member's notes about
            // one task with that task's result, together: each with its own next step, the
            // result's last): what waits is said, so that it ends its turn to be brought the
            // next, and does not read on for it.
            let waits = match more {
                0 => String::new(),
                1 => "1 more waits for you: end your turn, and you are brought it.\n".to_owned(),
                more => format!("{more} more wait for you: end your turn, and you are brought the next.\n"),
            };
            // Given again because it was asked for again in the same turn: said, so that
            // it is not taken for a new message and done twice.
            let same = match (*again, messages.len()) {
                (false, _) => "",
                (true, 0 | 1) => {
                    "You were brought this earlier in this turn; it is given again, and nothing \
                     new is with it.\n"
                }
                // A coordinator's notes about one task with its result, brought together (`T-415`).
                (true, _) => {
                    "You were brought this earlier in this turn; these are given again, and nothing \
                     new is with them.\n"
                }
            };
            let read = match (messages.is_empty(), *more, *again) {
                (true, 0, _) => "Nothing new.\n".to_owned(),
                (true, _, _) => format!("Nothing more for this turn. {waits}"),
                (false, 0, false) => {
                    messages.iter().map(|m| message_for(channel, m)).collect::<Vec<_>>().join("\n---\n")
                }
                (false, _, _) => {
                    let read = messages.iter().map(|m| message_for(channel, m)).collect::<Vec<_>>().join("\n---\n");
                    format!("{}\n---\n{same}{waits}", read.trim_end())
                }
            };
            // The member's place on the board, then the task it holds, before what is new.
            let mut out = String::new();
            for first in [brief, standing].into_iter().flatten() {
                let _ = write!(out, "{}\n---\n", first.trim_end());
            }
            out + &read
        }
        // The work is in the project's folder, where its worker did it: accepting its
        // result changes nothing there, and that is said.
        BoardReply::Accept { task } => format!(
            "{} is accepted: it is finished. Nothing in the project's folder was changed by accepting it.\n",
            task.id
        ),
        BoardReply::RoleBrief { brief, .. } => format!("{}\n", brief.trim_end()),
        BoardReply::TeamNotified { notified } => {
            if notified.is_empty() {
                "No coordinator needed notifying.\n".to_owned()
            } else {
                let names: Vec<String> = notified.iter().map(|n| format!("@{n}")).collect();
                format!("Notified {} of the team change.\n", names.join(", "))
            }
        }
        BoardReply::SpecsSettings { settings } => {
            let mut out = String::new();
            let state = if settings.app.on { "on" } else { "off" };
            let _ = writeln!(
                out,
                "App default specs: {state} (folder: {}, variant: {})",
                settings.applied.folder,
                settings.applied.variant.as_str()
            );
            if let Some(version) = &settings.specmint.version {
                let _ = writeln!(out, "Bundled Specmint: v{version}");
            }
            for v in &settings.specmint.variants {
                let ver = v.version.as_deref().unwrap_or("unknown");
                let commit = v.commit.as_deref().unwrap_or("unknown");
                let _ = writeln!(out, "  {:10} v{ver} ({commit}) — {}", v.name.as_str(), v.about);
            }
            out
        }
        // Every block; who was told, where a save told anyone. `cf4 rules set|clear` names its
        // block ([`reply_at`]) and `cf4 rules show <block>` shows one ([`global_rules`]).
        BoardReply::GlobalRules { settings, notified } => {
            let mut out = global_rules(settings, None);
            if !notified.is_empty() {
                out.push_str(&rules_told(notified));
            }
            out
        }
        BoardReply::ProjectSpecs { project, effective } => {
            let state = if effective.on { "on" } else { "off" };
            format!(
                "{}: specs {state} (folder: {}, variant: {}).\n",
                project.slug,
                effective.folder,
                effective.variant.as_str()
            )
        }
        BoardReply::SpecsTree { tree } => {
            if !tree.exists {
                return format!("Specs folder `{}` does not exist yet.\n", tree.folder);
            }
            let mut out = format!(
                "{}/ ({}, {})\n",
                tree.folder,
                if tree.effective.on { "on" } else { "off" },
                tree.effective.variant.as_str()
            );
            fn walk(out: &mut String, entries: &[cf_proto::SpecEntry], indent: usize) {
                for entry in entries {
                    let pad = "  ".repeat(indent);
                    if entry.kind == "dir" {
                        let _ = writeln!(out, "{pad}{}/", entry.name);
                        walk(out, &entry.entries, indent + 1);
                    } else {
                        let _ = writeln!(out, "{pad}{}", entry.name);
                    }
                }
            }
            walk(&mut out, &tree.entries, 1);
            if tree.truncated {
                out.push_str("  … (truncated)\n");
            }
            out
        }
        BoardReply::SpecsFile { file } => {
            if file.truncated {
                format!("{}\n… (truncated; {} bytes total)\n", file.content.trim_end(), file.size)
            } else {
                format!("{}\n", file.content.trim_end())
            }
        }
        BoardReply::Screen { text, .. } => text.clone(),
    }
}

#[cfg(test)]
mod tests {
    use cf_proto::ProjectView;

    use super::*;

    fn note(kind: MessageKind, to: &str, task: Option<&str>) -> MessageView {
        MessageView {
            id: "m-4".to_owned(),
            from: "chief".to_owned(),
            from_role: Some(MemberRole::Chief),
            to: to.to_owned(),
            task_id: task.map(str::to_owned),
            kind,
            body: "T-1: Say hi".to_owned(),
            reply_to: None,
            created_at_ms: 1,
            withheld: None,
            read_at_ms: None,
            unreached: false,
            revision: None,
        }
    }

    /// `T-606`: a Counsel's draft, first written or written again, says its id, that it still
    /// waits, and how it is changed while it waits, in the Counsel's own channel; the person's
    /// board lists a revised draft with the revision to approve.
    #[test]
    fn a_counsels_draft_says_how_it_is_revised_and_the_board_how_it_is_approved() {
        let draft = |revision: u32| MessageView {
            from: "counsel".to_owned(),
            from_role: Some(MemberRole::Counsel),
            to: "chief".to_owned(),
            body: "Check auth.rs first.\nThen the tests.".to_owned(),
            withheld: Some(cf_proto::Withheld::Pending),
            revision: Some(revision),
            ..note(MessageKind::Note, "chief", None)
        };
        let say = BoardCall::Say { to: "chief".to_owned(), body: "Check auth.rs first.".to_owned(), task_id: None };
        let revise = BoardCall::MessageRevise { message_id: "m-4".to_owned(), body: "Check auth.rs.".to_owned() };
        let counsel = Some(MemberRole::Counsel);
        let first = reply_at(Channel::Cli, counsel, &say, &BoardReply::Message { message: draft(0) }, 1);
        assert_eq!(
            first,
            "m-4 is queued for the user's approval before delivery to chief.\n\
             To change it while it waits: cf4 message revise m-4 \"<text>\"\n"
        );
        let again = reply_at(Channel::Mcp, counsel, &revise, &BoardReply::Message { message: draft(2) }, 1);
        assert_eq!(
            again,
            "m-4 is revised (revision 2) and still waits for the user's approval before delivery to chief.\n\
             To change it while it waits, call `message_revise` with `message_id: \"m-4\"`.\n"
        );
        // A note to the person, delivered at once, says nothing of revising.
        let direct = MessageView { to: PERSON.to_owned(), withheld: None, revision: None, ..draft(0) };
        let said = reply_at(Channel::Cli, counsel, &say, &BoardReply::Message { message: direct }, 1);
        assert!(!said.contains("revise"), "{said}");

        let view = |pending: Vec<MessageView>| BoardView {
            project: ProjectView {
                slug: "demo".to_owned(),
                name: "Demo".to_owned(),
                dir: "/work/demo".to_owned(),
                description: None,
                paused: false,
                specs: None,
                inbox_for_you: None,
            },
            members: Vec::new(),
            tasks: Vec::new(),
            unread_for_you: 0,
            change: 0,
            pending_approvals: Some(pending),
        };
        // All of a draft on its line: approved from there, as of the revision on the line.
        let one_line = |id: &str, revision: u32| MessageView {
            id: id.to_owned(),
            body: "Check auth.rs first.\n".to_owned(),
            ..draft(revision)
        };
        let text = board(&view(vec![one_line("m-3", 0), one_line("m-4", 2)]));
        assert!(
            text.contains(
                "  m-3 (counsel -> chief): Check auth.rs first.  [cf4 message approve m-3 | cf4 message decline m-3]"
            ),
            "{text}"
        );
        assert!(
            text.contains(
                "  m-4 (counsel -> chief, revision 2): Check auth.rs first.  \
                 [cf4 message approve m-4 --reviewed 2 | cf4 message decline m-4]"
            ),
            "{text}"
        );
        assert!(
            text.ends_with("  A draft is read whole, with the revision to approve: cf4 history --message <m-n>\n"),
            "{text}"
        );
        // Only its first line shown: never a command that approves what was not shown; it is
        // approved where it is read whole. Two revisions alike in their first line read alike here.
        let text = board(&view(vec![MessageView { id: "m-3".to_owned(), ..draft(0) }, draft(2)]));
        for (id, revised) in [("m-3", ""), ("m-4", ", revision 2")] {
            assert!(
                text.contains(&format!(
                    "  {id} (counsel -> chief{revised}): Check auth.rs first. …  [read it whole, and how to \
                     approve it: cf4 history --message {id} | cf4 message decline {id}]"
                )),
                "{text}"
            );
        }
        assert!(!text.contains("cf4 message approve"), "{text}");
    }

    /// `T-378`: the person is told how to answer a question while it waits for their answer
    /// (the board keeps it unread till then); not once it is read: answered, or its task over or
    /// deleted, when an answer is not sent.
    #[test]
    fn the_person_is_told_how_to_answer_only_a_question_still_unread() {
        let waiting = note(MessageKind::Question, PERSON, Some("T-1"));
        let read =
            MessageView { id: "m-5".to_owned(), read_at_ms: Some(2), ..note(MessageKind::Question, PERSON, None) };
        let text = reply(&BoardReply::ForYou { messages: vec![waiting, read] });
        assert!(text.contains("Answer with: cf4 answer m-4 "), "{text}");
        assert!(!text.contains("cf4 answer m-5"), "{text}");
    }

    #[test]
    fn an_agent_is_told_what_to_do_about_what_it_reads() {
        let text = reply(&BoardReply::Inbox {
            messages: vec![note(MessageKind::Task, "w1", Some("T-1"))],
            brief: None,
            standing: None,
            more: 0,
            again: false,
        });
        assert!(text.starts_with("m-4 · task from chief · T-1\nT-1: Say hi\n"), "{text}");
        assert!(text.contains("cf4 task finish"), "{text}");
        assert!(text.contains("cf4 ask"), "{text}");

        let result = reply(&BoardReply::Inbox {
            messages: vec![note(MessageKind::Result, "chief", Some("T-1"))],
            brief: None,
            standing: None,
            more: 0,
            again: false,
        });
        assert!(result.contains("cf4 task accept T-1") && result.contains("cf4 task rework T-1"), "{result}");
        assert!(!result.contains("task diff"), "{result}");

        let question = reply(&BoardReply::Inbox {
            messages: vec![note(MessageKind::Question, PERSON, None)],
            brief: None,
            standing: None,
            more: 0,
            again: false,
        });
        assert!(question.contains("cf4 answer m-4"), "{question}");
        let nothing = BoardReply::Inbox { messages: Vec::new(), brief: None, standing: None, more: 0, again: false };
        assert_eq!(reply(&nothing), "Nothing new.\n");

        // A harness that could not be handed the member's place at launch reads it first.
        let first = reply(&BoardReply::Inbox {
            messages: vec![note(MessageKind::Task, "w1", Some("T-1"))],
            brief: Some("You are a worker.\n".to_owned()),
            standing: None,
            more: 0,
            again: false,
        });
        assert!(first.starts_with("You are a worker.\n---\nm-4 · task from chief"), "{first}");
    }

    /// `T-415`: a coordinator brought a worker's notes about one task with its result, in one
    /// read, sees each in turn, and is told what to do about the result after them.
    #[test]
    fn notes_and_a_result_brought_together_are_each_shown_and_the_result_says_what_next() {
        let from_w1 = |id: &str, kind: MessageKind, body: &str| MessageView {
            id: id.to_owned(),
            from: "w1".to_owned(),
            from_role: Some(MemberRole::Worker),
            body: body.to_owned(),
            ..note(kind, "chief", Some("T-1"))
        };
        let messages = vec![
            from_w1("m-4", MessageKind::Note, "Halfway there."),
            from_w1("m-5", MessageKind::Note, "Tests next."),
            from_w1("m-6", MessageKind::Result, "Wrote hi."),
        ];
        for (channel, accept) in [(Channel::Cli, "cf4 task accept T-1"), (Channel::Mcp, "`task_accept`")] {
            for (more, again) in [(0, false), (2, false), (0, true)] {
                let text = reply_for(
                    channel,
                    &BoardReply::Inbox { messages: messages.clone(), brief: None, standing: None, more, again },
                );
                let at = |what: &str| text.find(what).unwrap_or_else(|| panic!("{what:?} not in:\n{text}"));
                // Each in the order brought, set apart, the result last with its next step.
                assert!(at("m-4 · note from w1 · T-1\nHalfway there.\n") < at("m-5 · note from w1 · T-1\nTests next."));
                assert!(at("m-5 · note from w1") < at("m-6 · result from w1 · T-1\nWrote hi."));
                assert!(at("m-6 · result from w1") < at(accept), "{text}");
                assert_eq!(text.matches(accept).count(), 1, "{text}");
                assert!(text.contains("Tests next.\n\n---\nm-6"), "{text}");
                if again {
                    assert!(text.contains("these are given again, and nothing new is with them"), "{text}");
                } else {
                    assert!(!text.contains("given again"), "{text}");
                }
                if more == 2 {
                    assert!(text.contains("2 more wait for you"), "{text}");
                }
            }
        }
        // One given again is still "this".
        let one = reply(&BoardReply::Inbox {
            messages: vec![messages[2].clone()],
            brief: None,
            standing: None,
            more: 0,
            again: true,
        });
        assert!(one.contains("You were brought this earlier in this turn; it is given again"), "{one}");
    }

    #[test]
    fn an_ask_says_to_end_the_turn_and_wait_by_role_and_a_say_says_no_more() {
        let sent = BoardReply::Message { message: note(MessageKind::Question, "chief", None) };
        let ask = BoardCall::Ask { question: "Which greeting?".to_owned(), task_id: None };
        for channel in [Channel::Cli, Channel::Mcp] {
            for role in MemberRole::TAKING {
                assert_eq!(
                    reply_for_call(channel, Some(role), &ask, &sent),
                    "m-4 is sent to chief.\n\
                     End your turn now. Read your inbox when notified. A note may arrive first. Follow its instructions, \
                     including any request to stop. Resume the blocked step only after reading an answer marked `answers m-4`.\n"
                );
            }

            for role in [MemberRole::Chief, MemberRole::Lead, MemberRole::Counsel] {
                let text = reply_for_call(channel, Some(role), &ask, &sent);
                let mut lines = text.lines();
                assert_eq!(lines.next(), Some("m-4 is sent to chief."));
                assert_eq!(lines.next(), Some("The reply will arrive in your inbox after your current turn ends."));
                assert_eq!(lines.next(), None, "{text}");
            }

            let held = BoardReply::Message {
                message: MessageView {
                    withheld: Some(cf_proto::Withheld::Pending),
                    ..note(MessageKind::Question, "chief", None)
                },
            };
            assert_eq!(
                reply_for_call(channel, Some(MemberRole::Worker), &ask, &held),
                "m-4 is queued for the user's approval before delivery to chief.\n"
            );
        }

        let say = BoardCall::Say { to: "chief".to_owned(), body: "Halfway there.".to_owned(), task_id: None };
        assert_eq!(reply_for_call(Channel::Cli, Some(MemberRole::Worker), &say, &sent), "m-4 is sent to chief.\n");
    }

    #[test]
    fn what_the_person_wrote_to_an_agent_is_not_shown_to_it_as_from_you() {
        // To the agent that reads it, "you" is the agent. A small model took a message
        // "from you" for its own and did nothing with it.
        let mut asked = note(MessageKind::Note, "chief", None);
        asked.from = PERSON.to_owned();
        asked.body = "Please add a hello file.".to_owned();
        let text = reply(&BoardReply::Inbox {
            messages: vec![asked.clone()],
            brief: None,
            standing: None,
            more: 0,
            again: false,
        });
        assert!(text.starts_with("m-4 · note from the user\nPlease add a hello file.\n"), "{text}");
        assert!(text.contains("The user sent this message directly. Act on it now."), "{text}");
        assert!(text.contains("cf4 say person"), "{text}");

        // MCP channel recommends MCP tool names rather than bash commands (`ARCH-18`).
        let mcp_text = reply_for(
            Channel::Mcp,
            &BoardReply::Inbox { messages: vec![asked.clone()], brief: None, standing: None, more: 0, again: false },
        );
        assert!(mcp_text.contains("call `say` with `to: \"person\"`"), "{mcp_text}");
        assert!(!mcp_text.contains("cf4 say"), "{mcp_text}");

        // The person reading their own board is still "you".
        asked.from = "chief".to_owned();
        asked.to = PERSON.to_owned();
        let own =
            reply(&BoardReply::Inbox { messages: vec![asked], brief: None, standing: None, more: 0, again: false });
        assert!(own.starts_with("m-4 · note from chief\n"), "{own}");
        assert!(!own.contains("The person you work for"), "{own}");
    }

    #[test]
    fn what_became_of_a_stop_a_start_and_a_copy_is_said_as_it_was() {
        let member = |running: bool| MemberView {
            own_hands: false,
            tier: None,
            backup_of: None,
            stopped: false,
            note: None,
            terminals: Vec::new(),
            started_on: None,
            restarts_at_rest: false,
            switching_to: None,
            name: "w1".to_owned(),
            role: MemberRole::Worker,
            harness: "pi".to_owned(),
            model: None,
            effort: None,
            model_name: None,
            args: Vec::new(),
            pane_id: None,
            running,
            status: None,
            unread: 0,
            held: None,
            off: None,
            cooldown_reason: None,
            cooldown_until_ms: None,
        };
        // A stop that could not end everything does not say the terminal is ended.
        let stopped = |all_ended| reply(&BoardReply::MemberStopped { member: member(false), all_ended });
        assert!(stopped(true).contains("its terminal is ended"));
        assert!(!stopped(false).contains("its terminal is ended"), "{}", stopped(false));
        assert!(stopped(false).contains("Not everything its terminal started is seen to be gone"));

        // A start that failed is not "started".
        let started = |running, failed: Option<&str>| {
            reply(&BoardReply::MemberStarted { member: member(running), failed: failed.map(str::to_owned) })
        };
        assert_eq!(started(true, None), "w1 is started.\n");
        assert_eq!(started(false, Some("no such folder")), "w1 could not be started: no such folder\n");
        assert!(started(false, None).contains("It holds no task: its terminal comes up when it is given one"));
    }

    #[test]
    fn the_board_shows_each_members_status_what_it_holds_and_why_it_is_held() {
        let member = |name: &str, role: MemberRole, held: Option<&str>| MemberView {
            own_hands: false,
            tier: role.takes_tasks().then_some(cf_proto::Tier::Standard),
            backup_of: None,
            stopped: false,
            note: None,
            terminals: Vec::new(),
            started_on: None,
            restarts_at_rest: false,
            switching_to: None,
            name: name.to_owned(),
            role,
            harness: "pi".to_owned(),
            model: None,
            effort: None,
            model_name: None,
            args: Vec::new(),
            pane_id: None,
            running: false,
            status: None,
            unread: u32::from(held.is_some()),
            held: held.map(str::to_owned),
            off: None,
            cooldown_reason: None,
            cooldown_until_ms: None,
        };
        let text = board(&BoardView {
            project: ProjectView {
                slug: "demo".to_owned(),
                name: "Demo".to_owned(),
                dir: "/work/demo".to_owned(),
                description: None,
                paused: false,
                specs: None,
                inbox_for_you: None,
            },
            members: vec![
                member("chief", MemberRole::Chief, None),
                member("w1", MemberRole::Worker, Some("you have unsent text in its terminal")),
            ],
            tasks: vec![TaskView {
                routed: None,
                id: "T-1".to_owned(),
                title: "Say hi".to_owned(),
                brief: String::new(),
                state: TaskState::Queued,
                assignee: Some("w1".to_owned()),
                assignee_role: Some(MemberRole::Worker),
                parent_feature_id: None,
                needs: None,
                continue_from: None,
                slot_wait: None,
                answer_queued: false,
                result: None,
                changed_at_ms: 0,
                checked: None,
            }],
            unread_for_you: 2,
            change: 0,
            pending_approvals: None,
        });
        assert!(text.contains("  chief  chief (own hands: off)  pi  not started\n"), "{text}");
        assert!(
            text.contains(
                "  w1  standard worker  pi  held on T-1  1 unread  held: you have unsent text in its terminal\n"
            ),
            "{text}"
        );
        assert!(!text.contains("not running"), "{text}");
        assert!(text.contains("  T-1  queued  w1  Say hi\n"), "{text}");
        assert!(text.contains("For you: 2 unread"), "{text}");

        // Strict worker precedence: available when free, paused by person when stopped, cooling down on cooldown.
        let mut free_w = member("w2", MemberRole::Worker, None);
        let mut paused_w = member("w3", MemberRole::Worker, None);
        paused_w.stopped = true;
        let mut cool_w = member("w4", MemberRole::Worker, None);
        cool_w.cooldown_reason = Some("quota exhausted".to_owned());
        free_w.unread = 0;
        let statuses = board(&BoardView {
            project: ProjectView {
                slug: "demo".to_owned(),
                name: "Demo".to_owned(),
                dir: "/work/demo".to_owned(),
                description: None,
                paused: false,
                specs: None,
                inbox_for_you: None,
            },
            members: vec![free_w, paused_w, cool_w],
            tasks: Vec::new(),
            unread_for_you: 0,
            change: 0,
            pending_approvals: None,
        });
        assert!(statuses.contains("  w2  standard worker  pi  available\n"), "{statuses}");
        assert!(statuses.contains("  w3  standard worker  pi  paused by person\n"), "{statuses}");
        assert!(statuses.contains("  w4  standard worker  pi  cooling down (quota exhausted)"), "{statuses}");
        assert!(!statuses.contains("not running"), "{statuses}");

        // A worker that holds two tasks: both on its line, and each task's terminal under it.
        let task = |id: &str, state: TaskState| TaskView {
            routed: None,
            id: id.to_owned(),
            title: format!("Do {id}"),
            brief: String::new(),
            state,
            assignee: Some("w1".to_owned()),
            assignee_role: Some(MemberRole::Worker),
            parent_feature_id: None,
            needs: None,
            continue_from: None,
            slot_wait: None,
            answer_queued: false,
            result: None,
            changed_at_ms: 0,
            checked: None,
        };
        let terminal = |id: &str, running: bool, held: Option<&str>| cf_proto::TerminalView {
            task: Some(id.to_owned()),
            pane_id: format!("pane-{id}"),
            running,
            status: None,
            held: held.map(str::to_owned),
        };
        let mut w1 = member("w1", MemberRole::Worker, None);
        w1.running = true;
        w1.terminals =
            vec![terminal("T-1", true, None), terminal("T-2", false, Some("its harness ended as it started"))];
        let text = board(&BoardView {
            project: ProjectView {
                slug: "demo".to_owned(),
                name: "Demo".to_owned(),
                dir: "/work/demo".to_owned(),
                description: None,
                paused: false,
                specs: None,
                inbox_for_you: None,
            },
            members: vec![w1],
            tasks: vec![task("T-1", TaskState::Working), task("T-2", TaskState::Done)],
            unread_for_you: 0,
            change: 0,
            pending_approvals: None,
        });
        assert!(
            text.contains("  w1  standard worker  pi  busy on T-1, T-2 (reports nothing; see: cf4 screen w1)\n"),
            "{text}"
        );
        assert!(text.contains("\n    T-1's terminal: reports nothing; see: cf4 screen w1 T-1\n"), "{text}");
        assert!(text.contains("\n    T-2's terminal: starting  held: its harness ended as it started\n"), "{text}");
        assert!(!text.contains("not running"), "{text}");
    }

    #[test]
    fn a_task_waiting_for_a_slot_says_nobody_there_is_free_to_take_it() {
        let route = RouteView { role: MemberRole::Reviewer, tier: Some(cf_proto::Tier::Complex), asked: None };
        let task = TaskView {
            routed: Some(route),
            id: "T-2".to_owned(),
            title: "Review".to_owned(),
            brief: String::new(),
            state: TaskState::Lined,
            assignee: None,
            assignee_role: None,
            parent_feature_id: None,
            needs: None,
            continue_from: None,
            slot_wait: None,
            answer_queued: false,
            result: None,
            changed_at_ms: 0,
            checked: None,
        };
        let said = reply(&BoardReply::Task { task: task.clone() });
        assert!(said.contains("It waits in line for the complex reviewer slot."), "{said}");

        let waiting_on_needs =
            reply(&BoardReply::Task { task: TaskView { needs: Some(vec!["T-1".to_owned()]), ..task.clone() } });
        assert!(
            waiting_on_needs.contains("It waits on T-1, then goes to the complex reviewer slot."),
            "{waiting_on_needs}"
        );

        let assigned_waiting_on_needs = reply(&BoardReply::Task {
            task: TaskView { assignee: Some("r1".to_owned()), needs: Some(vec!["T-1".to_owned()]), ..task.clone() },
        });
        assert!(assigned_waiting_on_needs.contains("It waits on T-1, then goes to r1."), "{assigned_waiting_on_needs}");

        let busy = reply(&BoardReply::Task {
            task: TaskView {
                slot_wait: Some(cf_proto::SlotWait::Busy {
                    member: "gpt-6-1-terra-max".to_owned(),
                    holding: vec!["T-4".to_owned()],
                }),
                ..task.clone()
            },
        });
        assert!(busy.contains("(waits for gpt-6-1-terra-max holding T-4)"), "{busy}");
        assert!(
            busy.contains(
                "waits for gpt-6-1-terra-max holding T-4. It goes to gpt-6-1-terra-max as soon as it is free."
            ),
            "{busy}"
        );
        assert!(!busy.contains("empty complex reviewer slot"), "{busy}");

        let stopped = reply(&BoardReply::Task {
            task: TaskView { slot_wait: Some(cf_proto::SlotWait::Stopped { member: "r1".to_owned() }), ..task.clone() },
        });
        assert!(stopped.contains("(r1 is paused)"), "{stopped}");
        assert!(stopped.contains("r1 holds the slot, and is stopped"), "{stopped}");

        let empty =
            reply(&BoardReply::Task { task: TaskView { slot_wait: Some(cf_proto::SlotWait::Empty), ..task.clone() } });
        assert!(empty.contains("(empty complex reviewer slot)"), "{empty}");
        assert!(empty.contains("no team member holds this slot yet"), "{empty}");

        // Said to a task nobody has read yet: one line, in both channels (`BFR-07`).
        let say = BoardCall::Say { to: "T-2".to_owned(), body: "Mind the docs.".to_owned(), task_id: None };
        for channel in [Channel::Cli, Channel::Mcp] {
            let told = reply_for_call(channel, Some(MemberRole::Chief), &say, &BoardReply::Task { task: task.clone() });
            assert_eq!(told, "Added to T-2's brief: its member reads it with the task.\n");
        }
    }

    #[test]
    fn a_task_waiting_for_a_resting_slot_says_cooling_down() {
        let route = RouteView { role: MemberRole::Reviewer, tier: Some(cf_proto::Tier::Complex), asked: None };
        let routed = TaskView {
            routed: Some(route),
            id: "T-2".to_owned(),
            title: "Review".to_owned(),
            brief: String::new(),
            state: TaskState::Lined,
            assignee: None,
            assignee_role: None,
            parent_feature_id: None,
            needs: None,
            continue_from: None,
            slot_wait: Some(cf_proto::SlotWait::Resting { member: "r1".to_owned(), until_ms: None }),
            answer_queued: false,
            result: None,
            changed_at_ms: 0,
            checked: None,
        };
        let said = reply(&BoardReply::Task { task: routed.clone() });
        assert!(said.contains("(r1 is cooling down)"), "{said}");
        assert!(
            said.contains("It waits for the complex reviewer slot: r1 is cooling down. It goes to the slot as soon as cooldown ends."),
            "{said}"
        );

        let assigned = reply(&BoardReply::Task { task: TaskView { assignee: Some("r1".to_owned()), ..routed } });
        assert!(assigned.contains("It waits in line for r1 (r1 is cooling down)."), "{assigned}");

        // A paged log renders like the full log, with a note when older messages remain.
        let page =
            reply(&BoardReply::LogPage { messages: vec![note(MessageKind::Note, "chief", None)], has_more: true });
        assert!(page.contains("m-4 · note from chief to chief"), "{page}");
        assert!(page.contains("Older messages remain before m-4."), "{page}");
        // Multi-message page cites the first (oldest) message.
        let mut older = note(MessageKind::Note, "chief", None);
        older.id = "m-2".to_owned();
        let mut newer = note(MessageKind::Note, "chief", None);
        newer.id = "m-7".to_owned();
        let multi = reply(&BoardReply::LogPage { messages: vec![older, newer], has_more: true });
        assert!(multi.contains("Older messages remain before m-2."), "{multi}");
        let last_page =
            reply(&BoardReply::LogPage { messages: vec![note(MessageKind::Note, "chief", None)], has_more: false });
        assert!(!last_page.contains("Older messages remain"), "{last_page}");
    }

    #[test]
    fn a_task_waiting_for_a_resting_slot_says_how_long_the_rest_has_left_when_it_is_known() {
        const MIN: u64 = 60_000;
        const HOUR: u64 = 60 * MIN;
        const DAY: u64 = 24 * HOUR;
        let now = 1_700_000_000_000;
        let long = Some(now + 3 * DAY + 16 * HOUR + 5 * MIN);
        assert_eq!(cooling_down_words("r1", long, now), "r1 is cooling down (~3d 16h left)");
        assert_eq!(cooling_down_words("r1", None, now), "r1 is cooling down");
        assert_eq!(cooling_down_words("r1", Some(now), now), "r1 is cooling down", "over already");

        let route = RouteView { role: MemberRole::Reviewer, tier: Some(cf_proto::Tier::Complex), asked: None };
        let until_ms = Some(now + 2 * HOUR + 15 * MIN);
        let routed = TaskView {
            routed: Some(route),
            state: TaskState::Lined,
            assignee: None,
            parent_feature_id: None,
            needs: None,
            slot_wait: Some(cf_proto::SlotWait::Resting { member: "r1".to_owned(), until_ms }),
            ..a_task()
        };
        let shown =
            |task: &TaskView| render(Channel::Cli, Reader::PERSON, true, &BoardReply::Task { task: task.clone() }, now);
        let said = shown(&routed);
        assert!(
            said.starts_with("T-1  in line  the complex reviewers  Say hi  (r1 is cooling down (~2h 15m left))\n"),
            "{said}"
        );
        assert!(
            said.contains("It waits for the complex reviewer slot: r1 is cooling down (~2h 15m left). It goes to the slot as soon as cooldown ends."),
            "{said}"
        );
        let assigned = shown(&TaskView { assignee: Some("r1".to_owned()), routed: None, ..routed.clone() });
        assert!(assigned.contains("It waits in line for r1 (r1 is cooling down (~2h 15m left)).\n"), "{assigned}");
        // The board's line for it says it too.
        let mut view = a_board();
        view.tasks = vec![routed.clone()];
        let board = board_as(&view, Reader::PERSON, now);
        assert!(
            board.contains("  T-1  in line  the complex reviewers  Say hi  (r1 is cooling down (~2h 15m left))\n"),
            "{board}"
        );
        // With no end known, nothing is added.
        let unknown = TaskView {
            slot_wait: Some(cf_proto::SlotWait::Resting { member: "r1".to_owned(), until_ms: None }),
            ..routed
        };
        let said = shown(&unknown);
        assert!(said.contains("(r1 is cooling down)\n") && !said.contains("left)"), "{said}");
    }

    fn a_member(name: &str, role: MemberRole) -> MemberView {
        MemberView {
            own_hands: false,
            tier: role.takes_tasks().then_some(cf_proto::Tier::Standard),
            backup_of: None,
            stopped: false,
            note: None,
            terminals: Vec::new(),
            started_on: None,
            restarts_at_rest: false,
            switching_to: None,
            name: name.to_owned(),
            role,
            harness: "pi".to_owned(),
            model: None,
            effort: None,
            model_name: None,
            args: Vec::new(),
            pane_id: None,
            running: true,
            status: None,
            unread: 0,
            held: None,
            off: None,
            cooldown_reason: Some("quota exhausted".to_owned()),
            cooldown_until_ms: None,
        }
    }

    fn a_task() -> TaskView {
        TaskView {
            routed: None,
            id: "T-1".to_owned(),
            title: "Say hi".to_owned(),
            brief: "THE WHOLE BRIEF".to_owned(),
            state: TaskState::Done,
            assignee: Some("w1".to_owned()),
            assignee_role: Some(MemberRole::Worker),
            parent_feature_id: Some("T-9".to_owned()),
            needs: Some(vec!["T-0".to_owned()]),
            continue_from: None,
            slot_wait: None,
            answer_queued: false,
            result: Some("THE WHOLE RESULT".to_owned()),
            changed_at_ms: 0,
            checked: None,
        }
    }

    fn a_board() -> BoardView {
        BoardView {
            project: ProjectView {
                slug: "demo".to_owned(),
                name: "Demo".to_owned(),
                dir: "/work/demo".to_owned(),
                description: None,
                paused: true,
                specs: None,
                inbox_for_you: None,
            },
            members: vec![a_member("chief", MemberRole::Chief), a_member("w1", MemberRole::Worker)],
            tasks: vec![a_task()],
            unread_for_you: 3,
            change: 0,
            pending_approvals: None,
        }
    }

    #[test]
    fn a_task_change_is_confirmed_in_a_few_lines_and_only_task_show_gives_it_whole() {
        let reply = BoardReply::Task { task: a_task() };
        let shown =
            reply_for_call(Channel::Cli, None, &BoardCall::TaskShow { task_id: Some("T-1".to_owned()) }, &reply);
        assert!(shown.contains("THE WHOLE BRIEF") && shown.contains("Result: THE WHOLE RESULT"), "{shown}");
        let changes = [
            BoardCall::TaskNew {
                title: "t".to_owned(),
                brief: "b".to_owned(),
                assignee: None,
                tier: None,
                role: None,
                needs: None,
                after: None,
                for_feature: None,
            },
            BoardCall::TaskAssign { task_id: "T-1".to_owned(), member: "w1".to_owned() },
            BoardCall::TaskFinish { task_id: None, result: "r".to_owned() },
            BoardCall::TaskAccept { task_id: "T-1".to_owned() },
            BoardCall::TaskRework { task_id: "T-1".to_owned(), note: "n".to_owned() },
            BoardCall::TaskCheck { task_id: "T-1".to_owned(), what: "w".to_owned() },
        ];
        for call in &changes {
            for channel in [Channel::Cli, Channel::Mcp] {
                let compact = reply_for_call(channel, Some(MemberRole::Chief), call, &reply);
                assert!(compact.starts_with("T-1  done  w1  Say hi\n"), "{call:?}: {compact}");
                assert!(compact.contains("Feature: T-9") && compact.contains("Needs: T-0"), "{call:?}: {compact}");
                assert!(
                    !compact.contains("THE WHOLE BRIEF") && !compact.contains("THE WHOLE RESULT"),
                    "{call:?}: {compact}"
                );
            }
        }
    }

    #[test]
    fn an_agent_reads_the_board_without_what_only_the_person_does() {
        let view = a_board();
        let person = board(&view);
        for hint in ["cf4 project resume", "For you: 3 unread", "cf4 team start w1"] {
            assert!(person.contains(hint), "{hint}: {person}");
        }
        for channel in [Channel::Cli, Channel::Mcp] {
            for role in [MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Counsel] {
                let agent = board_for(&view, Some(role), channel);
                for hint in ["cf4 project resume", "For you:", "cf4 team start", "cf4 team add"] {
                    assert!(!agent.contains(hint), "{role:?}/{channel:?} {hint}: {agent}");
                }
                assert!(agent.contains("until the user resumes it"), "{agent}");
                // No agent role is told how to read a screen.
                assert!(!agent.contains("screen"), "{role:?}/{channel:?}: {agent}");
            }
        }
    }

    /// A feature's cancel says which of its tasks went with it, or, cancelled before, which
    /// of them were left and are cancelled now.
    #[test]
    fn a_cancel_names_the_subtasks_cancelled_with_it() {
        let cancelled = |cascaded: &[&str], already_cancelled| {
            reply(&BoardReply::TaskCancelled {
                task: a_task(),
                cascaded: cascaded.iter().map(|id| (*id).to_owned()).collect(),
                already_cancelled,
            })
        };
        assert_eq!(cancelled(&[], false), "T-1 is cancelled.\n");
        assert_eq!(cancelled(&["T-2", "T-4"], false), "T-1 is cancelled (along with subtasks: T-2, T-4).\n");
        assert_eq!(cancelled(&["T-4"], true), "T-1 was already cancelled; cancelled remaining subtasks: T-4.\n");
        // Only what is cancelled is on the wire: a plain cancel reads as it always did.
        let plain = serde_json::to_value(BoardReply::TaskCancelled {
            task: a_task(),
            cascaded: Vec::new(),
            already_cancelled: false,
        })
        .unwrap();
        assert!(plain.get("cascaded").is_none() && plain.get("already_cancelled").is_none(), "{plain}");
    }

    /// No reply an agent can be given over MCP tells it to run `cf4 …` (`T-123 F11`).
    #[test]
    fn no_reply_an_agent_reads_over_mcp_names_the_command_line() {
        let mut switched = a_member("lead1", MemberRole::Lead);
        switched.cooldown_reason = None;
        let mut worker_switched = a_member("w1", MemberRole::Worker);
        worker_switched.cooldown_reason = None;
        let mut message = note(MessageKind::Note, "chief", None);
        message.from = PERSON.to_owned();
        let replies = [
            BoardReply::Board { board: a_board() },
            BoardReply::Task { task: a_task() },
            BoardReply::TaskCancelled { task: a_task(), cascaded: Vec::new(), already_cancelled: false },
            BoardReply::TaskCancelled { task: a_task(), cascaded: vec!["T-2".to_owned()], already_cancelled: false },
            BoardReply::TaskCancelled { task: a_task(), cascaded: vec!["T-2".to_owned()], already_cancelled: true },
            BoardReply::Accept { task: a_task() },
            BoardReply::MemberSwitched { member: switched.clone() },
            BoardReply::MemberSwitched { member: worker_switched },
            BoardReply::MemberSwitched { member: MemberView { switching_to: Some("codex".to_owned()), ..switched } },
            BoardReply::Inbox {
                messages: vec![
                    note(MessageKind::Task, "w1", Some("T-1")),
                    note(MessageKind::Result, "chief", Some("T-1")),
                    note(MessageKind::Question, "chief", None),
                    note(MessageKind::Nudge, "w1", Some("T-1")),
                    message,
                ],
                brief: None,
                standing: None,
                more: 2,
                again: false,
            },
            BoardReply::Inbox { messages: Vec::new(), brief: None, standing: None, more: 0, again: false },
            BoardReply::Message { message: note(MessageKind::Note, "chief", None) },
            BoardReply::RoleBrief { brief: "brief".to_owned(), revision: 1 },
        ];
        for role in [MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Counsel] {
            for reply in &replies {
                let text = reply_for_call(Channel::Mcp, Some(role), &BoardCall::Show, reply);
                assert!(!text.contains("cf4 "), "{role:?} {reply:?}:\n{text}");
            }
        }
        // A worker switched to its backup is told where its tasks went, not of a new conversation.
        let text = reply_for_call(
            Channel::Mcp,
            Some(MemberRole::Chief),
            &BoardCall::Show,
            &BoardReply::MemberSwitched { member: a_member("w1", MemberRole::Worker) },
        );
        assert!(text.contains("its open tasks move to the backup") && !text.contains("new conversation"), "{text}");
    }

    #[test]
    fn a_fresh_switch_is_said_to_hand_nothing_over() {
        let call = |skip_history| BoardCall::MemberSwitch {
            name: "lead1".to_owned(),
            harness: "claude".to_owned(),
            model: None,
            effort: None,
            read: None,
            now: false,
            skip_history,
        };
        let done = a_member("lead1", MemberRole::Lead);
        let waits = MemberView { switching_to: Some("claude".to_owned()), ..done.clone() };
        for member in [done, waits] {
            let reply = BoardReply::MemberSwitched { member };
            let fresh = reply_for_call(Channel::Cli, None, &call(true), &reply);
            assert!(fresh.contains("no hand-over") && !fresh.contains("handed what is open"), "{fresh}");
            let handed = reply_for_call(Channel::Cli, None, &call(false), &reply);
            assert!(handed.contains("handed what is open") && !handed.contains("no hand-over"), "{handed}");
        }
    }

    #[test]
    fn a_member_is_shown_on_its_model_as_its_list_names_it_and_its_effort() {
        let member = |model: Option<&str>, model_name: Option<&str>, effort: Option<&str>| MemberView {
            own_hands: false,
            tier: None,
            backup_of: None,
            stopped: false,
            note: None,
            terminals: Vec::new(),
            started_on: None,
            restarts_at_rest: false,
            switching_to: None,
            name: "lead1".to_owned(),
            role: MemberRole::Lead,
            harness: "devin".to_owned(),
            model: model.map(str::to_owned),
            effort: effort.map(str::to_owned),
            model_name: model_name.map(str::to_owned),
            args: Vec::new(),
            pane_id: None,
            running: false,
            status: None,
            unread: 0,
            held: None,
            off: None,
            cooldown_reason: None,
            cooldown_until_ms: None,
        };
        // Devin's launch id holds the effort: the model is shown as Devin lists it.
        assert_eq!(runs_on(&member(Some("swe-2-1-low"), Some("swe-2-1"), Some("low"))), "devin (swe-2-1 · low)");
        assert_eq!(runs_on(&member(Some("swe-2-1"), None, None)), "devin (swe-2-1)");
        assert_eq!(runs_on(&member(None, None, None)), "devin");
    }

    fn osc(state: ProgramState, msg: Option<&str>) -> cf_proto::Osc7501Record {
        cf_proto::Osc7501Record { state, kind: None, app: None, id: None, progress: None, msg: msg.map(str::to_owned) }
    }

    fn worker_member() -> MemberView {
        let mut member = a_member("w1", MemberRole::Worker);
        member.cooldown_reason = None;
        member.running = false;
        member
    }

    #[test]
    fn a_waiting_task_says_waiting_for_answer() {
        assert_eq!(state_word(TaskState::Waiting), "waiting for answer");
        let shown = reply(&BoardReply::Task { task: TaskView { state: TaskState::Waiting, ..a_task() } });
        assert!(shown.contains("T-1  waiting for answer  w1  Say hi"), "{shown}");
    }

    #[test]
    fn a_waiting_task_with_its_answer_queued_says_so_alone_and_on_the_board() {
        let waiting = TaskView { state: TaskState::Waiting, ..a_task() };
        let queued = TaskView { answer_queued: true, ..waiting.clone() };
        let alone = reply(&BoardReply::Task { task: waiting.clone() });
        assert!(alone.contains("T-1  waiting for answer  w1  Say hi"), "{alone}");
        let alone = reply(&BoardReply::Task { task: queued.clone() });
        assert!(alone.contains("T-1  waiting (answer queued)  w1  Say hi"), "{alone}");
        let on_board =
            |task: TaskView| reply(&BoardReply::Board { board: BoardView { tasks: vec![task], ..a_board() } });
        let board = on_board(waiting);
        assert!(board.contains("T-1  waiting for answer  w1  Say hi"), "{board}");
        let board = on_board(queued);
        assert!(board.contains("T-1  waiting (answer queued)  w1  Say hi"), "{board}");
    }

    #[test]
    fn member_status_names_paused_error_and_held_holders_not_busy() {
        let t1 = TaskView { state: TaskState::Working, ..a_task() };
        let mut paused = worker_member();
        paused.stopped = true;
        assert_eq!(member_status(&paused, &[&t1], Reader::PERSON, 0), "paused on T-1 (paused by person)");

        let mut errored = worker_member();
        errored.status = Some(osc(ProgramState::Error, None));
        assert_eq!(member_status(&errored, &[&t1], Reader::PERSON, 0), "error on T-1");
        errored.status = Some(osc(ProgramState::Error, Some("boom")));
        assert_eq!(member_status(&errored, &[&t1], Reader::PERSON, 0), "error on T-1 (error: boom)");

        let mut held = worker_member();
        held.held = Some("you have unsent text in its terminal".to_owned());
        assert_eq!(member_status(&held, &[&t1], Reader::PERSON, 0), "held on T-1");
        held.status = Some(osc(ProgramState::Idle, None));
        assert_eq!(member_status(&held, &[&t1], Reader::PERSON, 0), "held on T-1 (idle)");

        let mut working = worker_member();
        working.held = Some("you have unsent text in its terminal".to_owned());
        working.status = Some(osc(ProgramState::Working, None));
        assert_eq!(member_status(&working, &[&t1], Reader::PERSON, 0), "busy on T-1 (working)");
    }

    #[test]
    fn a_live_member_holding_only_done_tasks_is_holding_them_awaiting_accept() {
        let done = |id: &str| TaskView { id: id.to_owned(), state: TaskState::Done, ..a_task() };
        let (t1, t2) = (done("T-1"), done("T-2"));
        let working = TaskView { id: "T-3".to_owned(), state: TaskState::Working, ..a_task() };
        let mut idle = worker_member();
        idle.status = Some(osc(ProgramState::Idle, None));
        assert_eq!(member_status(&idle, &[&t1], Reader::PERSON, 0), "holding T-1 (awaiting accept)");
        assert_eq!(member_status(&idle, &[&t1, &t2], Reader::PERSON, 0), "holding T-1, T-2 (awaiting accept)");
        assert_eq!(member_status(&worker_member(), &[&t1], Reader::PERSON, 0), "holding T-1 (awaiting accept)");
        assert_eq!(member_status(&idle, &[&t1, &working], Reader::PERSON, 0), "busy on T-1, T-3 (idle)");
        assert_eq!(member_status(&idle, &[], Reader::PERSON, 0), "available");

        // Paused, in error, or held, it says so as before.
        let mut paused = worker_member();
        paused.stopped = true;
        assert_eq!(member_status(&paused, &[&t1], Reader::PERSON, 0), "paused on T-1 (paused by person)");
        let mut errored = worker_member();
        errored.status = Some(osc(ProgramState::Error, None));
        assert_eq!(member_status(&errored, &[&t1], Reader::PERSON, 0), "error on T-1");
        let mut held = worker_member();
        held.held = Some("you have unsent text in its terminal".to_owned());
        assert_eq!(member_status(&held, &[&t1], Reader::PERSON, 0), "held on T-1");
        held.status = Some(osc(ProgramState::Working, None));
        assert_eq!(member_status(&held, &[&t1], Reader::PERSON, 0), "busy on T-1 (working)");
    }

    #[test]
    fn the_board_shows_a_chiefs_own_hands_setting_and_no_one_elses() {
        let board_with = |chief_hands: bool| {
            let mut chief = a_member("chief", MemberRole::Chief);
            chief.cooldown_reason = None;
            chief.own_hands = chief_hands;
            let mut worker = a_member("w1", MemberRole::Worker);
            worker.cooldown_reason = None;
            worker.own_hands = true;
            board(&BoardView {
                project: ProjectView {
                    slug: "demo".to_owned(),
                    name: "Demo".to_owned(),
                    dir: "/work/demo".to_owned(),
                    description: None,
                    paused: false,
                    specs: None,
                    inbox_for_you: None,
                },
                members: vec![chief, worker],
                tasks: Vec::new(),
                unread_for_you: 0,
                change: 0,
                pending_approvals: None,
            })
        };
        let on = board_with(true);
        assert!(on.contains("  chief  chief (own hands: on)  pi"), "{on}");
        let off = board_with(false);
        assert!(off.contains("  chief  chief (own hands: off)  pi"), "{off}");
        for text in [&on, &off] {
            let worker_line = text.lines().find(|line| line.contains("w1")).expect("worker line");
            assert!(!worker_line.contains("own hands"), "{worker_line}");
        }
    }

    #[test]
    fn an_unassigned_routed_task_that_is_not_in_line_has_no_route_line() {
        let route = RouteView { role: MemberRole::Reviewer, tier: Some(cf_proto::Tier::Complex), asked: None };
        let base = TaskView {
            routed: Some(route),
            id: "T-2".to_owned(),
            title: "Review".to_owned(),
            brief: String::new(),
            state: TaskState::Cancelled,
            assignee: None,
            assignee_role: None,
            parent_feature_id: None,
            needs: None,
            continue_from: None,
            slot_wait: None,
            answer_queued: false,
            result: None,
            changed_at_ms: 0,
            checked: None,
        };
        assert_eq!(route_line(&base, 0), None);
        assert_eq!(route_line(&TaskView { state: TaskState::Backlog, ..base.clone() }, 0), None);
        let cancelled = reply(&BoardReply::Task { task: base.clone() });
        assert!(!cancelled.contains("It waits in line"), "{cancelled}");
        assert_eq!(
            route_line(&TaskView { state: TaskState::Lined, ..base.clone() }, 0).as_deref(),
            Some("It waits in line for the complex reviewer slot.")
        );
        assert_eq!(
            route_line(&TaskView { state: TaskState::Lined, needs: Some(vec!["T-1".to_owned()]), ..base }, 0)
                .as_deref(),
            Some("It waits on T-1, then goes to the complex reviewer slot.")
        );
    }

    #[test]
    fn a_cooldowns_time_left_is_said_roughly_and_only_while_it_lasts() {
        const MIN: u64 = 60_000;
        const HOUR: u64 = 60 * MIN;
        const DAY: u64 = 24 * HOUR;
        let now = 1_000 * DAY;
        assert_eq!(time_left(None, now), None);
        assert_eq!(time_left(Some(now - MIN), now), None, "over already");
        assert_eq!(time_left(Some(now), now), None, "over just now");
        assert_eq!(time_left(Some(now + 1), now).as_deref(), Some("<1m left"));
        assert_eq!(time_left(Some(now + MIN - 1), now).as_deref(), Some("<1m left"));
        assert_eq!(time_left(Some(now + MIN), now).as_deref(), Some("~1m left"));
        assert_eq!(time_left(Some(now + 14 * MIN + 59_000), now).as_deref(), Some("~14m left"));
        assert_eq!(time_left(Some(now + 2 * HOUR), now).as_deref(), Some("~2h left"));
        assert_eq!(time_left(Some(now + 2 * HOUR + 5 * MIN), now).as_deref(), Some("~2h 5m left"));
        assert_eq!(time_left(Some(now + 2 * DAY + 3 * HOUR + 7 * MIN), now).as_deref(), Some("~2d 3h left"));
        assert_eq!(time_left(Some(now + 2 * DAY + 30 * MIN), now).as_deref(), Some("~2d left"));
        assert!(time_left(Some(u64::MAX), 0).is_some_and(|left| left.starts_with('~') && left.ends_with("h left")));
    }

    #[test]
    fn cooldown_words_does_not_repeat_the_static_reset_hint_when_a_live_countdown_exists() {
        const MIN: u64 = 60_000;
        let now = 1_700_000_000_000;
        let reason = "quota reached; resets in about 3 h 54 min";
        // 3h 53m left (233 minutes): the static reset hint is dropped, not duplicated.
        assert_eq!(cooldown_words(reason, Some(now + 233 * MIN), now), "quota reached, ~3h 53m left");
        // No live countdown: the reason is unchanged, static hint retained.
        assert_eq!(cooldown_words(reason, None, now), reason);
        assert_eq!(cooldown_words(reason, Some(now), now), reason);
        // A reason without the static suffix still gets the live countdown.
        assert_eq!(cooldown_words("quota reached", Some(now + 233 * MIN), now), "quota reached, ~3h 53m left");
    }

    #[test]
    fn the_board_says_how_long_a_cooldown_has_left() {
        const MIN: u64 = 60_000;
        let now = 1_700_000_000_000;
        let mut view = a_board();
        // The Chief, and w1, which holds T-1: the cooldown is said beside the status.
        view.members[0].cooldown_until_ms = Some(now + 14 * MIN + 30_000);
        view.members[1].cooldown_until_ms = Some(now - MIN);
        // A free worker: the status says it.
        let mut free = a_member("w2", MemberRole::Worker);
        free.cooldown_until_ms = Some(now + 125 * MIN);
        view.members.push(free);
        let person = board_as(&view, Reader::PERSON, now);
        assert!(
            person.contains("  cooldown: quota exhausted, ~14m left (clear with: cf4 team start chief)"),
            "{person}"
        );
        assert!(person.contains("  cooldown: quota exhausted (clear with: cf4 team start w1)"), "{person}");
        assert!(
            person.contains("cooling down (quota exhausted, ~2h 5m left)  (clear with: cf4 team start w2)"),
            "{person}"
        );
        let agent = board_as(&view, Reader::of(Some(MemberRole::Chief), Channel::Mcp), now);
        assert!(agent.contains("  cooldown: quota exhausted, ~14m left\n"), "{agent}");
        assert!(agent.contains("cooling down (quota exhausted, ~2h 5m left)\n"), "{agent}");
        let shown = reply_at(Channel::Cli, None, &BoardCall::Show, &BoardReply::Board { board: view }, now);
        assert_eq!(shown, person);
    }

    #[test]
    fn a_check_says_nobody_was_told_whoever_checked_it() {
        let checked = TaskView {
            state: TaskState::Checked,
            checked: Some(cf_proto::CheckView { by: "chief".to_owned(), what: "ran it".to_owned() }),
            ..a_task()
        };
        let call = BoardCall::TaskCheck { task_id: "T-1".to_owned(), what: "ran it".to_owned() };
        let reply = BoardReply::Task { task: checked };
        // The Chief tells the user itself, in its own terminal: the board writes nothing to anyone.
        for channel in [Channel::Cli, Channel::Mcp] {
            let chief = reply_at(channel, Some(MemberRole::Chief), &call, &reply, 0);
            assert!(chief.ends_with("Checked by chief: ran it\n"), "{chief}");
            assert!(!chief.contains("was told"), "{chief}");
        }
        let person = reply_at(Channel::Cli, None, &call, &reply, 0);
        assert!(person.ends_with("Checked by chief: ran it\n"), "{person}");
        assert!(!person.contains("was told"), "{person}");
    }

    #[test]
    fn what_a_terminal_said_is_shown_only_while_it_works_waits_or_errs() {
        for (state, shown) in [
            (ProgramState::Working, "working: building"),
            (ProgramState::Blocked, "blocked: building"),
            (ProgramState::Error, "error: building"),
            (ProgramState::Idle, "idle"),
            (ProgramState::Done, "idle (turn ended)"),
        ] {
            assert_eq!(osc_status_words(&osc(state, Some("building"))), shown);
        }
    }

    #[test]
    fn a_task_given_by_name_says_why_it_waits_and_one_after_a_task_in_line_says_after_it() {
        let lined = TaskView {
            state: TaskState::Lined,
            assignee: Some("ar1".to_owned()),
            parent_feature_id: None,
            needs: None,
            slot_wait: Some(cf_proto::SlotWait::Resting { member: "ar1".to_owned(), until_ms: None }),
            ..a_task()
        };
        let said = reply(&BoardReply::Task { task: lined.clone() });
        assert!(said.contains("T-1  in line  ar1  Say hi  (ar1 is cooling down)\n"), "{said}");
        assert!(said.contains("It waits in line for ar1 (ar1 is cooling down).\n"), "{said}");
        assert_eq!(route_line(&TaskView { state: TaskState::Queued, slot_wait: None, ..lined.clone() }, 0), None);

        let after = TaskView {
            id: "T-2".to_owned(),
            assignee: None,
            assignee_role: None,
            needs: Some(vec!["T-1".to_owned()]),
            continue_from: Some("T-1".to_owned()),
            slot_wait: None,
            ..lined
        };
        let said = reply(&BoardReply::Task { task: after.clone() });
        assert!(said.starts_with("T-2  in line  after T-1  Say hi  (needs T-1)\n"), "{said}");
        assert!(said.contains("Continues: T-1\n") && !said.contains("nobody"), "{said}");
        assert_eq!(route_line(&after, 0), None);
    }

    fn rules_view(all: &str, roles: &[(MemberRole, &str)]) -> GlobalRulesView {
        let roles =
            roles.iter().map(|(role, text)| cf_proto::RoleRules { role: *role, text: (*text).to_owned() }).collect();
        GlobalRulesView {
            rules: cf_proto::GlobalRules { all: all.to_owned(), roles },
            block_max_bytes: 2500,
            built_in: None,
        }
    }

    /// `cf4 rules`: each block with its size and what one may hold; one block alone; none at all
    /// said plainly; and what a set or a clear did, with who was told (`GR-07`).
    #[test]
    fn the_global_rules_are_shown_block_by_block_with_their_size() {
        let none = rules_view("", &[]);
        assert_eq!(
            global_rules(&none, None),
            "No global rules set on this host (a block holds at most 2500 bytes).\n\
             Set one with: cf4 rules set <all|role> \"<text>\"\n"
        );
        let some = rules_view(
            "Be brief.",
            &[(MemberRole::Worker, "Write tests first."), (MemberRole::Designer, "PNG only — é")],
        );
        let every = global_rules(&some, None);
        assert_eq!(
            every,
            "Global rules on this host: each team member of every project reads the block for all roles and its \
             role's with its role brief (a block holds at most 2500 bytes; keep secrets and tokens out).\n\
             \nall (every role) · 9 bytes\nBe brief.\n\nworker · 18 bytes\nWrite tests first.\n\n\
             designer (image designer) · 15 bytes\nPNG only — é\n"
        );
        // The host's reply to a read is shown so too.
        let read = BoardReply::GlobalRules { settings: some.clone(), notified: Vec::new() };
        assert_eq!(reply_for_call(Channel::Cli, None, &BoardCall::GlobalRulesGet, &read), every);
        // One block, by the word it is named by; its size counted in UTF-8 bytes.
        assert_eq!(
            global_rules(&some, Some(RulesBlock::Role(MemberRole::Designer))),
            "Global rules for designer (image designer) · 15 of 2500 bytes\nPNG only — é\n"
        );
        assert_eq!(
            global_rules(&some, Some(RulesBlock::Role(MemberRole::Lead))),
            "No global rules set for lead (a block holds at most 2500 bytes).\nSet them with: cf4 rules set lead \"<text>\"\n"
        );
        // Set: the block as the host keeps it, and who was told.
        let set = BoardReply::GlobalRules {
            settings: some.clone(),
            notified: vec!["shop/@chief".to_owned(), "shop/@lead1".to_owned()],
        };
        let worker = RulesBlock::Role(MemberRole::Worker);
        assert_eq!(
            reply_for_call(Channel::Cli, None, &worker.set("Write tests first.".to_owned()), &set),
            "Global rules for worker set · 18 of 2500 bytes\nWrite tests first.\n\
             Told to read their role brief again: shop/@chief, shop/@lead1.\n"
        );
        // Cleared, and nobody running to tell.
        let cleared = BoardReply::GlobalRules { settings: none, notified: Vec::new() };
        assert_eq!(
            reply_for_call(Channel::Cli, None, &RulesBlock::All.set(String::new()), &cleared),
            "Global rules for all (every role) cleared.\nNo running Chief, lead or Counsel was sent a note now; \
             each team member reads the rules with its role brief.\n"
        );
    }

    /// The board's note that the global rules changed is stored as it reads on either channel;
    /// an agent reading it is told how to read its brief again in its own (`GR-04`, `GR-07`).
    #[test]
    fn the_global_rules_note_says_how_to_read_the_brief_again_in_the_readers_channel() {
        let changed = MessageView {
            from: BOARD.to_owned(),
            from_role: None,
            to: "chief".to_owned(),
            body: global_rules_changed_body().to_owned(),
            ..note(MessageKind::Note, "chief", None)
        };
        let cli = message_for(Channel::Cli, &changed);
        assert!(cli.ends_with(&format!("{}\n\nRe-read your role brief with: cf4 role.\n", changed.body)), "{cli}");
        let mcp = message_for(Channel::Mcp, &changed);
        assert!(mcp.ends_with("\n\nRe-read your role brief by calling `role_read`.\n"), "{mcp}");
        assert!(!mcp.contains("cf4 "), "{mcp}");
        // Another note of the board's, or those words from anyone else: no such line.
        let other = MessageView { body: "The team changed since you last saw it.".to_owned(), ..changed.clone() };
        let from_chief =
            MessageView { from: "chief".to_owned(), from_role: Some(MemberRole::Chief), ..changed.clone() };
        for message in [other, from_chief] {
            for channel in [Channel::Cli, Channel::Mcp] {
                let read = message_for(channel, &message);
                assert!(!read.contains("cf4 role") && !read.contains("`role_read`"), "{read}");
            }
        }
    }

    /// `cf4 --json rules show <block>`: that block alone, named by the parts of the host's reply.
    #[test]
    fn one_block_of_global_rules_is_given_as_json_alone() {
        let view =
            rules_view("Be brief.", &[(MemberRole::Worker, "Write tests first."), (MemberRole::Lead, "Delegate.")]);
        let one: serde_json::Value =
            serde_json::from_str(&global_rules_block_json(&view, RulesBlock::Role(MemberRole::Worker))).unwrap();
        assert_eq!(one, serde_json::json!({ "block": "worker", "text": "Write tests first.", "blockMaxBytes": 2500 }));
        let all: serde_json::Value = serde_json::from_str(&global_rules_block_json(&view, RulesBlock::All)).unwrap();
        assert_eq!(all, serde_json::json!({ "block": "all", "text": "Be brief.", "blockMaxBytes": 2500 }));
        let none = global_rules_block_json(&view, RulesBlock::Role(MemberRole::Designer));
        assert!(none.ends_with("}\n"), "{none}");
        let none: serde_json::Value = serde_json::from_str(&none).unwrap();
        assert_eq!(none, serde_json::json!({ "block": "designer", "text": "", "blockMaxBytes": 2500 }));
    }
}
