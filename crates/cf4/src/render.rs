//! A reply from the board as plain text, for a person or an agent to read.

use std::fmt::Write as _;

use cf_base::time::{Clock as _, SystemClock};
use cf_engine::text::{
    and_list, board_link_action, board_link_reason, board_link_state, consensus_guidance, from_the_person,
    guidance_for, older_board_link_reason, read_role_brief_first, start_waits_for_an_end, Channel,
    CONSENSUS_COORDINATOR_LABEL,
};
use cf_proto::board::{BOARD, PERSON};
use cf_proto::{
    Availability, BlockAction, BoardCall, BoardLinkState, BoardLinkView, BoardReply, BoardTaskFilter, BoardView,
    Coverage, GlobalRulesView, LimitKind, LimitView, MemberRole, MemberView, MessageKind, MessageView, Off,
    OutcomeNeed, ProgramState, RouteView, RuleSetView, SwitchStart, TaskOutcome, TaskRefusalView, TaskState, TaskView,
};

use crate::rules_cmd::RulesBlock;
use crate::{consensus_cmd, routines_cmd};

/// Who reads a reply, for the hints it carries: only the person reads how to see a screen
/// (`cf4 screen <member>`); any agent reads neither screen hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reader {
    /// The person, who starts, resumes and adds team members, and alone reads the technical
    /// details of a limit and is offered its recovery (`QM-05`..`QM-07`).
    person: bool,
    /// Whether this reader may be shown how to read a screen.
    screen: bool,
    /// The team member's role; none for the person.
    role: Option<MemberRole>,
    /// Channel (`Channel::Cli` or `Channel::Mcp`) for channel-aware action hints.
    channel: Channel,
}

impl Reader {
    #[cfg(test)]
    const PERSON: Self = Self { person: true, screen: true, role: None, channel: Channel::Cli };

    fn of(caller_role: Option<MemberRole>, channel: Channel) -> Self {
        match caller_role {
            None => Self { person: true, screen: true, role: None, channel },
            Some(role) => Self { person: false, screen: false, role: Some(role), channel },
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

pub(crate) fn state_word(state: TaskState) -> &'static str {
    match state {
        TaskState::Backlog => "backlog",
        TaskState::Queued => "queued",
        TaskState::Working => "working",
        TaskState::Waiting => "waiting for answer",
        TaskState::Lined => "in line",
        TaskState::Done => "done",
        TaskState::Finished => "finished",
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
    if matches!(member.availability, Availability::Blocked { .. } | Availability::Stopping { .. }) {
        if let Some(words) = availability_words(&member.availability, now_ms) {
            return words;
        }
    }
    if member.role.takes_tasks() {
        // Strict worker status precedence (`A2-07`, `QM-15`):
        // 1. active task held -> busy on <T-n> (live status or starting/held), or holding <T-n>
        //    (awaiting accept) when every task it holds is done
        // 2. member.stopped -> paused by person
        // 3. its availability when not available, in the board's words for it
        // 4. otherwise -> available (never "not running")
        if !held_tasks.is_empty() {
            let tasks = task_ids(held_tasks);
            // A board link still connecting, or waiting for its first read, holds nothing back.
            let (own, link) = first_held(member, held_tasks, reader);
            let starting =
                !member.stopped && !member.running && member.status.is_none() && member.off == Some(Off::Starting);
            let is_held = !starting && (own.is_some() || link.is_some_and(board_link_is_why_held));
            let detail = if member.stopped {
                "paused by person".to_owned()
            } else if let Some(status) = member.status.as_ref() {
                osc_status_words(status, reader)
            } else if member.running {
                reports_nothing(reader.screen_of(&member.name, None))
            } else if is_held {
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
            if is_held && member.status.as_ref().map(|status| status.state) != Some(ProgramState::Working) {
                return if detail == "held" {
                    format!("held on {tasks}")
                } else {
                    format!("held on {tasks} ({detail})")
                };
            }
            if !is_held && !starting && held_tasks.iter().all(|task| task.state == TaskState::Done) {
                return format!("holding {tasks} (awaiting accept)");
            }
            return format!("busy on {tasks} ({detail})");
        }
        if member.stopped {
            return "paused by person".to_owned();
        }
        if !member.running && member.off == Some(Off::Starting) {
            return "starting".to_owned();
        }
        if let Some(words) = availability_words(&member.availability, now_ms) {
            return words;
        }
        return "available".to_owned();
    }
    terminal_status(member, member.running, member.status.as_ref(), None, reader)
}

fn task_ids(tasks: &[&TaskView]) -> String {
    tasks.iter().map(|task| task.id.as_str()).collect::<Vec<_>>().join(", ")
}

// The board's words for whether a member may be given work (`QM-15`): one formatter,
// [`availability_words`], for every surface that says it, on the command line and over MCP alike,
// from the host's one decision as it sent it. It carries no provider text, and is the same for
// every reader. The technical details of a limit (`LimitView`) are the person's alone
// ([`limit_words`]), and only where the host sent them; nothing ticks.

/// A clock time as the board says it: "14:02 UTC" on the day of `now_ms`, "Tue 14:02 UTC" within
/// a week of it, else with its date ("2026-12-02 14:02 UTC"). In UTC, as `cf4 history` says its
/// times: the command line has no zone of its reader's to go by. Never a duration.
fn clock_words(ms: u64, now_ms: u64) -> String {
    const DAY_MS: u64 = 86_400_000;
    const WEEKDAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    let (day, today) = (ms / DAY_MS, now_ms / DAY_MS);
    let minutes = ms / 60_000 % (24 * 60);
    let time = format!("{:02}:{:02} UTC", minutes / 60, minutes % 60);
    if day == today {
        time
    } else if day.abs_diff(today) < 7 {
        // 1970-01-01, day 0, was a Thursday.
        let weekday = usize::try_from(day % 7).map_or("", |at| WEEKDAYS[at]);
        format!("{weekday} {time}")
    } else {
        cf_engine::history::utc(ms)
    }
}

/// A member as the board names it: `@w1`, or, where the host has its name no more (a member taken
/// off the team), as that.
fn at_member(name: &str) -> String {
    if name.is_empty() {
        "a member no longer on the team".to_owned()
    } else {
        format!("@{name}")
    }
}

/// Who asked for a reassignment, as `reader` reads it: the person is "you" to the person alone.
fn mover_words(by: &str, reader: Reader) -> String {
    match by {
        PERSON if reader.person => "you".to_owned(),
        PERSON => "the user".to_owned(),
        by => at_member(by),
    }
}

/// A member's availability in the board's words (`QM-15`), when it is not available: one short
/// status, its reason, and its next retry where one is scheduled. A paused project and a stop are
/// said by the board's own lines, and a resting member's pause by when it ends. Never a provider's
/// words, and the same for every reader.
fn availability_words(availability: &Availability, now_ms: u64) -> Option<String> {
    Some(match availability {
        Availability::Available => return None,
        Availability::Stopped => "stopped".to_owned(),
        Availability::Paused => "paused".to_owned(),
        Availability::Blocked { kind, task, retry_at_ms, retrying, .. } => {
            let mut words = match kind {
                LimitKind::Credit => "blocked: out of credit".to_owned(),
                _ => "blocked: usage limit".to_owned(),
            };
            if let Some(task) = task {
                let _ = write!(words, " · holds {task}");
            }
            if *retrying {
                words.push_str(" · retrying now");
            } else if let Some(at) = retry_at_ms {
                let _ = write!(words, " · retry {}", clock_words(*at, now_ms));
            }
            words
        }
        Availability::Stopping { task, to } => match (task, to) {
            (Some(task), Some(to)) => {
                format!("stopping: {task} moves to {} once its run's end is proven", at_member(to))
            }
            (Some(task), None) => format!("stopping: waits for {task}'s run to end"),
            (None, _) => "stopping: waits for its run to end".to_owned(),
        },
        Availability::Resting { kind, until_ms } => {
            let why = match kind {
                LimitKind::Model => "model unavailable",
                LimitKind::Errors => "after errors",
                _ => "on hold",
            };
            format!("resting: {why} · until {}", clock_words(*until_ms, now_ms))
        }
    })
}

/// The person's recovery commands for a blocked member, as the host allows them to this reader
/// (`BlockAction`), each with the key its block showed, copied as it is (`QM-05`..`QM-07`). Only
/// the person is offered them, on the command line; an agent reads none.
fn block_actions_words(member: &MemberView, reader: Reader) -> Option<String> {
    let Availability::Blocked { key, task, actions, .. } = &member.availability else {
        return None;
    };
    if !reader.person || actions.is_empty() {
        return None;
    }
    let (name, key) = (&member.name, format!("--incident {} --version {}", key.incident, key.version));
    let said: Vec<String> = actions
        .iter()
        .filter_map(|action| match action {
            BlockAction::TryAgain => Some(format!("try again: cf4 team retry {name} {key}")),
            BlockAction::VerifyAccess => Some(format!(
                "verify access (one short request, which may use some of its quota): cf4 team verify-access {name} {key}"
            )),
            BlockAction::ScheduleRetry => {
                Some(format!("schedule a retry: cf4 team retry-schedule {name} {key} [--at <YYYY-MM-DDTHH:MMZ>]"))
            }
            BlockAction::CancelRetry => Some(format!("cancel its retry: cf4 team retry-cancel {name} {key}")),
            BlockAction::Switch if member.role.takes_tasks() => {
                Some(format!("change what it runs on: cf4 team change {name} --harness <harness>"))
            }
            BlockAction::Switch => Some(format!("switch it: cf4 team switch {name} --harness <harness>")),
            BlockAction::Reassign => {
                task.as_ref().map(|task| format!("give {task} to another member: cf4 task assign {task} [<member>]"))
            }
        })
        .collect();
    (!said.is_empty()).then(|| said.join("; "))
}

/// The technical details of `member`'s own limit (`QM-07`), the person's alone and only where the
/// host sent them: its heading; for `usage` and `credit`, when its own attempt was refused and what
/// its provider said of a reset; for a pause, when it ends. A `rate` limit is its heading and task
/// alone (`QM-A07`).
fn limit_words(limit: &LimitView, now_ms: u64) -> String {
    let mut words = limit.heading.clone();
    match limit.kind {
        LimitKind::Usage | LimitKind::Credit => {
            match (limit.at_ms, &limit.task) {
                (Some(at_ms), Some(task)) => {
                    let _ = write!(words, " · refused {} on {task}", clock_words(at_ms, now_ms));
                }
                (Some(at_ms), None) => {
                    let _ = write!(words, " · refused {}", clock_words(at_ms, now_ms));
                }
                (None, Some(task)) => {
                    let _ = write!(words, " · on {task}");
                }
                (None, None) => {}
            }
            let provider = match (limit.kind, limit.provider_reset_ms) {
                (LimitKind::Credit, _) => "does not reset by itself".to_owned(),
                (_, Some(reset)) if reset > now_ms => format!("provider resets {}", clock_words(reset, now_ms)),
                (_, Some(reset)) => format!("provider's stated reset {} has passed", clock_words(reset, now_ms)),
                (_, None) => "provider gave no reset time".to_owned(),
            };
            let _ = write!(words, " · {provider}");
        }
        LimitKind::Rate => {
            if let Some(task) = &limit.task {
                let _ = write!(words, " on {task}");
            }
        }
        LimitKind::Model | LimitKind::Errors | LimitKind::Legacy => {
            if let Some(until) = limit.pause_until_ms {
                let _ = write!(words, " · Board pause ends {}", clock_words(until, now_ms));
            }
        }
    }
    words
}

/// What a member's limit details say to `reader`: the person alone, from the host's `limit`.
fn member_limit_words(member: &MemberView, reader: Reader, now_ms: u64) -> Option<String> {
    member.limit.as_ref().filter(|_| reader.person).map(|limit| limit_words(limit, now_ms))
}

/// Where a refused task stands, one phrase for each [`Coverage`], as the host recorded it.
fn coverage_words(coverage: &Coverage, task: &str, reader: Reader) -> String {
    match coverage {
        Coverage::Held { not_moved_to: None } => format!("{task} on hold"),
        Coverage::Held { not_moved_to: Some(to) } => {
            format!("{task} on hold · move to {} not completed", at_member(to))
        }
        Coverage::Moving { to } => format!("Moving {task} to {}", at_member(to)),
        Coverage::Blocked { to } => {
            format!("Move of {task} to {} blocked: its terminal did not confirm its stop", at_member(to))
        }
        Coverage::Moved { to, by: None } => format!("{task} moved to {}", at_member(to)),
        Coverage::Moved { to, by: Some(by) } => {
            format!("{task} moved to {} by {}", at_member(to), mover_words(by, reader))
        }
    }
}

/// The refused attempt a task carries, on its line (`QM-07`, `QM-15`).
///
/// The person reads the host's heading and refusal time with where it stands. Every team member
/// reads its status without provider details or times. The Chief also sees the available calls
/// for the current channel.
fn task_refusal_words(task: &TaskView, refusal: &TaskRefusalView, reader: Reader, now_ms: u64) -> String {
    if reader.person {
        let when = clock_words(refusal.at_ms, now_ms);
        return match &refusal.coverage {
            Coverage::Moved { by, .. } => {
                let mut words = format!("from {} · {} {when}", at_member(&refusal.member), refusal.heading);
                if let Some(by) = by {
                    let _ = write!(words, " · moved by {}", mover_words(by, reader));
                }
                words
            }
            coverage => format!(
                "{} · refused {when} on {} / {}",
                refusal.heading,
                at_member(&refusal.member),
                coverage_words(coverage, &task.id, reader)
            ),
        };
    }
    let who = at_member(&refusal.member);
    match &refusal.coverage {
        Coverage::Held { not_moved_to } => {
            let mut words = match not_moved_to {
                Some(to) => format!("{} · on hold with {who} (its move to {} was interrupted)", task.id, at_member(to)),
                None => format!("{} · on hold with {who} ({who} is blocked)", task.id),
            };
            if reader.role == Some(MemberRole::Chief) {
                let cancel = match reader.channel {
                    Channel::Cli => format!("Cancel: cf4 task cancel {}.", task.id),
                    Channel::Mcp => format!("Cancel: call `task_cancel` with `task_id: \"{}\"`.", task.id),
                };
                let _ = write!(words, " · {cancel}");
            }
            words
        }
        Coverage::Blocked { to } => {
            format!(
                "Move of {} to {} blocked: its terminal did not confirm its stop · Only the user can stop {}.",
                task.id,
                at_member(to),
                if refusal.member.is_empty() { "it" } else { &refusal.member }
            )
        }
        Coverage::Moving { to } => format!("Moving {} to {}", task.id, at_member(to)),
        Coverage::Moved { by, .. } => {
            let mut words = format!("moved from {who}");
            if let Some(by) = by {
                let _ = write!(words, " · moved by {}", mover_words(by, reader));
            }
            words
        }
    }
}

/// Where a waiting task's slot is paused by the board (`SlotWait::Resting`): its member or members,
/// and when that pause ends, where the host said.
fn board_pause_on(member: &str, until_ms: Option<u64>, now_ms: u64) -> String {
    match until_ms {
        Some(until) => format!("board pause on {member} ends {}", clock_words(until, now_ms)),
        None => format!("board pause on {member}"),
    }
}

fn reports_nothing(screen: Option<String>) -> String {
    match screen {
        Some(screen) => format!("reports nothing; see: {screen}"),
        None => "reports nothing".to_owned(),
    }
}

fn osc_status_words(status: &cf_proto::Osc7501Record, reader: Reader) -> String {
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
    if let Some(msg) = status.msg.as_deref().filter(|msg| reader.person && stands && !msg.is_empty()) {
        let _ = write!(word, ": {msg}");
    }
    word
}

/// What a terminal of a member's reports: its oldest task's, or `task`'s. A task's terminal is
/// listed only with its pane (`terminals`): one that does not run has ended, its last screen
/// kept, and is not said to be starting.
fn terminal_status(
    member: &MemberView,
    running: bool,
    status: Option<&cf_proto::Osc7501Record>,
    task: Option<&str>,
    reader: Reader,
) -> String {
    if !running && !member.stopped && task.is_none() && member.off == Some(Off::Starting) {
        return "starting".to_owned();
    }
    let Some(status) = status else {
        return if running {
            reports_nothing(reader.screen_of(&member.name, task))
        } else if member.stopped {
            "paused by person".to_owned()
        } else if task.is_some() {
            "ended".to_owned()
        } else {
            "not started".to_owned()
        };
    };
    osc_status_words(status, reader)
}

/// Said of a Stop that did not see everything end.
const NOT_ALL_SEEN_GONE: &str = "Not everything its terminal started is seen to be gone: something could not be \
                                 ended, or the board could not tell.\n";

/// A terminal's board link as `reader` reads it (`BC-13`), from its typed entry and whether that
/// terminal has a screen ([`has_screen`]), never from `held`: where it stands, then what is to be
/// done about it and by whom, as "board link lost on T-9 · …". Nothing ticks: when it came to its
/// state is not said.
fn board_link_words(link: &BoardLinkView, member: &MemberView, reader: Reader) -> String {
    let mut words = board_link_state_words(link);
    if let Some(action) = board_link_action(link, &member.name, reader.person, has_screen(member, link)) {
        let _ = write!(words, " · {action}");
    }
    words
}

/// Whether a terminal's board link is itself why it is not getting on. One connecting, waiting
/// for its first read, or being started again is no such reason.
fn board_link_is_why_held(link: &BoardLinkView) -> bool {
    !matches!(link.state, BoardLinkState::Connecting | BoardLinkState::AwaitingReceipt | BoardLinkState::Restarting)
}

/// What a terminal's `held` says of its own, beside its board link's entry, which is said from
/// its typed data: for clients that do not read that, the host puts the link's reason first and
/// the terminal's own after it, in the words of [`board_link_reason`]. An older host's name a
/// screen also where there is none, and have others for an end that is not confirmed
/// ([`older_board_link_reason`]): those are the same reason, and only taken off here. A `held`
/// that does not begin with that reason is kept whole: better said twice than lost.
fn held_beside_link<'a>(
    held: Option<&'a str>,
    link: Option<&BoardLinkView>,
    member: &MemberView,
    reader: Reader,
) -> Option<&'a str> {
    let held = held?;
    let Some(link) = link else { return Some(held) };
    let after = |reason: String| held.strip_prefix(reason.as_str());
    let today = |screen| after(board_link_reason(link, &member.name, reader.person, screen));
    let older = || older_board_link_reason(link, &member.name, reader.person).and_then(after);
    match today(has_screen(member, link)).or_else(|| today(true)).or_else(older) {
        Some("") => None,
        Some(rest) => Some(rest.strip_prefix("; ").unwrap_or(held)),
        None => Some(held),
    }
}

/// Whether there is a screen to look at of the very terminal `link` is of: one that runs, or one
/// that ended with its last screen kept. A member's `terminals` are those, each with its task (a
/// standing seat's own with none); another's is never taken for it.
fn has_screen(member: &MemberView, link: &BoardLinkView) -> bool {
    member.terminals.iter().any(|terminal| terminal.task == link.task)
}

/// The board link entry of a member's terminal for `task`, or of its own.
fn board_link_of<'a>(member: &'a MemberView, task: Option<&str>) -> Option<&'a BoardLinkView> {
    member.board_links.as_deref().unwrap_or_default().iter().find(|link| link.task.as_deref() == task)
}

/// The task of the terminal a member's own line says (`pane_id`, `running`, `status`, `held`):
/// its oldest task's, or none, its own, when it holds none or takes no tasks.
fn first_task<'a>(member: &MemberView, held_tasks: &[&'a TaskView]) -> Option<&'a str> {
    if member.role.takes_tasks() {
        held_tasks.first().map(|task| task.id.as_str())
    } else {
        None
    }
}

/// What a member's `held` says of its first terminal's own, and that terminal's board link
/// entry: its oldest task's, or its own when it holds none.
fn first_held<'a>(
    member: &'a MemberView,
    held_tasks: &[&TaskView],
    reader: Reader,
) -> (Option<&'a str>, Option<&'a BoardLinkView>) {
    let link = board_link_of(member, first_task(member, held_tasks));
    (held_beside_link(member.held.as_deref(), link, member, reader), link)
}

/// Where a terminal's board link stands, with its task.
fn board_link_state_words(link: &BoardLinkView) -> String {
    let (word, why) = board_link_state(link.state);
    let mut words = format!("board link {word}");
    if let Some(task) = &link.task {
        let _ = write!(words, " on {task}");
    }
    if let Some(why) = why {
        let _ = write!(words, ": {why}");
    }
    words
}

/// Show partial and blocked outcomes alongside the state.
fn task_state(task: &TaskView) -> String {
    let base = match task.state {
        // Its answer is there, unread: it turns working once its worker reads it (`AAD-05`).
        TaskState::Waiting if task.answer_queued => "waiting (answer queued)".to_owned(),
        state => state_word(state).to_owned(),
    };
    match (task.state, task.outcome) {
        (TaskState::Done | TaskState::Finished, Some(outcome)) if outcome != TaskOutcome::Success => {
            format!("{base} ({})", outcome.word())
        }
        _ => base,
    }
}

fn route_slot_label(route: &RouteView) -> String {
    format!("{} {}", route.tier.word(), route.role.word())
}

fn route_words(route: &RouteView) -> String {
    format!("{}s", route_slot_label(route))
}

fn task_line(task: &TaskView, members: &[MemberView], tasks: &[TaskView], reader: Reader, now_ms: u64) -> String {
    // One waiting in the line of a role and tier is nobody's yet: it is theirs.
    let holder = match (&task.assignee, &task.routed) {
        (Some(name), _) => name.clone(),
        (None, Some(route)) => format!("the {}", route_words(route)),
        // Nobody's until the task it continues is accepted: then whoever ran that one.
        (None, None) => task.continue_from.as_ref().map_or_else(|| "nobody".to_owned(), |prev| format!("after {prev}")),
    };
    let mut line = format!("{}  {}  {}  {}", task.id, task_state(task), holder, task.title);
    if task.blind {
        line.push_str("  [blind]");
    }
    if task.state == TaskState::Lined {
        let mut waits = Vec::new();
        if let Some(needs) = &task.needs {
            let satisfies_need = |t: &TaskView| {
                t.state == TaskState::Finished && t.outcome.unwrap_or(TaskOutcome::Success) == TaskOutcome::Success
            };
            let open_needs: Vec<&str> = needs
                .iter()
                .filter(|id| tasks.iter().find(|t| &t.id == *id).is_none_or(|t| !satisfies_need(t)))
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
                        waits.push(board_pause_on(member, *until_ms, now_ms));
                    }
                    cf_proto::SlotWait::Blocked { member } => {
                        waits.push(format!("{member} blocked"));
                    }
                    cf_proto::SlotWait::QuotaThreshold { member } => waits.push(if reader.person {
                        format!("{member} at quota threshold")
                    } else {
                        "waiting for an available slot".to_owned()
                    }),
                    cf_proto::SlotWait::Empty => {
                        if let Some(route) = &task.routed {
                            waits.push(format!("empty {} slot", route_slot_label(route)));
                        }
                    }
                }
            } else if !members.is_empty() {
                let slot_holder = match (&task.assignee, &task.routed) {
                    (Some(name), _) => members.iter().find(|m| m.name == *name),
                    (None, Some(route)) => members.iter().find(|m| m.role == route.role && m.tier == Some(route.tier)),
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
    // The refused attempt it carries (`QM-10`), as the host recorded it.
    if let Some(refusal) = &task.refusal {
        let _ = write!(line, "  ({})", task_refusal_words(task, refusal, reader, now_ms));
    }
    line
}

fn quota_wait(member: &str, reader: Reader) -> String {
    if reader.person {
        format!("It waits because {member} reached the quota threshold.")
    } else {
        "It waits for an available slot.".to_owned()
    }
}

/// Why a task in `name`'s line waits there.
fn waits_in_line_for(task: &TaskView, name: &str, reader: Reader, now_ms: u64) -> String {
    match &task.slot_wait {
        Some(cf_proto::SlotWait::Busy { member, holding }) => {
            format!("It waits in line for {member} holding {}.", holding.join(", "))
        }
        Some(cf_proto::SlotWait::Stopped { member }) => format!("It waits in line for {member} ({member} is stopped)."),
        Some(cf_proto::SlotWait::Resting { member, until_ms }) => {
            format!("It waits in line for {member} ({}).", board_pause_on(member, *until_ms, now_ms))
        }
        Some(cf_proto::SlotWait::Blocked { member }) => {
            format!("It waits in line for {member} ({member} is blocked until the user retries it).")
        }
        None => match task.needs.as_deref().filter(|needs| !needs.is_empty()) {
            Some(needs) => format!("It waits on {}, then goes to {name}.", needs.join(", ")),
            None => format!("It waits in line for {name}."),
        },
        Some(cf_proto::SlotWait::QuotaThreshold { member }) => quota_wait(member, reader),
        Some(cf_proto::SlotWait::Empty) => format!("It waits in line for {name}."),
    }
}

/// How a task given by role and tier went: to whom, or into whose line; and the tier asked,
/// when it went to the nearest one held. One given by name says only why it waits in line.
fn route_line(task: &TaskView, reader: Reader, now_ms: u64) -> Option<String> {
    let Some(route) = task.routed.as_ref() else {
        return match (&task.assignee, task.state) {
            (Some(name), TaskState::Lined) => Some(waits_in_line_for(task, name, reader, now_ms)),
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
                "It waits for the {slot} slot: {}. It goes to the slot as soon as that pause ends.",
                board_pause_on(member, *until_ms, now_ms)
            ),
Some(cf_proto::SlotWait::Blocked { member }) => format!("It waits for the {slot} slot with {member} blocked. With automatic quota recovery enabled, it may move to the nearest available tier."),
            Some(cf_proto::SlotWait::QuotaThreshold { member }) => quota_wait(member, reader),
            Some(cf_proto::SlotWait::Empty) => format!(
                "It waits for the {slot} slot: no team member holds this slot yet. It goes to the slot's member as soon as one is added."
            ),
            None => match task.needs.as_deref().filter(|needs| !needs.is_empty()) {
                Some(needs) => format!("It waits on {}, then goes to the {slot} slot.", needs.join(", ")),
                None => format!("It waits in line for the {slot} slot."),
            },
        },
        (None, _) => return None,
        (Some(name), TaskState::Lined) => waits_in_line_for(task, name, reader, now_ms),
(Some(name), _) => format!("Given by role and tier to {name}, a {slot}."),
    };
    let went = match route.asked {
        Some(asked) => format!(
            "{went} No {} is {}: it went to the nearest tier held, {}.",
            route.role.word(),
            asked.word(),
            route.tier.word()
        ),
        _ => went,
    };
    // Given before its role was merged: what it was given as, beside the role that takes it now.
    Some(match route.stored_role.filter(|stored| *stored != route.role) {
        Some(stored) => format!("{went} It was given as {}, now part of {}.", stored.word(), route.role.word()),
        None => went,
    })
}

fn outcome_needs_clause(outcomes: &[OutcomeNeed]) -> String {
    match outcomes {
        [] => String::new(),
        [one] => format!("{} finished with outcome {}", one.id, one.outcome.word()),
        many => {
            let first = many[0].outcome;
            if many.iter().all(|need| need.outcome == first) {
                let ids: Vec<String> = many.iter().map(|need| need.id.clone()).collect();
                format!("{} finished with outcome {}", and_list(&ids), first.word())
            } else {
                let labeled: Vec<String> =
                    many.iter().map(|need| format!("{} ({})", need.id, need.outcome.word())).collect();
                format!("{} did not finish as success", and_list(&labeled))
            }
        }
    }
}

/// Why a task before dispatch that needs a cancelled or non-success (`partial`/`blocked`) task
/// cannot start, with what else it needs, in place of the route line that would say it waits on
/// that task (`BCC-04`, `TO-03`); then, where `task show` said who owns it,
/// the next step for the current channel. The person or Chief can edit its needs or cancel it.
/// Other members see who can act.
fn held_needs_lines(task: &TaskView, channel: Channel, reader: Reader) -> String {
    let id = &task.id;
    let cancelled = &task.cancelled_needs;
    let outcomes = &task.outcome_needs;
    let total_held = cancelled.len() + outcomes.len();
    let them = if total_held == 1 { "it" } else { "them" };
    let reason = match (cancelled.is_empty(), outcomes.is_empty()) {
        (false, true) => {
            let were = if cancelled.len() == 1 { "was" } else { "were" };
            format!("{} {were} cancelled", and_list(cancelled))
        }
        (true, false) => outcome_needs_clause(outcomes),
        (false, false) => {
            let were = if cancelled.len() == 1 { "was" } else { "were" };
            format!("{} {were} cancelled and {}", and_list(cancelled), outcome_needs_clause(outcomes))
        }
        (true, true) => return String::new(),
    };
    let mut out = format!("{reason}, and {id} cannot start while it still needs {them}.");
    // Its other needs, whether met or not: a view does not say how each stands.
    let others: Vec<String> = task
        .needs
        .iter()
        .flatten()
        .filter(|need| !cancelled.contains(need) && !outcomes.iter().any(|held| &held.id == *need))
        .cloned()
        .collect();
    if !others.is_empty() {
        let _ = write!(out, " It also needs {}.", and_list(&others));
    }
    out.push('\n');
    let cancel = match channel {
        Channel::Cli => format!("cf4 task cancel {id}"),
        Channel::Mcp => format!("call `task_cancel` with `task_id: \"{id}\"`"),
    };
    if reader.person || reader.role == Some(MemberRole::Chief) {
        let edit = match channel {
            Channel::Cli => {
                let kept = if others.is_empty() { "none".to_owned() } else { others.join(",") };
                format!("cf4 task edit {id} --needs {kept} (name a replacement in --needs too, if one is needed)")
            }
            Channel::Mcp => {
                let kept: Vec<String> = others.iter().map(|need| format!("\"{need}\"")).collect();
                format!(
                    "call `task_edit` with `task_id: \"{id}\"` and `needs: [{}]` (name a replacement in `needs` too, \
                     if one is needed)",
                    kept.join(", ")
                )
            }
        };
        let _ = writeln!(out, "To go on without {them}: {edit}. Or cancel {id}: {cancel}.");
        return out;
    }
    out.push_str("The Chief or the user may edit its needs or cancel it.\n");
    out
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

/// The board as `reader` reads it at `now_ms`, which says each time relative to its day.
fn board_as(view: &BoardView, reader: Reader, now_ms: u64) -> String {
    board_filtered(view, reader, now_ms, None)
}

/// A project as it is named to the person: a thread by its project's name too, unless both are the same.
fn project_said(project: &cf_proto::ProjectView) -> String {
    match &project.workspace {
        Some(workspace) if workspace.name != project.name => format!("{} / {}", workspace.name, project.name),
        _ => project.name.clone(),
    }
}

/// The board as `reader` reads it at `now_ms`, with an optional `task_filter` for explicit
/// empty-filter messaging (`ITCS-02`).
fn board_filtered(view: &BoardView, reader: Reader, now_ms: u64, task_filter: Option<BoardTaskFilter>) -> String {
    let mut out = format!("{} ({})\n", project_said(&view.project), view.project.dir);
    if view.project.archived {
        // Archived, it is restored before it is resumed.
        out.push_str(if reader.person {
            "Archived: its team members are not started until it is restored. Restore it with: cf4 project restore\n"
        } else {
            "Archived: its team members are not started until the user restores it.\n"
        });
    } else if view.project.paused {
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
        // "standard worker": a member that takes tasks with its tier. A seat added under a role
        // since merged says so beside it, never as a role to choose.
        let roles = match member.stored_role.filter(|stored| *stored != member.role) {
            Some(stored) => format!("{} (added as {})", member.role.word(), stored.word()),
            None if member.is_consensus_coordinator && (reader.person || reader.role == Some(MemberRole::Chief)) => {
                CONSENSUS_COORDINATOR_LABEL.to_owned()
            }
            None if reader.person && member.in_consensus => "counsel (in consensus)".to_owned(),
            None => member.role.word().to_owned(),
        };
        let role = match member.tier {
            Some(tier) => format!("{} {roles}", tier.word()),
            None => roles,
        };
        // Each task it holds: a member that takes tasks holds as many as it is given.
        let held: Vec<&TaskView> = view
            .tasks
            .iter()
            .filter(|task| {
                task.assignee.as_deref() == Some(member.name.as_str())
                    && !matches!(
                        task.state,
                        TaskState::Backlog | TaskState::Lined | TaskState::Finished | TaskState::Cancelled
                    )
            })
            .collect();
        let holds = if held.is_empty() || member.role.takes_tasks() {
            String::new()
        } else {
            format!("  holds {}", task_ids(&held))
        };
        let status = member_status(member, &held, reader, now_ms);
        let _ = write!(out, "  {}  {role}", member.name);
        if reader.person {
            let _ = write!(out, "  {}", board_runs_on(member));
        }
        let _ = write!(out, "  {status}{holds}");
        // Whether it may be given work (`QM-15`), said once where it is not available: a free
        // worker's status says it already, a stop is said by its status and a paused project by
        // the board's first line.
        let shown = match member.availability {
            Availability::Stopped | Availability::Paused => None,
            _ => availability_words(&member.availability, now_ms).filter(|words| *words != status),
        };
        if let Some(words) = shown {
            let _ = write!(out, "  {words}");
        }
        if member.unread > 0 {
            let _ = write!(out, "  {} unread", member.unread);
        }
        // Per-task terminal sub-lines unless the member's line already says the only one: not
        // the same status and held text again right beneath a single-task row (`B8`). The host
        // keeps that line of its first terminal's, its oldest task's, also once that one has no
        // pane: a later task's then listed alone is not the one it says, and has its own (`BC-13`).
        let task_terminals: Vec<&cf_proto::TerminalView> =
            member.terminals.iter().filter(|terminal| terminal.task.is_some()).collect();
        let own_lines = match task_terminals.as_slice() {
            [] => false,
            [only] => only.task.as_deref() != first_task(member, &held),
            _ => true,
        };
        // Its terminals' board links (`BC-13`), each said once from its typed entry: a task's
        // terminal with a line of its own on that line; any other (a terminal with no pane, or
        // a member's one) on the member's. `held` then says only what is not the link's.
        let links = member.board_links.as_deref().unwrap_or_default();
        let on_own_line =
            |link: &BoardLinkView| own_lines && task_terminals.iter().any(|terminal| terminal.task == link.task);
        if let Some(why) = first_held(member, &held, reader).0 {
            let _ = write!(out, "  held: {why}");
        }
        for link in links.iter().filter(|link| !on_own_line(link)) {
            let _ = write!(out, "  {}", board_link_words(link, member, reader));
        }
        // Its limit's details (`QM-07`), the person's alone.
        if let Some(words) = member_limit_words(member, reader, now_ms) {
            let _ = write!(out, "  limit: {words}");
        }
        // What the person may do about its block, as the host offers it (`QM-05`..`QM-07`).
        if let Some(actions) = block_actions_words(member, reader) {
            let _ = write!(out, "  ({actions})");
        }
        // A live rate error's Try again is the person's Start: not while its project is paused
        // (`QM-A28`), nor while an end has to be awaited (`BC-13`). A block's is never a Start.
        let rate_task =
            member.limit.as_ref().filter(|limit| limit.kind == LimitKind::Rate).and_then(|l| l.task.as_ref());
        let offered = reader.person && !view.project.paused && !start_waits_for_an_end(links);
        if let Some(task) = rate_task.filter(|_| offered && member.availability == Availability::Available) {
            let _ =
                write!(out, "  (try @{name} again now, resuming {task}: cf4 team start {name})", name = member.name);
        }
        // The host can include a model chosen in the terminal in this note.
        if let Some(note) = member.note.as_ref().filter(|_| reader.person) {
            let _ = write!(out, "  note: {note}");
        }
        // Its harness's, and so the same for each of its terminals: said once.
        let of_a_task = || member.terminals.iter().find_map(|terminal| terminal.launch_warning.as_ref());
        if let Some(warning) = member.launch_warning.as_ref().or_else(of_a_task).filter(|_| reader.person) {
            let _ = write!(out, "  warning: {warning}");
        }
        out.push('\n');
        if own_lines {
            for terminal in &task_terminals {
                let task = terminal.task.as_deref().unwrap_or_default();
                let _ = write!(
                    out,
                    "    {task}'s terminal: {}",
                    terminal_status(member, terminal.running, terminal.status.as_ref(), Some(task), reader)
                );
                let link = board_link_of(member, Some(task));
                if let Some(why) = held_beside_link(terminal.held.as_deref(), link, member, reader) {
                    let _ = write!(out, "  held: {why}");
                }
                if let Some(link) = link {
                    let _ = write!(out, "  {}", board_link_words(link, member, reader));
                }
                out.push('\n');
            }
        }
    }
    out.push_str("Tasks\n");
    if view.tasks.is_empty() {
        let empty = match task_filter {
            Some(BoardTaskFilter::Active) => "  No active tasks match.\n",
            Some(BoardTaskFilter::Waiting) => "  No waiting tasks match.\n",
            None => "  none yet\n",
        };
        out.push_str(empty);
    }
    for task in &view.tasks {
        let _ = writeln!(out, "  {}", task_line(task, &view.members, &view.tasks, reader, now_ms));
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
        let of_a_round = (message.from == BOARD).then(|| consensus_guidance(channel, &message.body)).flatten();
        let next = of_a_round.or_else(|| guidance_for(channel, message.kind, message.task_id.as_deref(), &message.id));
        if let Some(next) = next {
            let _ = write!(out, "\n{next}\n");
        } else if message.from == PERSON && message.kind == MessageKind::Note {
            let _ = write!(out, "\n{}\n", from_the_person(channel));
        }
    } else if message.kind == MessageKind::Question && message.read_at_ms.is_none() {
        // A question to the person is kept unread while it waits for their answer; once read, it
        // was answered, or its task is over or deleted, and an answer is not sent (`T-378`).
        let _ = write!(out, "\nAnswer with: cf4 answer {} \"<your answer>\"\n", message.id);
    }
    out
}

/// What a block of the person's rules is called: the word `cf4 rules` takes for it, and what it
/// is where that word does not say.
fn rules_label(block: RulesBlock) -> String {
    match block {
        RulesBlock::All => "all (every role)".to_owned(),
        RulesBlock::Role(MemberRole::Architect) => "architect (Architect / Advisor)".to_owned(),
        RulesBlock::Role(role) if role.name() != role.word() => format!("{} ({})", role.word(), role.name()),
        RulesBlock::Role(_) | RulesBlock::ConsensusCoordinator => block.word().to_owned(),
    }
}

/// The Architect / Advisor's block.
const ARCHITECT_RULES: RulesBlock = RulesBlock::Role(MemberRole::Architect);

/// `cf4 --json rules show <all|role>`: that block alone, as the host's reply names its parts:
/// `{"block": "<all|role>", "text": "…", "blockMaxBytes": 2500}`, the text empty when none is set.
/// The Architect / Advisor's also names, where present, its read-only backup (`architectArchive`),
/// as the host's reply names it.
pub fn rules_block_json(view: &GlobalRulesView, block: RulesBlock) -> String {
    let mut one = serde_json::json!({
        "block": block.word(),
        "text": block.text_in(&view.rules),
        "blockMaxBytes": view.block_max_bytes,
    });
    if block == ARCHITECT_RULES {
        let whole = serde_json::to_value(view).unwrap_or_default();
        if let Some(value) = whole.get("architectArchive") {
            one["architectArchive"] = value.clone();
        }
    }
    serde_json::to_string_pretty(&one).unwrap_or_default() + "\n"
}

/// Read-only backup of previous Architect / Advisor rules kept outside active rules, when present.
fn architect_rules_notes(view: &GlobalRulesView) -> String {
    let Some(archive) = &view.architect_archive else {
        return String::new();
    };
    if archive.architect.is_empty() && archive.advisor.is_empty() {
        return String::new();
    }
    let mut out = String::from("\nSaved backup of previous Architect / Advisor rules (read-only, inactive):\n");
    if !archive.architect.is_empty() {
        let _ = write!(out, "\narchitect, as it was · {} bytes\n{}\n", archive.architect.len(), archive.architect);
    }
    if !archive.advisor.is_empty() {
        let _ = write!(out, "\nadvisor, as it was · {} bytes\n{}\n", archive.advisor.len(), archive.advisor);
    }
    out
}

/// What the rules of a thread (no `set`), or those of a set, are called, as a sentence begins.
fn rules_name(set: Option<&RuleSetView>) -> String {
    set.map_or_else(|| "Rules".to_owned(), |set| format!("Rules of the set {:?}", set.name))
}

/// How a block that has no text is given some, where the set is not one ConsensFlow offers.
fn how_to_set(set: Option<&RuleSetView>, block: &str) -> String {
    let option = match set {
        None => "--project <slug>".to_owned(),
        Some(set) if set.built_in => return copy_of_set(set),
        Some(set) => format!("--set {:?}", set.name),
    };
    format!("Set them with: cf4 rules {option} set {block} \"<text>\"")
}

/// How the person has a set of their own from `set`.
pub fn copy_of_set(set: &RuleSetView) -> String {
    format!("Make one of your own from it with: cf4 rules create \"<name>\" --from {:?}", set.name)
}

/// `cf4 rules`: whose rules they are and what one block may hold; every block, or `only` one.
pub fn rules(view: &GlobalRulesView, set: Option<&RuleSetView>, only: Option<RulesBlock>) -> String {
    let most = view.block_max_bytes;
    let none = set.map_or_else(|| "No rules set".to_owned(), |set| format!("No rules in the set {:?}", set.name));
    if let Some(block) = only {
        let notes = if block == ARCHITECT_RULES { architect_rules_notes(view) } else { String::new() };
        let text = block.text_in(&view.rules);
        let label = rules_label(block);
        if !text.is_empty() {
            return format!("{} for {label} · {} of {most} bytes\n{text}\n{notes}", rules_name(set), text.len());
        }
        return format!(
            "{none} for {label} (a block holds at most {most} bytes).\n{}\n{notes}",
            how_to_set(set, block.word())
        );
    }
    if view.rules.is_empty() {
        return format!(
            "{none} (a block holds at most {most} bytes).\n{}\n{}",
            how_to_set(set, "<all|role>"),
            architect_rules_notes(view)
        );
    }
    let whose = match set {
        None => "Rules of this thread:".to_owned(),
        Some(set) => format!("The rule set {:?}, which a thread is given a copy of:", set.name),
    };
    format!(
        "{whose} each team member reads the block for all roles and its role's with its role brief (a block holds \
         at most {most} bytes; keep secrets and tokens out).\n{}",
        rules_blocks(view)
    )
}

/// Every block that holds text, with its size, and the Architect / Advisor's backup.
fn rules_blocks(view: &GlobalRulesView) -> String {
    let mut out = String::new();
    let blocks = std::iter::once(RulesBlock::All)
        .chain(view.rules.roles.iter().map(|block| RulesBlock::Role(block.role)))
        .chain([RulesBlock::ConsensusCoordinator]);
    for block in blocks {
        let text = block.text_in(&view.rules);
        if !text.is_empty() {
            let _ = write!(out, "\n{} · {} bytes\n{text}\n", rules_label(block), text.len());
        }
    }
    out + &architect_rules_notes(view)
}

/// What `cf4 rules set|clear <block>` did: the block as the host keeps it now, and what it changes for
/// the members there are.
pub fn rules_set(view: &GlobalRulesView, set: Option<&RuleSetView>, block: RulesBlock, notified: &[String]) -> String {
    let (name, label) = (rules_name(set), rules_label(block));
    let text = block.text_in(&view.rules);
    let done = if text.is_empty() {
        format!("{name} for {label} cleared.")
    } else {
        format!("{name} for {label} set · {} of {} bytes\n{text}", text.len(), view.block_max_bytes)
    };
    let told =
        set.map_or_else(|| told_of_rules(notified), |set| format!("No thread changes with it. {}", how_to_apply(set)));
    format!("{done}\n{told}\n")
}

/// What `cf4 rules apply` did: the thread has a copy of `set`'s rules now, or none.
pub fn rules_applied(set: Option<&RuleSetView>, notified: &[String]) -> String {
    let done = match set {
        Some(set) => format!("The thread has a copy of the rule set {:?} now, in place of the rules it had.", set.name),
        None => "The thread has no rules now.".to_owned(),
    };
    format!("{done}\n{}\n", told_of_rules(notified))
}

/// Who is given a thread's new rules, and when.
fn told_of_rules(notified: &[String]) -> String {
    if notified.is_empty() {
        return "No running Chief or Counsel is affected; each team member reads the rules with its role brief."
            .to_owned();
    }
    format!("Given with their next turn: {}.", notified.join(", "))
}

fn how_to_apply(set: &RuleSetView) -> String {
    format!("Give it to a thread with: cf4 rules --project <slug> apply {:?}", set.name)
}

/// `cf4 rules sets`: each set's name, which every command takes, its id and what it is for.
fn rule_sets(sets: &[RuleSetView]) -> String {
    let mut out = String::from("Rule sets on this host:\n");
    for set in sets {
        let what = set.about.as_deref().unwrap_or("Your own.");
        let _ = writeln!(out, "  {}  [{}]  {what}", set.name, set.id);
    }
    out + "Read one with: cf4 rules --set \"<name>\"\n"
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

/// Launch configuration and pending changes shown only on the person's board.
fn board_runs_on(member: &MemberView) -> String {
    // A member changed while its terminal runs: what is reported is that terminal's, and
    // it runs what it was started on.
    let runs_on = match &member.started_on {
        None => runs_on(member),
        Some(started_on) => {
            let next = runs_on(member);
            let when = if member.restarts_at_rest {
                "as soon as its terminal is at rest, on its own conversation"
            } else if member.role.takes_tasks() {
                "from its next task"
            } else {
                "from its next start"
            };
            format!("{next}, {when}; its terminal runs {started_on}")
        }
    };
    // Pending, whatever asked for it: the change and its target, plus why it waits when known (`SW-02`).
    let pending_to = member.pending_switch.as_ref().map(|p| p.to.as_str()).or(member.switching_to.as_deref());
    let pending_why = member
        .pending_switch
        .as_ref()
        .and_then(|p| p.waiting_on.as_deref())
        .map(str::trim)
        .filter(|why| !why.is_empty());
    match (pending_to, pending_why) {
        (Some(to), Some(why)) => format!("{runs_on}; changes to {to} after this turn ({why})"),
        (Some(to), None) => format!("{runs_on}; changes to {to} after this turn"),
        (None, _) => runs_on,
    }
}

/// What a member runs on: its harness, and its model as its list names it and its effort, where
/// they were picked (`pi (openai/gpt-5.6-luna · low)`).
fn runs_on(member: &cf_proto::MemberView) -> String {
    let model = member.model_name.as_deref().or(member.model.as_deref());
    on_harness(&member.harness, model, member.effort.as_deref())
}

fn on_harness(harness: &str, model: Option<&str>, effort: Option<&str>) -> String {
    match (model, effort) {
        (Some(model), Some(effort)) => format!("{harness} ({model} · {effort})"),
        (Some(model), None) => format!("{harness} ({model})"),
        (None, _) => harness.to_owned(),
    }
}

/// The person's Default Team: a line for each member, its tier, its role and what it runs on.
fn default_team(members: &[cf_proto::board::MemberSpec]) -> String {
    if members.is_empty() {
        return "The Default Team on this host has no members.\n".to_owned();
    }
    let line = |member: &cf_proto::board::MemberSpec| {
        let tier = member.tier.unwrap_or_default().word();
        let on = on_harness(&member.harness, member.model.as_deref(), member.effort.as_deref());
        format!("  {tier} {}: {on}\n", member.role.word())
    };
    format!("Default Team on this host\n{}", members.iter().map(line).collect::<String>())
}

/// The person's Default Counsel: a line for the Consensus Coordinator, and one for each Counsel.
fn default_counsel(config: &cf_proto::DefaultCounsel) -> String {
    if config.coordinator.is_none() && config.counsels.is_empty() {
        return "The Default Counsel on this host has no members.\n".to_owned();
    }
    let mut out = "Default Counsel on this host\n".to_owned();
    if let Some(one) = &config.coordinator {
        let on = on_harness(&one.harness, one.model.as_deref(), one.effort.as_deref());
        let _ = writeln!(out, "  Consensus Coordinator: {on}");
    }
    for one in &config.counsels {
        let on = on_harness(&one.harness, one.model.as_deref(), one.effort.as_deref());
        let group = if one.in_consensus { ", in the Consensus Group" } else { "" };
        let _ = writeln!(out, "  {}: {on}{group}", one.name);
    }
    out
}

pub fn reply(reply: &BoardReply) -> String {
    reply_for(Channel::Cli, reply)
}

fn relink_notice(out: &mut String, slugs: &[String], replacement: &str) {
    if !slugs.is_empty() {
        let _ = writeln!(out, "Ask the Chief to link {replacement} to the affected specs ({}).", slugs.join(", "));
    }
}

/// A call that failed (`crate::CallError::tool_error`), as the command line writes it to stderr:
/// to the person, its words as ever (`cf4: <words>`); to a team member, its code before them
/// (`cf4: [CODE] <words>`); with `--json`, for either, one object
/// `{"error": {"code", "hostCode" (a genuine refusal's), "message"}}`. Its exit code is the
/// caller's, as before.
pub fn call_failed(failed: &crate::catalog::CatalogError, member: bool, json: bool) -> String {
    if json {
        let mut error = serde_json::json!({ "code": failed.code, "message": failed.message });
        if let Some(host_code) = failed.host_code {
            error["hostCode"] = serde_json::json!(host_code);
        }
        return serde_json::to_string_pretty(&serde_json::json!({ "error": error })).unwrap_or_default() + "\n";
    }
    if member {
        format!("cf4: {}\n", failed.display_text())
    } else {
        format!("cf4: {}\n", failed.message)
    }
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
            | BoardCall::TaskEdit { .. }
            | BoardCall::TaskFinish { .. }
            | BoardCall::TaskAccept { .. }
            | BoardCall::TaskRework { .. }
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

/// What an agent at work is told between its tool calls: to read its role brief where its session lost
/// it, and that `count` messages wait. Empty for neither.
pub(crate) fn mid_turn(channel: Channel, count: u32, read_role: bool) -> String {
    let read_first = read_role.then(|| read_role_brief_first(channel).to_owned());
    let said = read_first.into_iter().chain(cf_harness::session_role::mid_turn_text(count.into()));
    said.collect::<Vec<_>>().join("\n\n")
}

/// What stands after a reply's own words where the host said beside it that `waiting` messages
/// wait. None for none.
pub(crate) fn what_waits(waiting: u32) -> Option<String> {
    cf_harness::session_role::mid_turn_text(waiting.into()).map(|said| format!("---\n{said}\n"))
}

/// Apply local display options only to a successful read. Changes keep their two-line summary.
pub(crate) fn reply_with_spec_body(
    channel: Channel,
    caller_role: Option<MemberRole>,
    call: &BoardCall,
    reply: &BoardReply,
    mode: &crate::specs_cmd::SpecBodyMode,
) -> String {
    match (call, reply) {
        (BoardCall::NativeSpecGet { .. }, BoardReply::NativeSpec { spec }) => {
            crate::specs_cmd::render_spec_view_with(spec, mode, channel)
        }
        _ => reply_for_call(channel, caller_role, call, reply),
    }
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
        (BoardCall::MemberSwitch { skip_history, .. }, BoardReply::MemberSwitched { member, start, .. })
            if !member.role.takes_tasks() =>
        {
            switch_reply(member, start.as_ref(), Some(*skip_history), Reader::of(caller_role, channel))
        }
        (BoardCall::MemberSwitchNow { .. }, BoardReply::MemberSwitched { member, start, .. })
            if !member.role.takes_tasks() =>
        {
            switch_reply(member, start.as_ref(), None, Reader::of(caller_role, channel))
        }
        // The person's recovery of a blocked member: what the host's reply shows of it (`QM-05`..`QM-07`).
        (
            BoardCall::MemberRetry { .. }
            | BoardCall::MemberVerifyAccess { .. }
            | BoardCall::MemberRetrySchedule { .. }
            | BoardCall::MemberRetryCancel { .. },
            BoardReply::Member { member },
        ) => retry_reply(call, member, Reader::of(caller_role, channel), now_ms),
        // Told to a task nobody has read yet: it went into its brief, read with the task.
        (BoardCall::Say { .. }, BoardReply::Task { task }) => {
            format!("Added to {}'s brief: its member reads it with the task.\n", task.id)
        }
        // Filtered board view: explicit empty-filter message when no tasks match (`ITCS-02`).
        (BoardCall::Show { tasks }, BoardReply::Board { board: view }) => {
            board_filtered(view, Reader::of(caller_role, channel), now_ms, *tasks)
        }
        // Message log page: supports compact single-line previews, read/unread status tags,
        // and explicit empty-search feedback (`ITCS-02`).
        (BoardCall::LogPage { task_id, find, compact, .. }, BoardReply::LogPage { messages, has_more }) => {
            render_log_page(messages, *has_more, task_id.as_deref(), find.as_deref(), *compact)
        }
        // A Counsel's draft written again: the same one, still waiting (`T-606`).
        (BoardCall::MessageRevise { .. }, BoardReply::Message { message, .. })
            if message.withheld == Some(cf_proto::Withheld::Pending) =>
        {
            format!(
                "{} is revised (revision {}) and still waits for the user's approval before delivery to {}.\n",
                message.id,
                message.revision.unwrap_or_default(),
                message.to
            )
        }
        (call, BoardReply::ConsensusRound { round, amended }) => {
            consensus_cmd::render_round_change(call, round, *amended)
        }
        // A spec changed: what changed and its progress, in two lines.
        (call, BoardReply::NativeSpec { spec }) if !matches!(call, BoardCall::NativeSpecGet { .. }) => {
            crate::specs_cmd::render_spec_change(std::slice::from_ref(call), spec)
        }
        (BoardCall::ProjectRename { workspace: true, .. }, BoardReply::ProjectRenamed { project, was }) => {
            let now = project.workspace.as_ref().map_or(project.name.as_str(), |workspace| workspace.name.as_str());
            if *was == now {
                format!("Project {now} keeps its name.\n")
            } else {
                format!("Project {was} is now {now}.\n")
            }
        }
        _ => render(channel, Reader::of(caller_role, channel), !changes_a_task(call), reply, now_ms),
    };
    // A Counsel's draft, first written or written again: how it is changed while it waits.
    if let (Some(role), BoardCall::Say { .. } | BoardCall::MessageRevise { .. }, BoardReply::Message { message, .. }) =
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
    // After a committed reassignment of a held task to another member, its scope is said in both
    // channels, without claiming its blocked member recovered (`QM-14`, `m-6074`).
    if let (BoardCall::TaskAssign { .. }, BoardReply::Task { task }) = (call, reply) {
        if let Some(refusal) = &task.refusal {
            if let Coverage::Moved { to, .. } = &refusal.coverage {
                let from = refusal.member.as_str();
                if !from.is_empty()
                    && !to.is_empty()
                    && task.assignee.as_deref() == Some(to.as_str())
                    && from != to.as_str()
                {
                    let _ = writeln!(
                        out,
                        "{} moved to @{to}. This move is for {} only: @{from} stays blocked until the user retries \
                         it, and new work goes by role and tier to members that are available.",
                        task.id, task.id
                    );
                }
            }
        }
    }
    if let (Some(role), BoardCall::Ask { .. }, BoardReply::Message { message, .. }) = (caller_role, call, reply) {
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

/// Standing-seat Switch reply (`SW-02` / `SW-04`): reports what actually happened from the host's
/// `SwitchStart` and `PendingSwitchView`, without false readiness or "idle/waiting" promises.
fn switch_reply(
    member: &MemberView,
    start: Option<&SwitchStart>,
    fresh_override: Option<bool>,
    reader: Reader,
) -> String {
    let name = &member.name;
    let on = runs_on(member);
    let pending = member.pending_switch.as_ref();
    let is_fresh = fresh_override.or_else(|| pending.map(|p| p.skip_history));
    let history = if reader.person { "; cf4 history reads the earlier ones" } else { "" };

    let deferred = matches!(start, Some(SwitchStart::Deferred)) || member.switching_to.is_some() || pending.is_some();
    if deferred {
        let to = pending.map(|p| p.to.as_str()).or(member.switching_to.as_deref()).unwrap_or(on.as_str());
        let waiting_on = pending.and_then(|p| p.waiting_on.as_deref()).map(str::trim).filter(|why| !why.is_empty());
        let mut out = if is_fresh == Some(true) {
            format!(
                "{name} is switched to {to} once its turn ends: its terminal is then closed, and a new \
                 session starts there with no hand-over."
            )
        } else {
            format!(
                "{name} is switched to {to} once its turn ends: its terminal is then closed, and a new \
                 conversation is started there and handed what is open."
            )
        };
        if let Some(why) = waiting_on {
            let _ = write!(out, " Waiting on: {why}.");
        }
        if reader.person {
            let _ = write!(out, " To switch now, cutting the turn off: cf4 team switch {name} --now.");
        }
        out.push('\n');
        return out;
    }

    match start {
        Some(SwitchStart::HandoverQueued) => {
            format!("{name} is switched to {on}: hand-over queued, new terminal starting{history}.\n")
        }
        Some(SwitchStart::Spawned) => match is_fresh {
            Some(true) => format!("{name} is switched to {on}: new terminal started with no hand-over{history}.\n"),
            Some(false) => {
                format!("{name} is switched to {on}: new terminal started, handed what is open{history}.\n")
            }
            None => format!("{name} is switched to {on}: new terminal started{history}.\n"),
        },
        Some(SwitchStart::NotStarted { why }) => {
            let mode = if is_fresh == Some(true) { " (no hand-over)" } else { "" };
            let why = why.trim().trim_end_matches('.');
            format!("{name} is switched to {on}{mode}, but the new terminal was not started ({why}){history}.\n")
        }
        Some(SwitchStart::StartFailed { why }) => {
            let mode = if is_fresh == Some(true) { " (no hand-over)" } else { "" };
            let why = why.trim().trim_end_matches('.');
            let recover =
                if reader.person { format!(" Start it again with: cf4 team start {name}.") } else { String::new() };
            format!("{name} is switched to {on}{mode}, but starting the new terminal failed: {why}.{recover}\n")
        }
        Some(SwitchStart::Deferred) => unreachable!("handled above"),
        None => {
            if is_fresh == Some(true) {
                format!("{name} is switched to {on}: a new session with no hand-over{history}.\n")
            } else {
                format!("{name} is switched to {on}: a new conversation, handed what is open{history}.\n")
            }
        }
    }
}

/// What the person's Try again, access check, Schedule retry or cancel did, from the member as the
/// host replied (`QM-05`..`QM-07`): still blocked until an attempt succeeds, with its attempt
/// under way or its next retry as the reply shows them, and its new key. Never a recovery.
fn retry_reply(call: &BoardCall, member: &MemberView, reader: Reader, now_ms: u64) -> String {
    let name = &member.name;
    let Availability::Blocked { key, retry_at_ms, retrying, .. } = &member.availability else {
        return match availability_words(&member.availability, now_ms) {
            None => format!("{name} is not blocked.\n"),
            Some(words) => format!("{name} is not blocked ({words}).\n"),
        };
    };
    let mut out = match (call, retrying, retry_at_ms) {
        (BoardCall::MemberRetry { .. } | BoardCall::MemberVerifyAccess { .. }, true, _) => {
            format!("{name}: one attempt is under way. It stays blocked until that attempt succeeds.")
        }
        (BoardCall::MemberRetrySchedule { .. }, _, Some(at)) => {
            format!("{name}: its one retry is scheduled for {}. It stays blocked until then.", clock_words(*at, now_ms))
        }
        (BoardCall::MemberRetryCancel { .. }, _, None) => format!("{name}: no retry is scheduled. It stays blocked."),
        _ => match availability_words(&member.availability, now_ms) {
            Some(words) => format!("{name} is {words}."),
            None => format!("{name} is blocked."),
        },
    };
    if reader.person {
        let _ = write!(out, " Its key is now --incident {} --version {}.", key.incident, key.version);
    }
    out.push('\n');
    out
}

fn message_status_word(message: &MessageView) -> &'static str {
    match message.withheld {
        Some(cf_proto::Withheld::Pending) => "pending approval",
        Some(cf_proto::Withheld::Declined) => "declined",
        Some(cf_proto::Withheld::Replaced) => "replaced",
        None if message.read_at_ms.is_some() => "read",
        None if message.unreached => "unread (unreached)",
        None => "unread",
    }
}

fn log_empty_message(task_id: Option<&str>, find: Option<&str>) -> String {
    let mut filters = Vec::new();
    if let Some(task) = task_id.map(str::trim).filter(|s| !s.is_empty()) {
        filters.push(format!("task {task}"));
    }
    if let Some(words) = find.map(str::trim).filter(|s| !s.is_empty()) {
        filters.push(format!("find \"{words}\""));
    }
    if filters.is_empty() {
        "Nothing was written here yet.\n".to_owned()
    } else {
        format!("No messages matched {}.\n", filters.join(", "))
    }
}

fn log_text(messages: &[MessageView]) -> String {
    messages.iter().fold(String::new(), |mut out, m| {
        let _ = write!(out, "{} · {} from {} to {}", m.id, kind_word(m.kind), m.from, m.to);
        if let Some(task) = &m.task_id {
            let _ = write!(out, " · {task}");
        }
        let _ = write!(out, " · {}\n{}\n---\n", message_status_word(m), m.body);
        out
    })
}

fn log_text_compact(messages: &[MessageView]) -> String {
    messages.iter().fold(String::new(), |mut out, m| {
        let _ = write!(out, "{} · {} · {} -> {}", m.id, kind_word(m.kind), m.from, m.to);
        if let Some(task) = &m.task_id {
            let _ = write!(out, " · {task}");
        }
        let _ = writeln!(out, " · {}: {}", message_status_word(m), m.body);
        out
    })
}

fn render_log_page(
    messages: &[MessageView],
    has_more: bool,
    task_id: Option<&str>,
    find: Option<&str>,
    compact: bool,
) -> String {
    if messages.is_empty() {
        return log_empty_message(task_id, find);
    }
    let mut out = if compact { log_text_compact(messages) } else { log_text(messages) };
    if has_more {
        match messages.first() {
            Some(oldest) => {
                let _ = writeln!(out, "Older messages remain before {}.", oldest.id);
            }
            None => out.push_str("Older messages remain before these.\n"),
        }
    }
    out
}

fn render(channel: Channel, reader: Reader, task_in_full: bool, reply: &BoardReply, now_ms: u64) -> String {
    match reply {
        BoardReply::Heard => String::new(),
        BoardReply::TeamNews { news, .. } => news.clone().unwrap_or_default(),
        BoardReply::MidTurn { count, read_role } => mid_turn(channel, *count, *read_role),
        BoardReply::ForYou { messages } if messages.is_empty() => "Nothing was written to you here.\n".to_owned(),
        BoardReply::ForYou { messages } => {
            messages.iter().map(|m| message_for(channel, m)).collect::<Vec<_>>().join("\n---\n")
        }
        BoardReply::LogPage { messages, has_more } => render_log_page(messages, *has_more, None, None, false),
        BoardReply::Projects { projects } if projects.is_empty() => {
            "No projects yet. Add the folder you are in with: cf4 project add --harness <harness>\n".to_owned()
        }
        // The short name first: it is what `--project` takes. Where projects share a folder, the
        // folder names none of them, and the list says so once.
        BoardReply::Projects { projects } => {
            let mut out = projects.iter().fold(String::new(), |mut out, p| {
                let _ = write!(out, "{}  {}  {}", p.slug, project_said(p), p.dir);
                if let Some(description) = &p.description {
                    let _ = write!(out, "  {description}");
                }
                if let Some(source) = &p.forked_from {
                    let _ = write!(out, "  [forked from {source}]");
                }
                if p.archived {
                    out.push_str("  [archived]");
                }
                out.push('\n');
                out
            });
            let mut dirs = std::collections::HashSet::new();
            if !projects.iter().all(|p| dirs.insert(p.dir.as_str())) {
                out.push_str("Projects that share a folder are told apart by short name: pass --project <slug>.\n");
            }
            out
        }
        BoardReply::Project { project } => {
            format!("Project {} ({}) is at {}.\n", project_said(project), project.slug, project.dir)
        }
        BoardReply::ProjectRenamed { project, was } if *was == project.name => {
            format!("Thread {} keeps its name.\n", project_said(project))
        }
        BoardReply::ProjectRenamed { project, was } => match &project.workspace {
            Some(workspace) => format!(
                "Thread {was} is now {}. Its short name for cf4 stays {}, and project {} keeps its name.\n",
                project.name, project.slug, workspace.name
            ),
            None => format!("Thread {was} is now {}. Its short name for cf4 stays {}.\n", project.name, project.slug),
        },
        BoardReply::ProjectDescribed { project } => match &project.description {
            Some(_) => format!("The description of {} is saved.\n", project_said(project)),
            None => format!("{} has no description.\n", project_said(project)),
        },
        BoardReply::ProjectRemoved { project, ended, all_ended } => {
            let mut out = format!(
                "Removed {} ({}) from ConsensFlow. Its folder at {} was not touched.\n",
                project_said(project),
                project.slug,
                project.dir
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
                None => format!("Project {} ({}) is started at {}\n", project_said(project), project.slug, project.dir),
                Some(why) => format!(
                    "Project {} ({}) is added at {}, and its Chief could not be started: {why}\n",
                    project_said(project),
                    project.slug,
                    project.dir
                ),
            };
            for member in not_started {
                let _ = writeln!(out, "{} could not be started: {}", member.member, member.why);
            }
            out
        }
        BoardReply::QuotaRetries { requested: 0 } => {
            "Retry all: no blocked member here may be tried now; nothing was started.\n".to_owned()
        }
        BoardReply::QuotaRetries { requested: 1 } => {
            "Retry all: one attempt started. Its member stays blocked until that attempt succeeds.\n".to_owned()
        }
        BoardReply::QuotaRetries { requested } => format!(
            "Retry all: {requested} attempts started. Each member stays blocked until its own attempt succeeds.\n"
        ),
        BoardReply::ProjectResumed { project, started, not_started } => {
            let mut out = match started.as_slice() {
                [] => format!("{} is resumed. No team member had anything to be started for.\n", project_said(project)),
                members => format!("{} is resumed. Started: {}.\n", project_said(project), members.join(", ")),
            };
            for member in not_started {
                let _ = writeln!(out, "{} was not started: {}", member.member, member.why);
            }
            out
        }
        BoardReply::ProjectClosed { project, ended, all_ended } => {
            let mut out = match ended.as_slice() {
                [] => format!("{} is closed. No terminal was running.", project_said(project)),
                members => {
                    format!("{} is closed. Its terminals are ended: {}.", project_said(project), members.join(", "))
                }
            };
            if !all_ended {
                out.push_str(" Something one of them started may still be running.");
            }
            out.push_str(if project.archived {
                " It is archived: restore it with: cf4 project restore\n"
            } else {
                " Resume it with: cf4 project resume\n"
            });
            out
        }
        BoardReply::ProjectArchived { project } => format!(
            "{} is archived: kept whole, and none of its terminals is started until it is restored. Restore it \
             with: cf4 project restore\n",
            project_said(project)
        ),
        BoardReply::ProjectRestored { project } if project.paused => format!(
            "{} is restored, and stays closed: none of its terminals was started. Resume it with: cf4 project \
             resume\n",
            project_said(project)
        ),
        BoardReply::ProjectRestored { project } => format!("{} is not archived.\n", project_said(project)),
        BoardReply::Harnesses { harnesses } => harnesses.iter().fold(String::new(), |mut out, h| {
            let _ = writeln!(out, "{}  {}", h.id, if h.installed { "installed" } else { "not found" });
            out
        }),
        BoardReply::Models { harness, listing, .. } => models(harness, listing),
        BoardReply::Member { member } => format!("Team member {} ({}) is on the board.\n", member.name, member.harness),
        BoardReply::MemberRemoved { name } => format!("{name} is taken off the team.\n"),
        BoardReply::History { text, .. } => text.clone(),
        BoardReply::MemberSwitched { member, start } => switch_reply(member, start.as_ref(), None, reader),
        // A change that needs a new conversation (another model on Grok Build) waits as a Switch.
        BoardReply::MemberChanged { member } if member.switching_to.is_some() => {
            switch_reply(member, None, None, reader)
        }
        BoardReply::MemberChanged { member } => {
            let on = runs_on(member);
            if member.restarts_at_rest {
                format!(
                    "{} runs on {on}: its terminal is started again on its own conversation as soon as it is at \
                     rest (between turns, nothing being told to it, nobody typing in it).\n",
                    member.name
                )
            } else if !member.role.takes_tasks() {
                let still = if member.running { " The terminal it has now goes on as it was started." } else { "" };
                format!("{} runs on {on} from its next start.{still}\n", member.name)
            } else if matches!(member.availability, Availability::Blocked { .. }) {
                format!("{} runs on {on} from now, its held work included, except a turn under way.\n", member.name)
            } else {
                format!(
                    "{} runs on {on} from its next task. One it has begun goes on as it was started.\n",
                    member.name
                )
            }
        }
        // An end of its is still awaited, whatever this Stop found to end: what to do is its
        // link's to say, and not a Start by itself.
        BoardReply::MemberStopped { member, all_ended }
            if start_waits_for_an_end(member.board_links.as_deref().unwrap_or_default()) =>
        {
            let mut out = format!("{} is stopped.\n", member.name);
            if !all_ended {
                out.push_str(NOT_ALL_SEEN_GONE);
            }
            for link in member.board_links.iter().flatten() {
                if start_waits_for_an_end(std::slice::from_ref(link)) {
                    let _ = writeln!(out, "  {}", board_link_words(link, member, reader));
                }
            }
            out
        }
        BoardReply::MemberStopped { member, all_ended: true } => format!(
            "{name} is stopped: its terminal is ended, and it is not started again until you \
             run: cf4 team start {name}\n",
            name = member.name
        ),
        BoardReply::MemberStopped { member, .. } => format!(
            "{name} is stopped, and is not started again until you run: cf4 team start {name}\n{NOT_ALL_SEEN_GONE}",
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
            let mut out = task_line(task, &[], &[], reader, now_ms);
            out.push('\n');
            if let Some(prev) = &task.continue_from {
                let _ = writeln!(out, "Continues: {prev}");
            }
            if let Some(needs) = &task.needs {
                if !needs.is_empty() {
                    let _ = writeln!(out, "Needs: {}", needs.join(", "));
                }
            }
            if !task.checks.is_empty() {
                let _ = writeln!(out, "Checks: {}", task.checks.join(", "));
            }
            if task.blind {
                let _ = writeln!(out, "Blind: yes (CF4 host/board/memory isolated)");
            }
            let before_dispatch = matches!(task.state, TaskState::Backlog | TaskState::Lined);
            if before_dispatch && (!task.cancelled_needs.is_empty() || !task.outcome_needs.is_empty()) {
                out.push_str(&held_needs_lines(task, channel, reader));
            } else if let Some(route) = route_line(task, reader, now_ms) {
                let _ = writeln!(out, "{route}");
            }
            // A task held or blocked after a refusal may be given to another member (`QM-14`).
            let held = task.refusal.as_ref().filter(|refusal| {
                matches!(refusal.coverage, Coverage::Held { .. } | Coverage::Blocked { .. })
                    && task.assignee.as_deref() == Some(refusal.member.as_str())
            });
            if held.is_some() && reader.person {
                let _ = writeln!(
                    out,
                    "Give {id} to another member with: cf4 task assign {id} [<member>] (by its route, or --role and --tier, when no member is named)",
                    id = task.id
                );
            }
            if task_in_full && !task.brief.is_empty() {
                let _ = writeln!(out, "{}", task.brief);
            }
            if let Some(outcome) = task.outcome.filter(|_| task_in_full) {
                let _ = writeln!(out, "Outcome: {}", outcome.word());
            }
            if let Some(result) = task.result.as_ref().filter(|_| task_in_full) {
                let _ = writeln!(out, "Result: {result}");
            }
            out
        }
        BoardReply::TaskCancelled { task } => format!("{} is cancelled.\n", task.id),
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
        BoardReply::Message { message, queued_while_working } => {
            let out = match message.withheld {
                Some(cf_proto::Withheld::Pending) => {
                    format!("{} is queued for the user's approval before delivery to {}.\n", message.id, message.to)
                }
                Some(cf_proto::Withheld::Declined) => {
                    format!("{} to {} is declined (not delivered).\n", message.id, message.to)
                }
                None if *queued_while_working => format!(
                    "{} is sent to {} (queued while working — delivered when its current turn ends or before finish).\n",
                    message.id, message.to
                ),
                _ => format!("{} is sent to {}.\n", message.id, message.to),
            };
            out
        }
        BoardReply::Inbox { messages, brief, standing, more, again } => {
            // A member is brought one message a turn, or the team's notes about one task with
            // that task's result, together (each with its own next step, the result's last):
            // what waits is said, so that it ends its turn to be brought the next, and does
            // not read on for it.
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
                // Notes about one task, with its result, brought together (`T-415`).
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
            // Said ahead of them, so that a member does not act on a note a later one changes.
            // The person's own inbox brings all that waits, about anything.
            if messages.len() > 1 && messages.iter().all(|message| message.to != PERSON) {
                let _ = write!(
                    out,
                    "{} messages came together. Read all of them before acting. Where they differ, the latest \
                     takes precedence.\n---\n",
                    messages.len()
                );
            }
            out + &read
        }
        // The work is in the project's folder, where its worker did it: accepting its
        // result changes nothing there, and that is said.
        BoardReply::Accept { task } => match task.outcome {
            Some(outcome) if outcome != TaskOutcome::Success => format!(
                "{} is accepted: it is finished ({}). Nothing in the project's folder was changed by accepting it.\n",
                task.id,
                outcome.word()
            ),
            _ => format!(
                "{} is accepted: it is finished. Nothing in the project's folder was changed by accepting it.\n",
                task.id
            ),
        },
        BoardReply::RoleBrief { brief, .. } => format!("{}\n", brief.trim_end()),
        // `cf4 rules` says whose they are, and who was told ([`rules`], [`rules_set`]).
        BoardReply::ThreadRules { settings, .. } => rules_blocks(settings),
        BoardReply::RuleSets { sets, .. } => rule_sets(sets),
        BoardReply::RuleSetSaved { set, .. } => {
            format!("The rule set {:?} is saved. {}\n", set.name, how_to_apply(set))
        }
        BoardReply::RuleSetDeleted { .. } => {
            "The rule set is deleted. A thread that was given a copy of it keeps its rules.\n".to_owned()
        }
        BoardReply::DefaultTeam { members: None, .. } => "No Default Team is saved on this host.\n".to_owned(),
        BoardReply::DefaultTeam { members: Some(members), .. } => default_team(members),
        BoardReply::DefaultTeamSaved { members, updated_projects, .. } => {
            let mut out = default_team(members);
            if !updated_projects.is_empty() {
                let _ = writeln!(out, "Teams changed to it: {}.", updated_projects.join(", "));
            }
            out
        }
        BoardReply::DefaultCounsel { config: None } => "No Default Counsel is saved on this host.\n".to_owned(),
        BoardReply::DefaultCounsel { config: Some(config) } => default_counsel(config),
        BoardReply::Routines { routines } => routines_cmd::render_routines(routines),
        // No command but a draft brings one routine back.
        BoardReply::Routine { routine } => routines_cmd::render_draft(routine),
        // Turned on, run, deleted and looked into in the app: no command asks for these.
        BoardReply::RoutineRuns { .. } | BoardReply::RoutinePreview { .. } | BoardReply::RoutineRemoved { .. } => {
            String::new()
        }
        BoardReply::ConsensusRounds { rounds } => consensus_cmd::render_rounds(rounds),
        BoardReply::ConsensusSearch { rounds, total_matches, has_more } => {
            consensus_cmd::render_found(rounds, *total_matches, *has_more)
        }
        BoardReply::ConsensusRound { round, .. } => consensus_cmd::render_round(round),
        BoardReply::Members { members } => {
            members.iter().map(|member| format!("{} runs on {}.\n", member.name, runs_on(member))).collect()
        }
        BoardReply::SpecsTree { tree } => {
            if !tree.exists {
                return format!("Specs folder `{}` does not exist yet.\n", tree.folder);
            }
            let mut out = format!("{}/ ({})\n", tree.folder, if tree.effective.on { "on" } else { "off" });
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
        BoardReply::MemorySaved { saved } => {
            let mut out = format!("Saved {} ({} · {}", saved.handle, saved.kind.word(), saved.topic.word());
            if let Some(task) = &saved.source_task_id {
                let _ = write!(out, " · {task}");
            }
            if let Some(prev) = &saved.supersedes {
                let _ = write!(out, " · supersedes {prev}");
            }
            out.push_str(").\n");
            relink_notice(&mut out, &saved.detached_specs, &saved.handle);
            out
        }
        BoardReply::MemoryWithdrawn { withdrawn } => {
            let mut out = format!(
                "Withdrew {} (at {} by {} ({})).\n",
                withdrawn.handle,
                cf_engine::history::utc_seconds(withdrawn.withdrawn_at_ms),
                withdrawn.withdrawn_by_name,
                withdrawn.withdrawn_by_role,
            );
            relink_notice(&mut out, &withdrawn.detached_specs, "a replacement");
            out
        }
        BoardReply::MemorySearch { hits, total_matched, truncated } => {
            if hits.is_empty() {
                return "No matching project memory.\n".to_owned();
            }
            let mut out = String::new();
            for hit in hits {
                let r = &hit.record;
                let scope_label = match r.scope {
                    cf_proto::MemoryScope::Project => "project".to_owned(),
                    cf_proto::MemoryScope::Task => match &r.source_task_id {
                        Some(tid) if r.source_cancelled => format!("{tid} (cancelled)"),
                        Some(tid) => tid.clone(),
                        None if r.source_cancelled => "detached (cancelled task removed)".to_owned(),
                        None if r.source_removed => "detached (removed)".to_owned(),
                        None => "detached".to_owned(),
                    },
                };
                let thread = r.origin_thread.as_ref().map(|name| format!(" · thread: {name}")).unwrap_or_default();
                let _ = writeln!(
                    out,
                    "{}  {} · {}  by {} ({})  scope: {scope_label}{thread}",
                    r.handle,
                    r.kind.word(),
                    r.topic.word(),
                    r.author,
                    r.author_role,
                );
                let _ = writeln!(
                    out,
                    "  saved: {} · origin: {} · limitation: {}",
                    cf_engine::history::utc_seconds(r.created_at_ms),
                    r.origin.word(),
                    r.limitation.word(),
                );
                let mut status_parts = Vec::new();
                if let Some(outcome) = r.task_outcome {
                    status_parts.push(format!("outcome: {}", outcome.word()));
                }
                if let Some(verdict) = r.verdict {
                    status_parts.push(format!("verdict: {}", verdict.word()));
                }
                if let Some(prev) = &r.supersedes {
                    status_parts.push(format!("supersedes: {prev}"));
                }
                if let Some(next) = &r.superseded_by {
                    match (r.superseded_by_author.as_deref(), r.superseded_by_role.as_deref()) {
                        (Some(author), Some(role)) => {
                            status_parts.push(format!("superseded by: {next} ({author}, {role})"))
                        }
                        (Some(author), None) => status_parts.push(format!("superseded by: {next} ({author})")),
                        _ => status_parts.push(format!("superseded by: {next}")),
                    }
                }
                if let Some(at_ms) = r.withdrawn_at_ms {
                    let at = cf_engine::history::utc_seconds(at_ms);
                    match (r.withdrawn_by_name.as_deref(), r.withdrawn_by_role.as_deref()) {
                        (Some(name), Some(role)) => status_parts.push(format!("withdrawn: {at} by {name} ({role})")),
                        (Some(name), None) => status_parts.push(format!("withdrawn: {at} by {name}")),
                        _ => status_parts.push(format!("withdrawn: {at}")),
                    }
                }
                if !status_parts.is_empty() {
                    let _ = writeln!(out, "  {}", status_parts.join(" · "));
                }
                if !hit.matched_terms.is_empty() {
                    let _ = writeln!(out, "  matched: {}", hit.matched_terms.join(", "));
                }
                if let Some(summary) = &r.summary {
                    let _ = writeln!(out, "  {summary}");
                }
            }
            if *truncated {
                let max = cf_proto::MEMORY_SEARCH_MAX_LIMIT;
                let _ = write!(out, "Showing {} of {total_matched} matching entries", hits.len());
                if hits.len() >= max as usize {
                    let filters = match channel {
                        Channel::Cli => "--kind, --topic, --task, or more specific search terms",
                        Channel::Mcp => "kind, topic, task_id, or a more specific query",
                    };
                    let _ = writeln!(out, ". Narrow the search with {filters}.");
                } else {
                    let limit = match channel {
                        Channel::Cli => "--limit",
                        Channel::Mcp => "limit",
                    };
                    let _ = writeln!(out, " (pass {limit} up to {max} to see more).");
                }
            }
            out
        }
        BoardReply::BrowserAction { result } => crate::browser_cmd::render_browser_action(result),
        BoardReply::BrowserDiagnostic { result } => crate::browser_cmd::render_browser_diagnostic(result),
        BoardReply::DesktopRun { result } => crate::desktop_cmd::render_desktop_reply(result),
        BoardReply::DesktopStatus { snapshot, availability } => {
            crate::desktop_cmd::render_desktop_status(channel, snapshot, availability.as_ref())
        }
        BoardReply::DesktopDone { snapshot } => crate::desktop_cmd::render_desktop_lease("Desktop released", snapshot),
        BoardReply::NativeSpecs { specs } => crate::specs_cmd::render_specs_list(specs),
        BoardReply::NativeSpec { spec } => {
            crate::specs_cmd::render_spec_view_with(spec, &crate::specs_cmd::SpecBodyMode::Compact, channel)
        }
        BoardReply::NativeSpecExport { bundle } => crate::specs_cmd::render_spec_export(bundle),
    }
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
