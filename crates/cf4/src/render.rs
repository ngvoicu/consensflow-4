//! A reply from the board as plain text, for a person or an agent to read.

use std::fmt::Write as _;

use cf_base::time::{Clock as _, SystemClock};
use cf_engine::text::{
    and_list, board_link_action, board_link_reason, board_link_state, from_the_person, global_rules_changed_body,
    guidance_for, held_backup_clause, held_task_actions, older_board_link_reason, reread_role_brief,
    start_waits_for_an_end, Channel,
};
use cf_proto::board::{BackupHold, HeldWhy, BOARD, PERSON};
use cf_proto::{
    BoardCall, BoardLinkState, BoardLinkView, BoardReply, BoardTaskFilter, BoardView, Coverage, GlobalRulesView,
    HeldRetry, LimitKind, LimitView, MemberRole, MemberView, MessageKind, MessageView, MoveOutcome, MoveView, NextTry,
    Off, OutcomeNeed, ProgramState, RouteView, SwitchStart, TaskOutcome, TaskRefusalView, TaskState, TaskView,
};

use crate::args::RulesBlock;

/// Who reads a reply, for the hints it carries: only the person reads how to see a screen
/// (`cf4 screen <member>`); any agent reads neither screen hint.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Reader {
    /// The person, who starts, resumes and adds team members.
    person: bool,
    /// Whether this reader may see provider/harness diagnostics (`Person` and `Counsel`,
    /// via `cf_engine::reads_diagnostics`).
    diagnostics: bool,
    /// Whether this reader may be shown how to read a screen.
    screen: bool,
    /// The team member's role; none for the person.
    role: Option<MemberRole>,
    /// Channel (`Channel::Cli` or `Channel::Mcp`) for channel-aware action hints.
    channel: Channel,
}

impl Reader {
    #[cfg(test)]
    const PERSON: Self = Self { person: true, diagnostics: true, screen: true, role: None, channel: Channel::Cli };

    fn of(caller_role: Option<MemberRole>, channel: Channel) -> Self {
        let diagnostics = cf_engine::reads_diagnostics(caller_role);
        match caller_role {
            None => Self { person: true, diagnostics, screen: true, role: None, channel },
            Some(role) => Self { person: false, diagnostics, screen: false, role: Some(role), channel },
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
        // 3. its limit, or an older host's hold -> in the board's words for it (`QM-10`)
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
                osc_status_words(status)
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
        if let Some(words) = member_limit_words(member, reader, now_ms) {
            return words;
        }
        return "available".to_owned();
    }
    terminal_status(member, member.running, member.status.as_ref(), None, reader)
}

fn task_ids(tasks: &[&TaskView]) -> String {
    tasks.iter().map(|task| task.id.as_str()).collect::<Vec<_>>().join(", ")
}

// The board's words for a limit (`QM-10`): one formatter, [`limit_words`], for every surface
// that says one (the board's member, terminal and task lines, `task show`, and the replies to
// `team use-backup` and `task assign`), on the command line and over MCP alike. Each part is
// worded from the host's facts alone, as the host sent them: nothing is worked out from another
// member's or task's view, no provider text is passed on, and nothing ticks.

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

/// A member as the board names it in a limit's words: `@w1`, or, where the host has its name no
/// more (a member taken off the team), as that.
fn at_member(name: &str) -> String {
    if name.is_empty() {
        "a member no longer on the team".to_owned()
    } else {
        format!("@{name}")
    }
}

/// Who asked for a move, as `reader` reads it: the person is "you" to the person alone.
fn mover_words(by: &str, reader: Reader) -> String {
    match by {
        PERSON if reader.person => "you".to_owned(),
        PERSON => "the user".to_owned(),
        by => at_member(by),
    }
}

/// Why a refused task stays with its member, one phrase for each [`HeldWhy`]. A backup's own hold
/// by its kind alone; whose backup it is, is not worked out here.
fn held_why_words(why: &HeldWhy) -> String {
    match why {
        HeldWhy::NoBackup => "no backup".to_owned(),
        HeldWhy::BackupLeft => "backup left".to_owned(),
        HeldWhy::BackupStopped => "backup stopped".to_owned(),
        HeldWhy::BackupBusy { task } => format!("backup busy with {task}"),
        HeldWhy::BackupHeld { hold } => format!(
            "backup held: {}",
            match hold {
                BackupHold::Model => "model unavailable",
                BackupHold::Errors => "repeated errors",
                BackupHold::Other => "on hold",
            }
        ),
        HeldWhy::AlreadyMoved => "already moved once".to_owned(),
        HeldWhy::AlreadySwapped => "already swapped".to_owned(),
        HeldWhy::MoveNotCommitted { to } => format!("move to {} not completed", at_member(to)),
    }
}

/// What the host did with a refused attempt of `task`'s (none: a standing seat's own), one phrase
/// for each [`Coverage`], as the host recorded it.
fn coverage_words(coverage: &Coverage, task: Option<&str>, reader: Reader) -> String {
    let what = task.unwrap_or("its work");
    match coverage {
        Coverage::Moved { to, by: None } => format!("{what} now with {} (backup)", at_member(to)),
        Coverage::Moved { to, by: Some(by) } => {
            format!("{what} moved to {} by {}", at_member(to), mover_words(by, reader))
        }
        Coverage::Moving { to } => format!("Moving {what} to {}", at_member(to)),
        Coverage::Blocked { to } => {
            format!("Move of {what} to {} blocked: its terminal did not confirm its stop", at_member(to))
        }
        Coverage::Held { why: HeldWhy::AlreadySwapped } if task.is_none() => "Blocked · both routes tried".to_owned(),
        Coverage::Held { why } => format!("{what} on hold · {}", held_why_words(why)),
        Coverage::Swapped { runs_on } => {
            format!("Seat now runs its backup's model; the refused runs are on {}", at_member(runs_on))
        }
    }
}

/// What a member's slot does with its next new task, as the host's slot rule says it: one phrase
/// for each [`NextTry`], none for one that takes nothing now, and never a time.
fn next_words(next: &NextTry, member: &str) -> Option<String> {
    match next {
        NextTry::TriesFirst => Some(format!("Its next new task tries {} first.", at_member(member))),
        NextTry::AfterTask { task, on } => Some(format!("Takes new tasks once {} finishes {task}", at_member(on))),
        NextTry::AfterHeld { task } => Some(format!("New tasks wait until {task} is reassigned, resumed or cancelled")),
        NextTry::NotRunning => None,
    }
}

/// `member`'s limit in the board's words (`QM-10`): its heading; for `usage` and `credit`, when
/// its own attempt was refused and what its provider said of a reset; for a pause, when the board
/// pause ends; then what the host did with the attempt, and what its next new task does. A `rate`
/// limit is its heading and task alone, with no coverage, reset or pause (`QM-A07`).
fn limit_words(limit: &LimitView, member: &str, reader: Reader, now_ms: u64) -> String {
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
    if let Some(coverage) = limit.coverage.as_ref().filter(|_| limit.kind != LimitKind::Rate) {
        let _ = write!(words, " / {}", coverage_words(coverage, limit.task.as_deref(), reader));
    }
    if let Some(next) = next_words(&limit.next, member) {
        let _ = write!(words, " / {next}");
    }
    words
}

/// An older host's hold, from `cooldown_reason` and `cooldown_until_ms` alone (`QM-A26`), read only
/// where no `limit` came with the member. It is worded by the kind of hold its reason names, in the
/// board's fixed words, never by the reason itself, and claims no refusal of the member's own: such
/// a hold may have come from another member's refusal. No retry and no next words.
fn legacy_hold_words(reason: &str, until_ms: Option<u64>, now_ms: u64) -> String {
    let heading = match reason {
        "model unavailable or moved" | "its model is unavailable or has been moved" => "Model unavailable",
        "repeated harness errors" => "Paused after errors",
        _ => "On hold",
    };
    match until_ms {
        Some(until) => format!("{heading} · Board pause ends {}", clock_words(until, now_ms)),
        None => heading.to_owned(),
    }
}

/// What a member's own line says of its limit: its `limit` in [`limit_words`], else an older
/// host's hold in [`legacy_hold_words`], else nothing. Never both.
fn member_limit_words(member: &MemberView, reader: Reader, now_ms: u64) -> Option<String> {
    match &member.limit {
        Some(limit) => Some(limit_words(limit, &member.name, reader, now_ms)),
        None => {
            member.cooldown_reason.as_deref().map(|reason| legacy_hold_words(reason, member.cooldown_until_ms, now_ms))
        }
    }
}

/// The person's Start for a limit, where it is offered (`QM-10`, Words, Action): while a task is
/// held or a standing seat's attempt is (its coverage `Held`), or on a live rate error with its
/// task. Named with the task it resumes; never for a move, a block or a pause. The board offers
/// it only while its project runs (`QM-A28`).
fn try_again_words(limit: &LimitView, member: &str) -> Option<String> {
    let offered = match &limit.coverage {
        Some(Coverage::Held { .. }) => true,
        None => limit.kind == LimitKind::Rate && limit.task.is_some(),
        Some(_) => false,
    };
    offered.then(|| match &limit.task {
        Some(task) => format!("try @{member} again now, resuming {task}: cf4 team start {member}"),
        None => format!("try @{member} again now: cf4 team start {member}"),
    })
}

/// The refused attempt a task carries, on its line (`QM-10`, `m-4431`, `T-1393 §4.3`).
///
/// Diagnostic readers (`Person` and `Counsel`) see the full refusal heading, clock time, and
/// coverage. Operational team members see state, backup clause, and (for coordinators) the exact
/// per-channel action calls without provider/quota heading or clock time.
fn task_refusal_words(task: &TaskView, refusal: &TaskRefusalView, reader: Reader, now_ms: u64) -> String {
    if reader.diagnostics {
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
                coverage_words(coverage, Some(&task.id), reader)
            ),
        };
    }
    let coordinates = reader.role.is_some_and(MemberRole::coordinates);
    let who = at_member(&refusal.member);
    match &refusal.coverage {
        Coverage::Held { why } => {
            let clause = held_backup_clause(why);
            let mut words = if matches!(why, HeldWhy::MoveNotCommitted { .. }) {
                format!("{} · on hold with {who} ({clause})", task.id)
            } else {
                format!("{} · on hold with {who} ({clause}) · {who} may be available again at any time", task.id)
            };
            if coordinates {
                if task.caller_owns {
                    if let Some(actions) =
                        held_task_actions(reader.channel, &task.id, &refusal.member, &refusal.coverage)
                    {
                        let _ = write!(words, " · {actions}");
                    }
                } else {
                    if let Some(owner) = &task.owner {
                        let owner_label = if owner == PERSON { "the user".to_owned() } else { at_member(owner) };
                        let _ = write!(words, " · owned by {owner_label}");
                    }
                    if reader.role == Some(MemberRole::Chief) {
                        let cancel = match reader.channel {
                            Channel::Cli => format!("Cancel: cf4 task cancel {}.", task.id),
                            Channel::Mcp => format!("Cancel: call `task_cancel` with `task_id: \"{}\"`.", task.id),
                        };
                        let _ = write!(words, " · {cancel}");
                    }
                }
            }
            words
        }
        Coverage::Blocked { to } => {
            let mut words =
                format!("Move of {} to {} blocked: its terminal did not confirm its stop", task.id, at_member(to));
            if let Some(stop) = held_task_actions(reader.channel, &task.id, &refusal.member, &refusal.coverage) {
                let _ = write!(words, " · {stop}");
            }
            words
        }
        Coverage::Moving { to } => format!("Moving {} to {}", task.id, at_member(to)),
        Coverage::Moved { by, .. } => {
            let mut words = format!("moved from {who}");
            if let Some(by) = by {
                let _ = write!(words, " · moved by {}", mover_words(by, reader));
            }
            words
        }
        Coverage::Swapped { .. } => format!("moved from {who}"),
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

/// One task's move to a backup, as the host did it (`QM-10`): the backup it was asked to go to
/// (`to`) and who the board has it with now (`assignee`), each from its own field. Moved only when
/// the host moved it and the board has it with that backup; otherwise both are named as they are.
fn move_words(moved: &MoveView) -> String {
    let (task, to, with) = (&moved.task, at_member(&moved.to), at_member(&moved.assignee));
    let why = moved.why.as_deref().map(|why| format!(": {why}")).unwrap_or_default();
    match moved.outcome {
        MoveOutcome::Moved if moved.assignee == moved.to => format!("Moved {task} to {to}.\n"),
        MoveOutcome::Moved => {
            format!("{task}: its move to {to} was reported done, and the board has it with {with}.\n")
        }
        MoveOutcome::AfterTurn => format!("{task} moves to {to} after this turn; it is with {with} until then.\n"),
        MoveOutcome::Blocked => format!("{task} was not moved to {to} (blocked) and is with {with}{why}.\n"),
        MoveOutcome::NotEligible => format!("{task} was not moved to {to} (not eligible) and is with {with}{why}.\n"),
    }
}

/// A worker's `team use-backup` reply (`QM-10`): each of its tasks its backup was asked to take,
/// from `moves`. No rest or pause of the worker's is said, and nothing lasting of its backup. An
/// older host lists no moves, and keeps a hold on the worker with no `limit`: what it does is
/// said as it does it, without saying how each move went, which it does not tell.
fn moves_words(member: &MemberView, moves: &[MoveView]) -> String {
    if !moves.is_empty() {
        return moves.iter().map(move_words).collect();
    }
    if member.limit.is_none() && member.cooldown_reason.is_some() {
        return format!(
            "{}'s tasks under way move to its backup, each as its terminal comes to rest, or now. This host does not \
             say how each move went.\n",
            member.name
        );
    }
    format!("{} has no current task to move.\n", member.name)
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
    osc_status_words(status)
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

/// A task's state as the board says it: a lead's feature is finished by its lead, and
/// checked by whoever checked it. Non-success execution outcomes (`partial`/`blocked`) are shown
/// discreetly; `success` stays quiet (`TO-03`).
fn task_state(task: &TaskView, members: &[MemberView]) -> String {
    let by_a_lead = task.assignee_role == Some(MemberRole::Lead)
        || members
            .iter()
            .any(|member| Some(member.name.as_str()) == task.assignee.as_deref() && member.role == MemberRole::Lead);
    let base = match (task.state, &task.checked) {
        (TaskState::Checked, Some(check)) => format!("checked by {}", check.by),
        (TaskState::Finished, _) if by_a_lead => {
            format!("finished by {}", task.assignee.as_deref().unwrap_or("its lead"))
        }
        // Its answer is there, unread: it turns working once its worker reads it (`AAD-05`).
        (TaskState::Waiting, _) if task.answer_queued => "waiting (answer queued)".to_owned(),
        (state, _) => state_word(state).to_owned(),
    };
    match (task.state, task.outcome) {
        (TaskState::Done | TaskState::Finished | TaskState::Checked, Some(outcome))
            if outcome != TaskOutcome::Success =>
        {
            format!("{base} ({})", outcome.word())
        }
        _ => base,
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

fn task_line(task: &TaskView, members: &[MemberView], tasks: &[TaskView], reader: Reader, now_ms: u64) -> String {
    // One waiting in the line of a role and tier is nobody's yet: it is theirs.
    let holder = match (&task.assignee, &task.routed) {
        (Some(name), _) => name.clone(),
        (None, Some(route)) => format!("the {}", route_words(route)),
        // Nobody's until the task it continues is accepted: then whoever ran that one.
        (None, None) => task.continue_from.as_ref().map_or_else(|| "nobody".to_owned(), |prev| format!("after {prev}")),
    };
    let mut line = format!("{}  {}  {}  {}", task.id, task_state(task, members), holder, task.title);
    if task.blind {
        line.push_str("  [blind]");
    }
    if task.state == TaskState::Lined {
        let mut waits = Vec::new();
        if let Some(needs) = &task.needs {
            let satisfies_need = |t: &TaskView| {
                matches!(t.state, TaskState::Finished | TaskState::Checked)
                    && t.outcome.unwrap_or(TaskOutcome::Success) == TaskOutcome::Success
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
    // The refused attempt it carries (`QM-10`), as the host recorded it.
    if let Some(refusal) = &task.refusal {
        let _ = write!(line, "  ({})", task_refusal_words(task, refusal, reader, now_ms));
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
            format!("It waits in line for {member} ({}).", board_pause_on(member, *until_ms, now_ms))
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
                "It waits for the {slot} slot: {}. It goes to the slot as soon as that pause ends.",
                board_pause_on(member, *until_ms, now_ms)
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
    let went = match (route.asked, route.tier) {
        (Some(asked), Some(tier)) => format!(
            "{went} No {} is {}: it went to the nearest tier held, {}.",
            route.role.word(),
            asked.word(),
            tier.word()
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
/// the next step `reader` may take in `channel`: the person or its owner edits its needs or
/// cancels it, a Chief that does not own it may cancel it, and anyone else is told whose it is.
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
    let Some(owner) = &task.owner else {
        return out;
    };
    let cancel = match channel {
        Channel::Cli => format!("cf4 task cancel {id}"),
        Channel::Mcp => format!("call `task_cancel` with `task_id: \"{id}\"`"),
    };
    if reader.person || task.caller_owns {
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
    // Who decides on it, as an agent says it: the person is the user. Any Chief may cancel a task.
    let who = match owner.as_str() {
        PERSON => "Its owner, the user,".to_owned(),
        owner => format!("Its owner, {owner}, or the user"),
    };
    if reader.role == Some(MemberRole::Chief) {
        let _ = writeln!(out, "{who} may edit its needs. You may cancel {id}: {cancel}.");
    } else {
        let _ = writeln!(out, "{who} may edit its needs or cancel it.");
    }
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

/// The board as `reader` reads it at `now_ms`, which says how long each cooldown has left.
fn board_as(view: &BoardView, reader: Reader, now_ms: u64) -> String {
    board_filtered(view, reader, now_ms, None)
}

/// The board as `reader` reads it at `now_ms`, with an optional `task_filter` for explicit
/// empty-filter messaging (`ITCS-02`).
fn board_filtered(view: &BoardView, reader: Reader, now_ms: u64, task_filter: Option<BoardTaskFilter>) -> String {
    let mut out = format!("{} ({})\n", view.project.name, view.project.dir);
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
        // "standard worker": a member that takes tasks with its tier. A backup is said as whose.
        // A seat added under a role since merged says so beside it, never as a role to choose.
        let roles = match member.stored_role.filter(|stored| *stored != member.role) {
            Some(stored) => format!("{} (added as {})", member.role.word(), stored.word()),
            None => member.role.word().to_owned(),
        };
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
        // Pending, whatever asked for it: the change and its target, plus why it waits when known (`SW-02`).
        let pending_to = member.pending_switch.as_ref().map(|p| p.to.as_str()).or(member.switching_to.as_deref());
        let pending_why = member
            .pending_switch
            .as_ref()
            .and_then(|p| p.waiting_on.as_deref())
            .map(str::trim)
            .filter(|why| !why.is_empty());
        let runs_on = match (pending_to, pending_why) {
            (Some(to), Some(why)) => format!("{runs_on}; changes to {to} after this turn ({why})"),
            (Some(to), None) => format!("{runs_on}; changes to {to} after this turn"),
            (None, _) => runs_on,
        };
        let _ = write!(
            out,
            "  {}  {}  {}  {}{}",
            member.name,
            role,
            runs_on,
            member_status(member, &held, reader, now_ms),
            holds
        );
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
        // Its limit (`QM-10`), said once: a free worker's status says it already.
        if let Some(words) = member_limit_words(member, reader, now_ms) {
            let free = member.role.takes_tasks() && held.is_empty() && !member.stopped;
            if !free {
                let _ = write!(out, "  limit: {words}");
            }
        }
        // Try again is the person's Start: not while its project is paused, whatever it holds
        // (`QM-A28`), nor while an end has to be awaited (`BC-13`).
        let try_again = member.limit.as_ref().and_then(|limit| try_again_words(limit, &member.name));
        let offered = reader.person && !view.project.paused && !start_waits_for_an_end(links);
        if let Some(try_again) = try_again.filter(|_| offered) {
            let _ = write!(out, "  ({try_again})");
        }
        // Its first terminal's move after its turn, where that terminal has no line of its own.
        let first_moving_to = task_terminals
            .iter()
            .filter(|_| !own_lines)
            .find(|terminal| terminal.task.as_deref() == first_task(member, &held))
            .and_then(|terminal| Some((terminal.task.as_deref()?, terminal.moving_to.as_deref()?)));
        if let Some((task, to)) = first_moving_to {
            let _ = write!(out, "  {task} moves to {} after this turn", at_member(to));
        }
        if let Some(note) = &member.note {
            let _ = write!(out, "  note: {note}");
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
                if let Some(to) = &terminal.moving_to {
                    let _ = write!(out, "  moves to {} after this turn", at_member(to));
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
        RulesBlock::Role(MemberRole::Architect) => "architect (Architect / Advisor)".to_owned(),
        RulesBlock::Role(role) if role.name() != role.word() => format!("{} ({})", role.word(), role.name()),
        RulesBlock::Role(role) => role.word().to_owned(),
    }
}

/// The Architect / Advisor's block.
const ARCHITECT_RULES: RulesBlock = RulesBlock::Role(MemberRole::Architect);

/// `cf4 --json rules show <all|role>`: that block alone, as the host's reply names its parts:
/// `{"block": "<all|role>", "text": "…", "blockMaxBytes": 2500}`, the text empty when none is set.
/// The Architect / Advisor's also names, where present, its read-only backup (`architectArchive`),
/// as the host's reply names it.
pub fn global_rules_block_json(view: &GlobalRulesView, block: RulesBlock) -> String {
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

/// `cf4 rules`: the host's global rules and what one block may hold; every block, or `only` one.
pub fn global_rules(view: &GlobalRulesView, only: Option<RulesBlock>) -> String {
    let most = view.block_max_bytes;
    let rules = &view.rules;
    if let Some(block) = only {
        let notes = if block == ARCHITECT_RULES { architect_rules_notes(view) } else { String::new() };
        let text = block.text_in(rules);
        if !text.is_empty() {
            return format!(
                "Global rules for {} · {} of {most} bytes\n{text}\n{notes}",
                rules_label(block),
                text.len()
            );
        }
        return format!(
            "No global rules set for {} (a block holds at most {most} bytes).\nSet them with: cf4 rules set {} \"<text>\"\n{notes}",
            rules_label(block),
            block.word()
        );
    }
    let notes = architect_rules_notes(view);
    if rules.is_empty() {
        return format!(
            "No global rules set on this host (a block holds at most {most} bytes).\nSet one with: cf4 rules set <all|role> \"<text>\"\n{notes}"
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
    out.push_str(&notes);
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
        // A seat's `use-backup` (`QM-10`): its seat as the reply shows it, never a task moved.
        (BoardCall::MemberToBackup { .. }, BoardReply::MemberSwitched { member, .. }) if !member.role.takes_tasks() => {
            seat_to_backup(member, Reader::of(caller_role, channel))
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
        // A spec changed: what changed and its progress, in two lines; `spec get` shows it whole.
        (call, BoardReply::NativeSpec { spec }) if !matches!(call, BoardCall::NativeSpecGet { .. }) => {
            crate::specs_cmd::render_spec_change(std::slice::from_ref(call), spec)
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
    // After a committed reassignment of a held/refused task to another member, make the scope
    // explicit in both CLI and MCP replies without claiming restored quota or readiness, and
    // keeping wording role-safe whether `from` is a primary or a custom-named backup (`m-6074`).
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
                        "{} moved to @{to}. This move is for {} only: you can still assign new work to @{from}'s \
                         slot as usual (by role/tier, or by primary name). CF4 tries the primary first and uses its \
                         current backup if needed and eligible.",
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
        let is_swap = pending.is_some_and(|p| p.swap);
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
        if reader.person && !is_swap {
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

/// A seat's `use-backup`, as the window says it (`U/words.ts` `seatSwitchWords`): from what the
/// host's reply shows of the seat, never from what was asked. Put off while `switching_to` says
/// so; else on its backup's runs, or set to them while a terminal still runs what it was started
/// on. No start or hand-over is promised, and the backup is not named: the reply says neither.
fn seat_to_backup(member: &MemberView, reader: Reader) -> String {
    let name = &member.name;
    if let Some(to) = &member.switching_to {
        return format!("{name} changes to its backup's {to} after its current turn.\n");
    }
    let on = runs_on(member);
    let mut out = match &member.started_on {
        None => format!("{name} is now on its backup's {on}"),
        Some(was) => {
            let when = if member.restarts_at_rest { "once its terminal is at rest" } else { "from its next start" };
            format!("{name} is set to its backup's {on}, {when}; its terminal runs {was}")
        }
    };
    // Only the person reads another member's earlier conversations.
    if reader.person {
        let _ = write!(out, "; cf4 history --of {name} reads its earlier conversations");
    }
    out.push_str(".\n");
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
                let _ = write!(out, "{}  {}  {}", p.slug, p.name, p.dir);
                if let Some(description) = &p.description {
                    let _ = write!(out, "  {description}");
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
        BoardReply::QuotaRetries { requested } => format!("Quota retries requested: {requested}"),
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
            project.name
        ),
        BoardReply::ProjectRestored { project } if project.paused => format!(
            "{} is restored, and stays closed: none of its terminals was started. Resume it with: cf4 project \
             resume\n",
            project.name
        ),
        BoardReply::ProjectRestored { project } => format!("{} is not archived.\n", project.name),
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
        BoardReply::MemberSwitched { member, moves, start } => {
            if member.role.takes_tasks() {
                // A worker's tasks its backup was asked to take: each as the host did it (`QM-10`).
                moves_words(member, moves)
            } else {
                switch_reply(member, start.as_ref(), None, reader)
            }
        }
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
            // Shown alone, without the team: `task.assignee_role` still preserves Lead labels.
            let mut out = task_line(task, &[], &[], reader, now_ms);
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
            if !task.checks.is_empty() {
                let _ = writeln!(out, "Checks: {}", task.checks.join(", "));
            }
            if task.blind {
                let _ = writeln!(out, "Blind: yes (CF4 host/board/memory isolated)");
            }
            let before_dispatch = matches!(task.state, TaskState::Backlog | TaskState::Lined);
            if before_dispatch && (!task.cancelled_needs.is_empty() || !task.outcome_needs.is_empty()) {
                out.push_str(&held_needs_lines(task, channel, reader));
            } else if let Some(route) = route_line(task, now_ms) {
                let _ = writeln!(out, "{route}");
            }
            // A task held or blocked after a refusal may be given to another member (`QM-10`).
            let held = task.refusal.as_ref().filter(|refusal| {
                matches!(refusal.coverage, Coverage::Held { .. } | Coverage::Blocked { .. })
                    && task.assignee.as_deref() == Some(refusal.member.as_str())
            });
            if held.is_some() && reader.person {
                let _ = writeln!(out, "Give {id} to another member with: cf4 task assign {id} <member>", id = task.id);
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
        BoardReply::Message { message, queued_while_working, held_retry } => {
            let mut out = match message.withheld {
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
            if let Some(retry) = held_retry {
                match retry {
                    HeldRetry::Taken => {
                        let _ = writeln!(out, "Retry taken: one retry scheduled for @{}.", message.to);
                    }
                    HeldRetry::NotTaken { why } => {
                        let _ = writeln!(out, "Retry not taken: {why}.");
                    }
                }
            }
            out
        }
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
        BoardReply::TeamNotified { notified } => {
            if notified.is_empty() {
                "No coordinator needed notifying.\n".to_owned()
            } else {
                let names: Vec<String> = notified.iter().map(|n| format!("@{n}")).collect();
                format!("Notified {} of the team change.\n", names.join(", "))
            }
        }
        BoardReply::SpecsSettings { settings } => {
            let state = if settings.app.on { "on" } else { "off" };
            format!(
                "App default specs: {state} (folder: {}, variant: {})\n",
                settings.applied.folder,
                settings.applied.variant.as_str()
            )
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
        BoardReply::MemorySaved { saved } => {
            let mut out = format!("Saved {} ({} · {}", saved.handle, saved.kind.word(), saved.topic.word());
            if let Some(task) = &saved.source_task_id {
                let _ = write!(out, " · {task}");
            }
            if let Some(prev) = &saved.supersedes {
                let _ = write!(out, " · supersedes {prev}");
            }
            out.push_str(").\n");
            out
        }
        BoardReply::MemoryWithdrawn { withdrawn } => {
            format!(
                "Withdrew {} (at {} by {} ({})).\n",
                withdrawn.handle,
                cf_engine::history::utc_seconds(withdrawn.withdrawn_at_ms),
                withdrawn.withdrawn_by_name,
                withdrawn.withdrawn_by_role,
            )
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
                let _ = writeln!(
                    out,
                    "{}  {} · {}  by {} ({})  scope: {}",
                    r.handle,
                    r.kind.word(),
                    r.topic.word(),
                    r.author,
                    r.author_role,
                    scope_label,
                );
                let basis_label = match r.basis {
                    cf_proto::MemoryBasis::Observed => "author observed",
                    cf_proto::MemoryBasis::Reported => "reported",
                };
                let _ = writeln!(
                    out,
                    "  saved: {} · origin: {} · basis: {basis_label} · limitation: {} · freshness: {}",
                    cf_engine::history::utc_seconds(r.created_at_ms),
                    r.origin.word(),
                    r.limitation.word(),
                    r.freshness.word(),
                );
                let mut status_parts = Vec::new();
                if let Some(outcome) = r.task_outcome {
                    status_parts.push(format!("outcome: {}", outcome.word()));
                }
                if let Some(attempt) = r.attempt {
                    status_parts.push(format!("attempt: {}", attempt.word()));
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
                let _ = writeln!(
                    out,
                    "Showing {} of {total_matched} matching entries (pass --limit up to {} to see more).",
                    hits.len(),
                    cf_proto::MEMORY_SEARCH_MAX_LIMIT,
                );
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
        BoardReply::NativeSpec { spec } => crate::specs_cmd::render_spec_view(spec),
        BoardReply::NativeSpecExport { bundle } => crate::specs_cmd::render_spec_export(bundle),
    }
}

#[cfg(test)]
mod tests {
    use cf_proto::{BoardLinkAction, ProjectView};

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
            truncated: false,
        }
    }

    /// `MPSF-04`: the list is as before where each project has a folder of its own; where two
    /// share one, it says once that the short name tells them apart.
    #[test]
    fn a_project_list_says_how_projects_that_share_a_folder_are_told_apart() {
        let project = |slug: &str, dir: &str, description: Option<&str>| ProjectView {
            slug: slug.to_owned(),
            name: slug.to_uppercase(),
            dir: dir.to_owned(),
            description: description.map(str::to_owned),
            paused: false,
            specs: None,
            inbox_for_you: None,
            archived: false,
        };
        let apart = reply(&BoardReply::Projects {
            projects: vec![project("alpha", "/work/a", Some("first")), project("beta", "/work/b", None)],
        });
        assert_eq!(apart, "alpha  ALPHA  /work/a  first\nbeta  BETA  /work/b\n");
        let shared = reply(&BoardReply::Projects {
            projects: vec![
                project("alpha", "/work/a", None),
                project("beta", "/work/a", None),
                project("gamma", "/work/a/sub", None),
            ],
        });
        assert_eq!(
            shared,
            "alpha  ALPHA  /work/a\nbeta  BETA  /work/a\ngamma  GAMMA  /work/a/sub\n\
             Projects that share a folder are told apart by short name: pass --project <slug>.\n"
        );
    }

    /// `m-4335`: an archived project is said to be so in the list, and nothing more is said of one
    /// that is not; archived, closed again, restored or found not archived, each says what the
    /// person does next; its board says it is restored before it is resumed.
    #[test]
    fn an_archived_project_says_it_is_restored_before_it_is_resumed() {
        let project = |archived: bool, paused: bool| ProjectView { archived, paused, ..a_board().project };
        let old = ProjectView {
            slug: "old".to_owned(),
            name: "Old".to_owned(),
            dir: "/work/old".to_owned(),
            ..project(true, true)
        };
        let listed = reply(&BoardReply::Projects { projects: vec![project(false, true), old] });
        assert_eq!(listed, "demo  Demo  /work/demo\nold  Old  /work/old  [archived]\n");
        assert_eq!(
            reply(&BoardReply::ProjectArchived { project: project(true, true) }),
            "Demo is archived: kept whole, and none of its terminals is started until it is restored. Restore it \
             with: cf4 project restore\n"
        );
        assert_eq!(
            reply(&BoardReply::ProjectRestored { project: project(false, true) }),
            "Demo is restored, and stays closed: none of its terminals was started. Resume it with: cf4 project \
             resume\n"
        );
        assert_eq!(reply(&BoardReply::ProjectRestored { project: project(false, false) }), "Demo is not archived.\n");
        let closed = |archived| BoardReply::ProjectClosed {
            project: project(archived, true),
            ended: Vec::new(),
            all_ended: true,
        };
        assert_eq!(
            reply(&closed(true)),
            "Demo is closed. No terminal was running. It is archived: restore it with: cf4 project restore\n"
        );
        assert_eq!(
            reply(&closed(false)),
            "Demo is closed. No terminal was running. Resume it with: cf4 project resume\n"
        );

        let board = BoardView { project: project(true, true), ..a_board() };
        let to_the_person = board_as(&board, Reader::PERSON, NOW);
        assert!(to_the_person.contains(
            "Archived: its team members are not started until it is restored. Restore it with: cf4 project restore\n"
        ));
        let to_the_chief = board_as(&board, Reader::of(Some(MemberRole::Chief), Channel::Cli), NOW);
        assert!(to_the_chief.contains("Archived: its team members are not started until the user restores it.\n"));
        for text in [&to_the_person, &to_the_chief] {
            assert!(!text.contains("Paused:"), "{text}");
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
        let first = reply_at(
            Channel::Cli,
            counsel,
            &say,
            &BoardReply::Message { message: draft(0), queued_while_working: false, held_retry: None },
            1,
        );
        assert_eq!(
            first,
            "m-4 is queued for the user's approval before delivery to chief.\n\
             To change it while it waits: cf4 message revise m-4 \"<text>\"\n"
        );
        let again = reply_at(
            Channel::Mcp,
            counsel,
            &revise,
            &BoardReply::Message { message: draft(2), queued_while_working: false, held_retry: None },
            1,
        );
        assert_eq!(
            again,
            "m-4 is revised (revision 2) and still waits for the user's approval before delivery to chief.\n\
             To change it while it waits, call `message_revise` with `message_id: \"m-4\"`.\n"
        );
        // A note to the person, delivered at once, says nothing of revising.
        let direct = MessageView { to: PERSON.to_owned(), withheld: None, revision: None, ..draft(0) };
        let said = reply_at(
            Channel::Cli,
            counsel,
            &say,
            &BoardReply::Message { message: direct, queued_while_working: false, held_retry: None },
            1,
        );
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
                archived: false,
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
        let sent = BoardReply::Message {
            message: note(MessageKind::Question, "chief", None),
            queued_while_working: false,
            held_retry: None,
        };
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
                queued_while_working: false,
                held_retry: None,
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
            tier: None,
            backup_of: None,
            stopped: false,
            note: None,
            terminals: Vec::new(),
            started_on: None,
            restarts_at_rest: false,
            switching_to: None,
            at_rest: false,
            pending_switch: None,
            name: "w1".to_owned(),
            role: MemberRole::Worker,
            stored_role: None,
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
            board_links: None,
            limit: None,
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
            tier: role.takes_tasks().then_some(cf_proto::Tier::Standard),
            backup_of: None,
            stopped: false,
            note: None,
            terminals: Vec::new(),
            started_on: None,
            restarts_at_rest: false,
            switching_to: None,
            at_rest: false,
            pending_switch: None,
            name: name.to_owned(),
            role,
            stored_role: None,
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
            board_links: None,
            limit: None,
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
                archived: false,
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
                refusal: None,
                cancelled_needs: Vec::new(),
                owner: None,
                caller_owns: false,
                outcome: None,
                outcome_needs: Vec::new(),
                result: None,
                changed_at_ms: 0,
                checked: None,
                checks: Vec::new(),
                blind: false,
            }],
            unread_for_you: 2,
            change: 0,
            pending_approvals: None,
        });
        assert!(text.contains("  chief  chief  pi  not started\n"), "{text}");
        assert!(
            text.contains(
                "  w1  standard worker  pi  held on T-1  1 unread  held: you have unsent text in its terminal\n"
            ),
            "{text}"
        );
        assert!(!text.contains("not running"), "{text}");
        assert!(text.contains("  T-1  queued  w1  Say hi\n"), "{text}");
        assert!(text.contains("For you: 2 unread"), "{text}");

        // Strict worker precedence: available when free, paused by person when stopped, an older
        // host's hold in the board's words for its kind (`QM-A26`).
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
                archived: false,
            },
            members: vec![free_w, paused_w, cool_w],
            tasks: Vec::new(),
            unread_for_you: 0,
            change: 0,
            pending_approvals: None,
        });
        assert!(statuses.contains("  w2  standard worker  pi  available\n"), "{statuses}");
        assert!(statuses.contains("  w3  standard worker  pi  paused by person\n"), "{statuses}");
        assert!(statuses.contains("  w4  standard worker  pi  On hold\n"), "{statuses}");
        assert!(!statuses.contains("quota exhausted") && !statuses.contains("cooling"), "{statuses}");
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
            refusal: None,
            cancelled_needs: Vec::new(),
            owner: None,
            caller_owns: false,
            outcome: None,
            outcome_needs: Vec::new(),
            result: None,
            changed_at_ms: 0,
            checked: None,
            checks: Vec::new(),
            blind: false,
        };
        let terminal = |id: &str, running: bool, held: Option<&str>| cf_proto::TerminalView {
            task: Some(id.to_owned()),
            pane_id: format!("pane-{id}"),
            running,
            status: None,
            held: held.map(str::to_owned),
            moving_to: None,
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
                archived: false,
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
        assert!(text.contains("\n    T-2's terminal: ended  held: its harness ended as it started\n"), "{text}");
        assert!(!text.contains("starting"), "{text}");
        assert!(!text.contains("not running"), "{text}");
    }

    #[test]
    fn a_task_waiting_for_a_slot_says_nobody_there_is_free_to_take_it() {
        let route = RouteView {
            role: MemberRole::Reviewer,
            tier: Some(cf_proto::Tier::Complex),
            asked: None,
            stored_role: None,
        };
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
            refusal: None,
            cancelled_needs: Vec::new(),
            owner: None,
            caller_owns: false,
            outcome: None,
            outcome_needs: Vec::new(),
            result: None,
            changed_at_ms: 0,
            checked: None,
            checks: Vec::new(),
            blind: false,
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
    fn a_task_waiting_for_a_resting_slot_says_its_board_pause() {
        let route = RouteView {
            role: MemberRole::Reviewer,
            tier: Some(cf_proto::Tier::Complex),
            asked: None,
            stored_role: None,
        };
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
            refusal: None,
            cancelled_needs: Vec::new(),
            owner: None,
            caller_owns: false,
            outcome: None,
            outcome_needs: Vec::new(),
            result: None,
            changed_at_ms: 0,
            checked: None,
            checks: Vec::new(),
            blind: false,
        };
        let said = reply(&BoardReply::Task { task: routed.clone() });
        assert!(said.contains("(board pause on r1)"), "{said}");
        assert!(
            said.contains("It waits for the complex reviewer slot: board pause on r1. It goes to the slot as soon as that pause ends."),
            "{said}"
        );

        let assigned = reply(&BoardReply::Task { task: TaskView { assignee: Some("r1".to_owned()), ..routed } });
        assert!(assigned.contains("It waits in line for r1 (board pause on r1)."), "{assigned}");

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

    /// `QM-10`: a slot paused by the board says when that pause ends as a clock time, where the
    /// host said; no countdown, and no "cooling down".
    #[test]
    fn a_task_waiting_for_a_resting_slot_says_when_its_board_pause_ends_when_it_is_known() {
        let route = RouteView {
            role: MemberRole::Reviewer,
            tier: Some(cf_proto::Tier::Complex),
            asked: None,
            stored_role: None,
        };
        let routed = TaskView {
            routed: Some(route),
            state: TaskState::Lined,
            assignee: None,
            parent_feature_id: None,
            needs: None,
            slot_wait: Some(cf_proto::SlotWait::Resting { member: "r1".to_owned(), until_ms: Some(today(16, 45)) }),
            ..a_task()
        };
        let shown =
            |task: &TaskView| render(Channel::Cli, Reader::PERSON, true, &BoardReply::Task { task: task.clone() }, NOW);
        let said = shown(&routed);
        assert!(
            said.starts_with("T-1  in line  the complex reviewers  Say hi  (board pause on r1 ends 16:45 UTC)\n"),
            "{said}"
        );
        assert!(
            said.contains("It waits for the complex reviewer slot: board pause on r1 ends 16:45 UTC. It goes to the slot as soon as that pause ends."),
            "{said}"
        );
        let assigned = shown(&TaskView { assignee: Some("r1".to_owned()), routed: None, ..routed.clone() });
        assert!(assigned.contains("It waits in line for r1 (board pause on r1 ends 16:45 UTC).\n"), "{assigned}");
        // The board's line for it says it too; one ending the next day names its day.
        let mut view = a_board();
        let tomorrow = Some(today(24, 28));
        let next_day = TaskView {
            slot_wait: Some(cf_proto::SlotWait::Resting { member: "r1, r2".to_owned(), until_ms: tomorrow }),
            ..routed.clone()
        };
        view.tasks = vec![next_day];
        let board = board_as(&view, Reader::PERSON, NOW);
        assert!(
            board.contains(
                "  T-1  in line  the complex reviewers  Say hi  (board pause on r1, r2 ends Wed 00:28 UTC)\n"
            ),
            "{board}"
        );
        // With no end known, nothing is added.
        let unknown = TaskView {
            slot_wait: Some(cf_proto::SlotWait::Resting { member: "r1".to_owned(), until_ms: None }),
            ..routed
        };
        let said = shown(&unknown);
        assert!(said.contains("(board pause on r1)\n") && !said.contains(" ends "), "{said}");
        for words in [&said, &board] {
            assert!(!words.contains("cooling") && !words.contains("cooldown") && !words.contains("left"), "{words}");
        }
    }

    fn a_member(name: &str, role: MemberRole) -> MemberView {
        MemberView {
            tier: role.takes_tasks().then_some(cf_proto::Tier::Standard),
            backup_of: None,
            stopped: false,
            note: None,
            terminals: Vec::new(),
            started_on: None,
            restarts_at_rest: false,
            switching_to: None,
            at_rest: false,
            pending_switch: None,
            name: name.to_owned(),
            role,
            stored_role: None,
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
            board_links: None,
            limit: None,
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
            refusal: None,
            cancelled_needs: Vec::new(),
            owner: None,
            caller_owns: false,
            outcome: None,
            outcome_needs: Vec::new(),
            result: Some("THE WHOLE RESULT".to_owned()),
            changed_at_ms: 0,
            checked: None,
            checks: Vec::new(),
            blind: false,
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
                archived: false,
            },
            members: vec![a_member("chief", MemberRole::Chief), a_member("w1", MemberRole::Worker)],
            tasks: vec![a_task()],
            unread_for_you: 3,
            change: 0,
            pending_approvals: None,
        }
    }

    const MIN: u64 = 60_000;
    const HOUR: u64 = 60 * MIN;
    const DAY: u64 = 24 * HOUR;
    /// Tuesday 2026-12-15, 14:30 UTC: the reader's clock in the `QM-10` tests.
    const NOW: u64 = 1_797_345_000_000;

    /// `h:m` UTC on `NOW`'s day (an `h` of 24 or more is a later day).
    fn today(h: u64, m: u64) -> u64 {
        NOW - NOW % DAY + h * HOUR + m * MIN
    }

    /// A usage limit of a member's own attempt refused at `at_ms`, with nothing else known.
    fn usage_limit(task: Option<&str>, at_ms: u64) -> LimitView {
        LimitView {
            kind: LimitKind::Usage,
            heading: "Usage limit reached".to_owned(),
            at_ms: Some(at_ms),
            task: task.map(str::to_owned),
            provider_reset_ms: None,
            pause_until_ms: None,
            coverage: None,
            next: NextTry::NotRunning,
        }
    }

    /// A member with nothing of an older host's hold: what a host that sends `limit` sends of one
    /// with none.
    fn plain(name: &str, role: MemberRole) -> MemberView {
        MemberView { cooldown_reason: None, ..a_member(name, role) }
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
                checks: None,
                blind: false,
            },
            BoardCall::TaskAssign { task_id: "T-1".to_owned(), member: "w1".to_owned() },
            BoardCall::TaskEdit { task_id: "T-1".to_owned(), brief: Some("b".to_owned()), needs: None, checks: None },
            BoardCall::TaskFinish { task_id: None, result: "r".to_owned(), outcome: None, memory: None },
            BoardCall::TaskAccept { task_id: "T-1".to_owned(), outcome: None },
            BoardCall::TaskRework { task_id: "T-1".to_owned(), note: "n".to_owned() },
            BoardCall::TaskCheck { task_id: "T-1".to_owned(), what: "w".to_owned(), outcome: None, memory: None },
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

    /// T-2, in w1's line, needing T-1 (cancelled) and T-3, as `task show` gives it to a caller
    /// that does or does not own it, `lead1` owning it.
    fn blocked_on_a_cancelled_need(caller_owns: bool) -> TaskView {
        TaskView {
            id: "T-2".to_owned(),
            title: "Depends".to_owned(),
            brief: "The brief.".to_owned(),
            state: TaskState::Lined,
            result: None,
            parent_feature_id: None,
            needs: Some(vec!["T-1".to_owned(), "T-3".to_owned()]),
            cancelled_needs: vec!["T-1".to_owned()],
            owner: Some("lead1".to_owned()),
            caller_owns,
            ..a_task()
        }
    }

    fn shown_as(role: Option<MemberRole>, channel: Channel, task: &TaskView) -> String {
        let call = BoardCall::TaskShow { task_id: Some(task.id.clone()) };
        reply_for_call(channel, role, &call, &BoardReply::Task { task: task.clone() })
    }

    /// `BCC-A4`: task detail says a cancelled need is why a task before dispatch cannot start,
    /// never that it waits on it, and the next step its reader may take: the person and its owner
    /// edit its needs (keeping the others) or cancel it, in their channel's words; a Chief that does
    /// not own it may cancel it; any other reader is told whose it is, with no command to change it.
    #[test]
    fn task_detail_explains_a_cancelled_need_and_the_next_step_its_reader_may_take() {
        let head = "T-2  in line  w1  Depends  (needs T-1, T-3)\nNeeds: T-1, T-3\n\
                    T-1 was cancelled, and T-2 cannot start while it still needs it. It also needs T-3.\n";
        let cli_edit =
            "To go on without it: cf4 task edit T-2 --needs T-3 (name a replacement in --needs too, if one is \
                        needed). Or cancel T-2: cf4 task cancel T-2.\n";
        let mcp_edit = "To go on without it: call `task_edit` with `task_id: \"T-2\"` and `needs: [\"T-3\"]` (name a \
                        replacement in `needs` too, if one is needed). Or cancel T-2: call `task_cancel` with \
                        `task_id: \"T-2\"`.\n";
        let whole = |steps: &str| format!("{head}{steps}The brief.\n");

        // The person, whoever owns it; and a Chief or a lead that owns it.
        let not_owned = blocked_on_a_cancelled_need(false);
        let owned = blocked_on_a_cancelled_need(true);
        assert_eq!(shown_as(None, Channel::Cli, &not_owned), whole(cli_edit));
        for role in [MemberRole::Chief, MemberRole::Lead] {
            assert_eq!(shown_as(Some(role), Channel::Cli, &owned), whole(cli_edit), "{role:?}");
            assert_eq!(shown_as(Some(role), Channel::Mcp, &owned), whole(mcp_edit), "{role:?}");
        }
        // A Chief that does not own it may cancel it, not edit it.
        assert_eq!(
            shown_as(Some(MemberRole::Chief), Channel::Cli, &not_owned),
            whole("Its owner, lead1, or the user may edit its needs. You may cancel T-2: cf4 task cancel T-2.\n")
        );
        assert_eq!(
            shown_as(Some(MemberRole::Chief), Channel::Mcp, &not_owned),
            whole(
                "Its owner, lead1, or the user may edit its needs. You may cancel T-2: call `task_cancel` with `task_id: \"T-2\"`.\n"
            )
        );
        // Another lead, a worker, Counsel: whose it is, and nothing to run.
        for role in [MemberRole::Lead, MemberRole::Worker, MemberRole::Counsel] {
            for channel in [Channel::Cli, Channel::Mcp] {
                let shown = shown_as(Some(role), channel, &not_owned);
                assert_eq!(
                    shown,
                    whole("Its owner, lead1, or the user may edit its needs or cancel it.\n"),
                    "{role:?}"
                );
            }
        }
        // Owned by the person, as an agent reads it.
        let the_users = TaskView { owner: Some(PERSON.to_owned()), ..not_owned.clone() };
        assert!(shown_as(Some(MemberRole::Worker), Channel::Cli, &the_users)
            .contains("\nIts owner, the user, may edit its needs or cancel it.\n"));
        assert!(shown_as(Some(MemberRole::Chief), Channel::Cli, &the_users)
            .contains("\nIts owner, the user, may edit its needs. You may cancel T-2: cf4 task cancel T-2.\n"));
        // Never "It waits on T-1", for anyone.
        for role in [None, Some(MemberRole::Chief), Some(MemberRole::Lead), Some(MemberRole::Worker)] {
            assert!(!shown_as(role, Channel::Cli, &owned).contains("It waits on"), "{role:?}");
        }
    }

    /// `BCC-A4`: a backlog task, which has no route line, is explained alike; with every need
    /// cancelled it is cleared with `none` (`[]`), and two are said as two. Where nothing said who
    /// owns it (a reply other than `task show`), the reason alone is given; a task given out already
    /// is not explained, as it is not held by its needs; and the board itself reads as before.
    #[test]
    fn a_backlog_task_and_several_cancelled_needs_are_explained_and_the_board_is_unchanged() {
        let backlog = TaskView {
            state: TaskState::Backlog,
            assignee: None,
            needs: Some(vec!["T-1".to_owned(), "T-4".to_owned()]),
            cancelled_needs: vec!["T-1".to_owned(), "T-4".to_owned()],
            ..blocked_on_a_cancelled_need(true)
        };
        let shown = shown_as(None, Channel::Cli, &backlog);
        assert_eq!(
            shown,
            "T-2  backlog  nobody  Depends\nNeeds: T-1, T-4\nT-1 and T-4 were cancelled, and T-2 cannot start while it \
             still needs them.\nTo go on without them: cf4 task edit T-2 --needs none (name a replacement in --needs \
             too, if one is needed). Or cancel T-2: cf4 task cancel T-2.\nThe brief.\n"
        );
        assert!(
            shown_as(Some(MemberRole::Lead), Channel::Mcp, &backlog).contains("and `needs: []` (name a replacement")
        );

        // Not from `task show` (an assign moving it, a reply read whole): no owner said, so the
        // reason alone.
        let unowned = TaskView { owner: None, ..blocked_on_a_cancelled_need(false) };
        let moved = BoardCall::TaskAssign { task_id: "T-2".to_owned(), member: "w1".to_owned() };
        let reply = BoardReply::Task { task: unowned.clone() };
        for shown in
            [reply_for_call(Channel::Cli, Some(MemberRole::Chief), &moved, &reply), reply_for(Channel::Mcp, &reply)]
        {
            let reason = "\nT-1 was cancelled, and T-2 cannot start while it still needs it. It also needs T-3.\n";
            assert!(shown.contains(reason), "{shown}");
            assert!(!shown.contains("task edit") && !shown.contains("task_edit") && !shown.contains("It waits on"));
        }
        // Given out already: as before, with no word of it.
        let working = TaskView { state: TaskState::Working, ..blocked_on_a_cancelled_need(true) };
        let plain = TaskView { cancelled_needs: Vec::new(), owner: None, caller_owns: false, ..working.clone() };
        assert_eq!(shown_as(None, Channel::Cli, &working), shown_as(None, Channel::Cli, &plain));

        // The board reads byte for byte as it did, for the person and for each agent.
        let board_with = |task: TaskView| BoardView { tasks: vec![task], ..a_board() };
        let before = TaskView { cancelled_needs: Vec::new(), owner: None, caller_owns: false, ..backlog.clone() };
        let lined = blocked_on_a_cancelled_need(true);
        let lined_before = TaskView { cancelled_needs: Vec::new(), owner: None, caller_owns: false, ..lined.clone() };
        for role in [None, Some(MemberRole::Chief), Some(MemberRole::Lead), Some(MemberRole::Counsel)] {
            for channel in [Channel::Cli, Channel::Mcp] {
                let reader = Reader::of(role, channel);
                for (now, was) in [(&backlog, &before), (&lined, &lined_before)] {
                    let shown = board_as(&board_with(now.clone()), reader, 0);
                    assert_eq!(shown, board_as(&board_with(was.clone()), reader, 0), "{role:?} {channel:?}");
                    assert!(!shown.contains("was cancelled") && !shown.contains("were cancelled"), "{shown}");
                }
            }
        }
    }

    #[test]
    fn an_agent_reads_the_board_without_what_only_the_person_does() {
        let mut view = a_board();
        // The person's Start is offered for a held task (`QM-10`), never for an older host's hold.
        view.members[1].limit = Some(LimitView {
            coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }),
            next: NextTry::AfterHeld { task: "T-1".to_owned() },
            ..usage_limit(Some("T-1"), 0)
        });
        let person = board(&view);
        for hint in ["cf4 project resume", "For you: 3 unread"] {
            assert!(person.contains(hint), "{hint}: {person}");
        }
        // Paused, its Start is not offered (`QM-A28`); running, it is.
        assert!(!person.contains("cf4 team start"), "{person}");
        let running = BoardView { project: ProjectView { paused: false, ..view.project.clone() }, ..view.clone() };
        assert!(board(&running).contains("cf4 team start w1"), "{}", board(&running));
        for channel in [Channel::Cli, Channel::Mcp] {
            for role in [MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Counsel] {
                let agent = board_for(&view, Some(role), channel);
                for hint in ["cf4 project resume", "For you:", "cf4 team start", "cf4 team add"] {
                    assert!(!agent.contains(hint), "{role:?}/{channel:?} {hint}: {agent}");
                }
                let agent_running = board_for(&running, Some(role), channel);
                assert!(!agent_running.contains("cf4 "), "{role:?}/{channel:?}: {agent_running}");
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
            BoardReply::MemberSwitched { member: switched.clone(), moves: Vec::new(), start: None },
            BoardReply::MemberSwitched { member: worker_switched, moves: Vec::new(), start: None },
            BoardReply::MemberSwitched {
                member: MemberView { switching_to: Some("codex".to_owned()), ..switched },
                moves: Vec::new(),
                start: None,
            },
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
            BoardReply::Message {
                message: note(MessageKind::Note, "chief", None),
                queued_while_working: false,
                held_retry: None,
            },
            BoardReply::RoleBrief { brief: "brief".to_owned(), revision: 1 },
        ];
        for role in [MemberRole::Chief, MemberRole::Lead, MemberRole::Worker, MemberRole::Counsel] {
            for reply in &replies {
                let text = reply_for_call(Channel::Mcp, Some(role), &BoardCall::Show { tasks: None }, reply);
                assert!(!text.contains("cf4 "), "{role:?} {reply:?}:\n{text}");
            }
        }
        // A worker switched to its backup by an older host, which keeps a hold on it and lists no
        // moves: told where its tasks go, not of a new conversation, nor of a rest (`QM-10`).
        let text = reply_for_call(
            Channel::Mcp,
            Some(MemberRole::Chief),
            &BoardCall::Show { tasks: None },
            &BoardReply::MemberSwitched { member: a_member("w1", MemberRole::Worker), moves: Vec::new(), start: None },
        );
        assert_eq!(
            text,
            "w1's tasks under way move to its backup, each as its terminal comes to rest, or now. This host does not \
             say how each move went.\n"
        );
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
            let reply = BoardReply::MemberSwitched { member, moves: Vec::new(), start: None };
            let fresh = reply_for_call(Channel::Cli, None, &call(true), &reply);
            assert!(fresh.contains("no hand-over") && !fresh.contains("handed what is open"), "{fresh}");
            for banned in ["idle until it is told something", "waiting for your message", "0 tokens"] {
                assert!(!fresh.contains(banned), "fresh reply must not contain {banned:?}: {fresh}");
            }
            let handed = reply_for_call(Channel::Cli, None, &call(false), &reply);
            assert!(handed.contains("handed what is open") && !handed.contains("no hand-over"), "{handed}");
        }
    }

    #[test]
    fn a_member_is_shown_on_its_model_as_its_list_names_it_and_its_effort() {
        let member = |model: Option<&str>, model_name: Option<&str>, effort: Option<&str>| MemberView {
            tier: None,
            backup_of: None,
            stopped: false,
            note: None,
            terminals: Vec::new(),
            started_on: None,
            restarts_at_rest: false,
            switching_to: None,
            at_rest: false,
            pending_switch: None,
            name: "lead1".to_owned(),
            role: MemberRole::Lead,
            stored_role: None,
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
            board_links: None,
            limit: None,
        };
        // Devin's launch id holds the effort: the model is shown as Devin lists it.
        assert_eq!(runs_on(&member(Some("swe-2-1-low"), Some("swe-2-1"), Some("low"))), "devin (swe-2-1 · low)");
        assert_eq!(runs_on(&member(Some("swe-2-1"), None, None)), "devin (swe-2-1)");
        assert_eq!(runs_on(&member(None, None, None)), "devin");
    }

    fn osc(state: ProgramState, msg: Option<&str>) -> cf_proto::Osc7501Record {
        cf_proto::Osc7501Record {
            state,
            kind: None,
            app: None,
            id: None,
            progress: None,
            msg: msg.map(str::to_owned),
            blocked_seq: None,
        }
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
    fn an_unassigned_routed_task_that_is_not_in_line_has_no_route_line() {
        let route = RouteView {
            role: MemberRole::Reviewer,
            tier: Some(cf_proto::Tier::Complex),
            asked: None,
            stored_role: None,
        };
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
            refusal: None,
            cancelled_needs: Vec::new(),
            owner: None,
            caller_owns: false,
            outcome: None,
            outcome_needs: Vec::new(),
            result: None,
            changed_at_ms: 0,
            checked: None,
            checks: Vec::new(),
            blind: false,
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

    /// `QM-A26`: an older host sends only `cooldown_reason` and `cooldown_until_ms`. Its hold is
    /// said by its kind in the board's fixed words, never by its reason, with when its board pause
    /// ends as a clock time: no countdown, no refusal claimed, no retry and no next-task words, to
    /// the person and to an agent, on the command line and over MCP alike.
    #[test]
    fn an_older_hosts_hold_is_its_kind_and_when_its_board_pause_ends_and_nothing_more() {
        let older = |name: &str, role, reason: &str, until_ms| MemberView {
            cooldown_reason: Some(reason.to_owned()),
            cooldown_until_ms: until_ms,
            ..a_member(name, role)
        };
        let mut view = a_board();
        view.members = vec![
            // The Chief, and w1, which holds T-1: the hold is said beside the status.
            older("chief", MemberRole::Chief, "Fable limit reached · routing pause 60 min", Some(today(15, 30))),
            older("w1", MemberRole::Worker, "quota reached: sk-SECRET provider text", None),
            // Free workers: the status says it.
            older("w2", MemberRole::Worker, "model unavailable or moved", Some(today(16, 25))),
            older("w3", MemberRole::Worker, "repeated harness errors", Some(today(2 * 24 + 9, 0))),
            older("w4", MemberRole::Worker, "switched to backup by you", Some(today(14, 0))),
        ];
        let line = |text: &str, name: &str| {
            text.lines().find(|line| line.starts_with(&format!("  {name}  "))).unwrap_or_default().to_owned()
        };
        let ends = [
            ("chief", "  limit: On hold · Board pause ends 15:30 UTC"),
            ("w1", "holding T-1 (awaiting accept)  limit: On hold"),
            ("w2", "  pi  Model unavailable · Board pause ends 16:25 UTC"),
            ("w3", "  pi  Paused after errors · Board pause ends Thu 09:00 UTC"),
            // A pause already over by this reader's clock is said as the host sent it, never as time left.
            ("w4", "  pi  On hold · Board pause ends 14:00 UTC"),
        ];
        let readers =
            [(Channel::Cli, None), (Channel::Cli, Some(MemberRole::Lead)), (Channel::Mcp, Some(MemberRole::Chief))];
        for (channel, role) in readers {
            let shown = reply_at(
                channel,
                role,
                &BoardCall::Show { tasks: None },
                &BoardReply::Board { board: view.clone() },
                NOW,
            );
            for (name, end) in ends {
                assert!(line(&shown, name).ends_with(end), "{channel:?} {role:?} {name}: {shown}");
            }
            for unsaid in [
                "Fable",
                "quota",
                "sk-SECRET",
                "routing",
                "switched",
                "cooling",
                "cooldown",
                "left",
                "team start",
                "try ",
                "refused",
                "provider",
                "New tasks",
                "Takes new tasks",
                "next new task",
            ] {
                assert!(!shown.contains(unsaid), "{channel:?} {role:?} {unsaid}: {shown}");
            }
        }
    }

    #[test]
    fn a_check_says_nobody_was_told_whoever_checked_it() {
        let checked = TaskView {
            state: TaskState::Checked,
            checked: Some(cf_proto::CheckView { by: "chief".to_owned(), what: "ran it".to_owned() }),
            ..a_task()
        };
        let call =
            BoardCall::TaskCheck { task_id: "T-1".to_owned(), what: "ran it".to_owned(), outcome: None, memory: None };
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

    /// `T-1819`: every call that changes a spec is answered in two lines, on the command line and
    /// over MCP, for the person and the Chief alike; `spec get` alone shows the spec whole.
    #[test]
    fn a_spec_change_is_two_lines_and_only_a_get_shows_the_spec_whole() {
        use cf_proto::{NativeSpecPriority, NativeSpecStatus, NativeSpecView, SpecProgressView};
        let spec = NativeSpecView {
            slug: "s".to_owned(),
            title: "Spec".to_owned(),
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::Low,
            objective: "OBJECTIVE".to_owned(),
            body_md: "BODY_MD of many kilobytes".to_owned(),
            milestones: Vec::new(),
            criteria: Vec::new(),
            linked_tasks: Vec::new(),
            linked_memory: Vec::new(),
            progress: SpecProgressView { criteria_total: 2, criteria_accepted: 1, ..SpecProgressView::default() },
            created_at_ms: 1,
            updated_at_ms: 2,
            blind_projected: false,
        };
        let reply = BoardReply::NativeSpec { spec };
        let slug = || "s".to_owned();
        let changes = [
            BoardCall::NativeSpecUpdate {
                slug: slug(),
                title: None,
                priority: None,
                objective: Some("OBJECTIVE".to_owned()),
                body_md: None,
                milestones: None,
                criteria: None,
                recheck_seqs: Vec::new(),
            },
            BoardCall::NativeSpecSetStatus { slug: slug(), status: NativeSpecStatus::Archived },
            BoardCall::NativeSpecCriterionAccept { slug: slug(), seq: 2, accepted: true },
            BoardCall::NativeSpecLinkTask { slug: slug(), task_id: "T-3".to_owned() },
            BoardCall::NativeSpecUnlinkMemory { slug: slug(), handle: "M-4".to_owned() },
        ];
        for channel in [Channel::Cli, Channel::Mcp] {
            for role in [None, Some(MemberRole::Chief)] {
                for call in &changes {
                    let said = reply_at(channel, role, call, &reply, 0);
                    assert_eq!(said.lines().count(), 2, "{channel:?} {call:?}: {said}");
                    assert!(said.starts_with("s [active · low] — "), "{said}");
                    assert!(said.ends_with("\nProgress: 1/2 criteria accepted · 0/0 tasks finished\n"), "{said}");
                    assert!(!said.contains("BODY_MD") && !said.contains("OBJECTIVE"), "{said}");
                }
                let got = reply_at(channel, role, &BoardCall::NativeSpecGet { slug: slug() }, &reply, 0);
                assert!(got.starts_with("s — Spec [active · low]\n") && got.contains("Body:\nBODY_MD"), "{got}");
            }
        }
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
        assert!(said.contains("T-1  in line  ar1  Say hi  (board pause on ar1)\n"), "{said}");
        assert!(said.contains("It waits in line for ar1 (board pause on ar1).\n"), "{said}");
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
            architect_archive: None,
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

    /// `[OE-09]`: the Architect / Advisor read-only backup is shown with neutral wording for
    /// whichever of `architect`/`advisor` is non-empty, both when active rules are empty and when
    /// set, included in `--json rules show architect`, and omitted for other roles.
    #[test]
    fn the_architect_advisor_rules_archive_is_shown_cleanly_only_for_non_empty_blocks() {
        let architect = RulesBlock::Role(MemberRole::Architect);
        let both = cf_proto::RoleRulesArchive {
            resolved_at_ms: 9,
            architect: "Write specs.".to_owned(),
            advisor: "Never edit — é".to_owned(),
        };
        let empty_with_archive = GlobalRulesView { architect_archive: Some(both.clone()), ..rules_view("", &[]) };
        let shown = global_rules(&empty_with_archive, None);
        assert!(shown.starts_with("No global rules set on this host"), "{shown}");
        assert!(shown.contains("Saved backup of previous Architect / Advisor rules (read-only, inactive):"), "{shown}");
        assert!(shown.contains("\narchitect, as it was · 12 bytes\nWrite specs.\n"), "{shown}");
        assert!(shown.contains("\nadvisor, as it was · 17 bytes\nNever edit — é\n"), "{shown}");
        assert!(!shown.contains("conflict") && !shown.contains("cf4 rules resolve"), "{shown}");

        let one = global_rules(&empty_with_archive, Some(architect));
        assert!(one.contains("Set them with: cf4 rules set architect"), "{one}");
        assert!(one.contains("Saved backup of previous Architect / Advisor rules (read-only, inactive):"), "{one}");
        assert!(!global_rules(&empty_with_archive, Some(RulesBlock::All)).contains("Saved backup"));

        let json: serde_json::Value =
            serde_json::from_str(&global_rules_block_json(&empty_with_archive, architect)).unwrap();
        assert_eq!(json["architectArchive"]["architect"], "Write specs.");
        assert_eq!(json["architectArchive"]["advisor"], "Never edit — é");
        let worker: serde_json::Value =
            serde_json::from_str(&global_rules_block_json(&empty_with_archive, RulesBlock::Role(MemberRole::Worker)))
                .unwrap();
        assert!(worker.get("architectArchive").is_none(), "{worker}");

        // Legacy advisor-only archive prints only the non-empty advisor block.
        let adv_only = cf_proto::RoleRulesArchive {
            resolved_at_ms: 10,
            architect: String::new(),
            advisor: "Advise only.".to_owned(),
        };
        let view_adv_only = GlobalRulesView {
            architect_archive: Some(adv_only),
            ..rules_view("", &[(MemberRole::Architect, "Unified.")])
        };
        let shown_adv = global_rules(&view_adv_only, Some(architect));
        assert!(shown_adv.contains("Global rules for architect (Architect / Advisor) · 8 of 2500 bytes\nUnified.\n"));
        assert!(shown_adv.contains("\nadvisor, as it was · 12 bytes\nAdvise only.\n"), "{shown_adv}");
        assert!(!shown_adv.contains("architect, as it was"), "{shown_adv}");
    }

    /// A seat or a task given before `advisor` became part of the Architect / Advisor reads as
    /// `architect`, with what it was given as beside it, never as a role of its own.
    #[test]
    fn a_seat_and_a_task_given_as_advisor_read_as_architect_with_provenance() {
        let legacy = MemberView { stored_role: Some(MemberRole::Advisor), ..plain("ad1", MemberRole::Architect) };
        let route = RouteView {
            role: MemberRole::Architect,
            tier: Some(cf_proto::Tier::Standard),
            asked: None,
            stored_role: Some(MemberRole::Advisor),
        };
        let lined = TaskView {
            id: "T-2".to_owned(),
            title: "Compare".to_owned(),
            state: TaskState::Lined,
            assignee: None,
            assignee_role: None,
            routed: Some(route),
            slot_wait: Some(cf_proto::SlotWait::Empty),
            parent_feature_id: None,
            needs: None,
            result: None,
            ..a_task()
        };
        let view = BoardView {
            members: vec![plain("chief", MemberRole::Chief), legacy, plain("ar1", MemberRole::Architect)],
            tasks: vec![lined.clone()],
            ..a_board()
        };
        for reader in [None, Some(MemberRole::Chief)] {
            let text = board_for(&view, reader, Channel::Cli);
            assert!(text.contains("  ad1  standard architect (added as advisor)  "), "{text}");
            assert!(text.contains("  ar1  standard architect  "), "{text}");
            assert!(!text.contains("standard advisor"), "{text}");
        }
        let shown = reply(&BoardReply::Task { task: lined.clone() });
        assert!(
            shown.contains(
                "It waits for the standard architect slot: no team member holds this slot yet. \
                 It goes to the slot's member as soon as one is added. It was given as advisor, now part of architect."
            ),
            "{shown}"
        );
        // Given to a member: the route says who took it, and what it was given as.
        let given = reply(&BoardReply::Task {
            task: TaskView { state: TaskState::Working, assignee: Some("ad1".to_owned()), slot_wait: None, ..lined },
        });
        assert!(
            given.contains(
                "Given by role and tier to ad1, a standard architect. It was given as advisor, now part of architect."
            ),
            "{given}"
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

    /// `BC-01`: a call that failed is said to the person as ever, to a team member with its
    /// code, and as `--json` as one object with its code and, for a genuine refusal, the host's.
    #[test]
    fn a_failed_call_is_said_with_its_code_to_a_member_and_as_json() {
        use crate::catalog::CatalogError;
        let refused = crate::CallError::from_host("not-found", "no task T-9 on this board".to_owned()).tool_error();
        assert_eq!(call_failed(&refused, false, false), "cf4: no task T-9 on this board\n");
        assert_eq!(call_failed(&refused, true, false), "cf4: [BOARD_REFUSED] no task T-9 on this board\n");
        for member in [false, true] {
            let said: serde_json::Value = serde_json::from_str(&call_failed(&refused, member, true)).unwrap();
            assert_eq!(
                said,
                serde_json::json!({"error": {"code": "BOARD_REFUSED", "hostCode": "not-found", "message": "no task T-9 on this board"}})
            );
        }
        let route = crate::CallError::from_host("peer-unverified", "rg-SECRET /Users/someone".to_owned()).tool_error();
        let said = call_failed(&route, true, false);
        assert!(said.starts_with("cf4: [PEER_UNVERIFIED] the board could not confirm"), "{said}");
        let said: serde_json::Value = serde_json::from_str(&call_failed(&route, false, true)).unwrap();
        assert_eq!(said["error"]["code"], CatalogError::PEER_UNVERIFIED);
        assert!(said["error"].get("hostCode").is_none(), "{said}");
        for said in [call_failed(&route, false, false), call_failed(&route, true, true)] {
            assert!(!said.contains("SECRET") && !said.contains("/Users/someone"), "{said}");
        }
    }

    const BOARD_LINK_STATES: [BoardLinkState; 8] = [
        BoardLinkState::Connecting,
        BoardLinkState::AwaitingReceipt,
        BoardLinkState::PromptHeld,
        BoardLinkState::Unverified,
        BoardLinkState::Lost,
        BoardLinkState::Restarting,
        BoardLinkState::EndUnconfirmed,
        BoardLinkState::RestartFailed,
    ];
    const BOARD_LINK_ACTIONS: [BoardLinkAction; 4] = [
        BoardLinkAction::None,
        BoardLinkAction::BoardRestartsWhenSafe,
        BoardLinkAction::PersonStopThenStart,
        BoardLinkAction::PersonInspect,
    ];
    /// When an entry came to its state: never said, so never a countdown.
    const BOARD_LINK_SINCE_MS: u64 = 1_765_500_123_456;

    fn a_board_link(task: Option<&str>, state: BoardLinkState, action: BoardLinkAction) -> BoardLinkView {
        BoardLinkView { task: task.map(str::to_owned), state, since_ms: BOARD_LINK_SINCE_MS, action }
    }

    const NO_SCREEN: &str = "no screen is available; check this member's status and holds on the Board";
    const NO_SCREEN_FOR_AN_AGENT: &str =
        "no screen is available; only the user can check this member's status and holds on the Board";

    /// A terminal with a pane, running or ended with its last screen kept.
    fn a_terminal(task: Option<&str>, running: bool, held: Option<String>) -> cf_proto::TerminalView {
        cf_proto::TerminalView {
            task: task.map(str::to_owned),
            pane_id: format!("pane-{}", task.unwrap_or("own")),
            running,
            status: None,
            held,
            moving_to: None,
        }
    }

    /// `name`, with a terminal of another task's that has a pane, and `task`'s own (a standing
    /// seat's: none) where there is a `screen` of it.
    fn with_screen(name: &str, task: Option<&str>, screen: bool) -> MemberView {
        let mut terminals = vec![a_terminal(Some("T-77"), true, None)];
        terminals.extend(screen.then(|| a_terminal(task, false, None)));
        MemberView { terminals, ..a_member(name, MemberRole::Worker) }
    }

    /// `BC-13`, `BC-A25`: every state and action of a terminal's board link, in the person's
    /// words and in a team member's. Each state has words of its own; the action is said only
    /// as typed, the board's restart only of a lost link, and what only the person can do with
    /// the person's commands, or to a member as the user's, with none of them. A screen is named
    /// only where that terminal has one: another task's beside it is not its own.
    #[test]
    fn board_link_words() {
        let agent = Reader::of(Some(MemberRole::Chief), Channel::Mcp);
        let restart = "the board starts its terminal again on the same task once, when nothing is in flight";
        let mut state_words = std::collections::BTreeSet::new();
        for state in BOARD_LINK_STATES {
            for action in BOARD_LINK_ACTIONS {
                for task in [Some("T-9"), None] {
                    let link = a_board_link(task, state, action);
                    let said = board_link_state_words(&link);
                    state_words.insert(board_link_state_words(&a_board_link(Some("T-9"), state, action)));
                    for (reader, screen) in
                        [(Reader::PERSON, true), (Reader::PERSON, false), (agent, true), (agent, false)]
                    {
                        let words = super::board_link_words(&link, &with_screen("w3", task, screen), reader);
                        let case =
                            format!("{state:?} {action:?} {task:?} person={} screen={screen}: {words}", reader.person);
                        assert!(words.starts_with(&said), "{case}");
                        assert_eq!(said.contains(" on T-9"), task.is_some(), "{case}");
                        // Nothing ticks, and nothing is claimed that is not known.
                        assert!(!words.contains("1765500123456") && !words.contains(" ago"), "{case}");
                        assert!(!words.contains("left") && !words.contains("ended"), "{case}");
                        assert!(!words.contains("still"), "{case}");
                        let action_words = words.strip_prefix(&said).unwrap();
                        match action {
                            BoardLinkAction::None => assert_eq!(action_words, "", "{case}"),
                            BoardLinkAction::BoardRestartsWhenSafe if state == BoardLinkState::Lost => {
                                assert_eq!(action_words, format!(" · {restart}"), "{case}");
                            }
                            // Never promised before it may happen.
                            BoardLinkAction::BoardRestartsWhenSafe => assert_eq!(action_words, "", "{case}"),
                            BoardLinkAction::PersonStopThenStart if reader.person => assert_eq!(
                                action_words,
                                " · run cf4 team stop w3 to stop all its terminals. Run cf4 team start w3 only after \
                                 the board confirms all have stopped",
                                "{case}"
                            ),
                            BoardLinkAction::PersonStopThenStart => assert_eq!(
                                action_words,
                                " · only the user can stop all its terminals and start it again after the board \
                                 confirms all have stopped",
                                "{case}"
                            ),
                            BoardLinkAction::PersonInspect if !screen => {
                                let said = if reader.person { NO_SCREEN } else { NO_SCREEN_FOR_AN_AGENT };
                                assert_eq!(action_words, format!(" · {said}"), "{case}");
                            }
                            BoardLinkAction::PersonInspect if reader.person => {
                                let screen = match task {
                                    Some(task) => format!("cf4 screen w3 {task}"),
                                    None => "cf4 screen w3".to_owned(),
                                };
                                let look = if state == BoardLinkState::PromptHeld { "check its prompt" } else { "see" };
                                assert_eq!(action_words, format!(" · {look}: {screen}"), "{case}");
                            }
                            BoardLinkAction::PersonInspect => {
                                assert_eq!(action_words, " · only the user can inspect the terminal", "{case}");
                            }
                        }
                        if !reader.person {
                            assert!(!words.contains("cf4 "), "{case}");
                        }
                        if action != BoardLinkAction::BoardRestartsWhenSafe {
                            assert!(!words.contains(restart), "{case}");
                        }
                    }
                }
            }
        }
        assert_eq!(state_words.len(), BOARD_LINK_STATES.len(), "{state_words:?}");
        let w3 = with_screen("w3", Some("T-9"), true);
        let said =
            |state, action, reader| super::board_link_words(&a_board_link(Some("T-9"), state, action), &w3, reader);
        assert_eq!(said(BoardLinkState::Lost, BoardLinkAction::None, Reader::PERSON), "board link lost on T-9");
        assert_eq!(
            said(BoardLinkState::Lost, BoardLinkAction::BoardRestartsWhenSafe, agent),
            format!("board link lost on T-9 · {restart}")
        );
        assert_eq!(
            said(BoardLinkState::PromptHeld, BoardLinkAction::PersonInspect, Reader::PERSON),
            "board link held on T-9: the board typed its first message but did not enter it · check its prompt: cf4 \
             screen w3 T-9"
        );
        assert_eq!(
            said(BoardLinkState::Unverified, BoardLinkAction::PersonInspect, agent),
            "board link unverified on T-9: its board tools have not connected since its first message (not proof of \
             failure) · only the user can inspect the terminal"
        );
        assert_eq!(
            said(BoardLinkState::EndUnconfirmed, BoardLinkAction::PersonStopThenStart, Reader::PERSON),
            "board link restart held on T-9: its previous terminal could not be confirmed stopped · run cf4 team \
             stop w3 to stop all its terminals. Run cf4 team start w3 only after the board confirms all have stopped"
        );
        assert_eq!(
            said(BoardLinkState::AwaitingReceipt, BoardLinkAction::None, Reader::PERSON),
            "board link connected on T-9: its first message is not read yet"
        );
        assert_eq!(said(BoardLinkState::Connecting, BoardLinkAction::None, agent), "board link connecting on T-9");
    }

    const UNSENT: &str = "you have unsent text in its terminal";

    /// What the host puts first in `held` for each entry it makes, word for word as its own
    /// tests have it, of `member`'s terminal for `task`.
    fn host_reasons(member: &str, task: Option<&str>, person: bool) -> [(BoardLinkState, BoardLinkAction, String); 8] {
        use BoardLinkAction as Action;
        use BoardLinkState as Shown;
        let screen = task.map_or_else(|| format!("cf4 screen {member}"), |task| format!("cf4 screen {member} {task}"));
        let (stop, see, check) = if person {
            (
                format!(
                    "run cf4 team stop {member} to stop all its terminals. Run cf4 team start {member} only after the \
                     board confirms all have stopped"
                ),
                format!("see: {screen}"),
                format!("check its prompt: {screen}"),
            )
        } else {
            let look = "only the user can inspect the terminal".to_owned();
            let stop = "only the user can stop all its terminals and start it again after the board confirms all have \
                        stopped";
            (stop.to_owned(), look.clone(), look)
        };
        [
            (Shown::Connecting, Action::None, "board link connecting".to_owned()),
            (
                Shown::AwaitingReceipt,
                Action::None,
                "board link connected; its first message is not read yet".to_owned(),
            ),
            (
                Shown::PromptHeld,
                Action::PersonInspect,
                format!("the board typed its first message but did not enter it; {check}"),
            ),
            (
                Shown::Unverified,
                Action::PersonInspect,
                format!("its board tools have not connected since its first message (not proof of failure); {see}"),
            ),
            (Shown::Lost, Action::PersonInspect, format!("board link lost; {see}")),
            (Shown::Restarting, Action::None, "board link restarting; its terminal is being started again".to_owned()),
            (
                Shown::EndUnconfirmed,
                Action::PersonStopThenStart,
                format!("board link restart held; its previous terminal could not be confirmed stopped; {stop}"),
            ),
            (Shown::RestartFailed, Action::PersonInspect, format!("board link restart failed; {see}")),
        ]
    }

    /// `BC-13`: the link's reason at the head of `held` is not said beside its typed entry, and
    /// the terminal's own reason after it is always kept. A `held` with any other head is kept
    /// whole, and so is one with no entry. A link connecting, waiting for its first read, or
    /// being started again does not make a working member "held".
    #[test]
    fn board_link_words_leave_held_its_own_reason() {
        let agent = Reader::of(Some(MemberRole::Lead), Channel::Cli);
        for reader in [Reader::PERSON, agent] {
            for (state, action, reason) in host_reasons("w1", Some("T-1"), reader.person) {
                let link = a_board_link(Some("T-1"), state, action);
                let w1 = with_screen("w1", Some("T-1"), true);
                let own = |held: &str| held_beside_link(Some(held), Some(&link), &w1, reader).map(str::to_owned);
                assert_eq!(own(&reason), None, "{reason}");
                assert_eq!(own(&format!("{reason}; {UNSENT}")).as_deref(), Some(UNSENT), "{reason}");
                // Not the host's words for this entry: nothing of it is dropped.
                let older = "board link lost; stop it, then start it: cf4 team stop w1, then cf4 team start w1";
                for other in [UNSENT.to_owned(), format!("{reason}x"), format!("now {reason}"), older.to_owned()] {
                    assert_eq!(own(&other), Some(other.clone()));
                }
                assert_eq!(held_beside_link(Some(&reason), None, &w1, reader), Some(reason.as_str()));
                assert_eq!(held_beside_link(None, Some(&link), &w1, reader), None);

                let mut member = MemberView { cooldown_reason: None, ..w1 };
                member.board_links = Some(vec![link]);
                member.held = Some(reason.clone());
                let task = TaskView { state: TaskState::Working, ..a_task() };
                let neutral = action == BoardLinkAction::None;
                let status = member_status(&member, &[&task], reader, 0);
                assert!(status.starts_with(if neutral { "busy on T-1" } else { "held on T-1" }), "{state:?}: {status}");
                member.held = Some(format!("{reason}; {UNSENT}"));
                let status = member_status(&member, &[&task], reader, 0);
                assert!(status.starts_with("held on T-1"), "{state:?}: {status}");
            }
        }
    }

    /// `BC-13`, `BC-A25`: each of the eight states, on the line of a member's one terminal, of a
    /// standing seat's, and of a task's terminal beside a healthy sibling's: its entry is said
    /// once, what the terminal's own `held` says is kept beside it and said once, and the link's
    /// reason is not said again from `held`.
    #[test]
    fn board_link_words_say_each_state_once_on_every_line() {
        let terminal = |id: &str, held: Option<String>| a_terminal(Some(id), true, held);
        let task = |id: &str| TaskView {
            id: id.to_owned(),
            state: TaskState::Working,
            assignee: Some("w1".to_owned()),
            ..a_task()
        };
        for person in [true, false] {
            let reader = if person { Reader::PERSON } else { Reader::of(Some(MemberRole::Lead), Channel::Mcp) };
            // Whose line it is, how it begins, and of which task.
            for (name, line, of) in
                [("w1", "  w1  ", Some("T-1")), ("chief", "  chief  ", None), ("w1", "    T-2's", Some("T-2"))]
            {
                let cases = host_reasons(name, of, person);
                assert_eq!(cases.clone().map(|(state, ..)| state), BOARD_LINK_STATES);
                for (state, action, reason) in cases {
                    for own in [None, Some(UNSENT)] {
                        let link = a_board_link(of, state, action);
                        let held = Some(own.map_or_else(|| reason.clone(), |own| format!("{reason}; {own}")));
                        let role = if of.is_some() { MemberRole::Worker } else { MemberRole::Chief };
                        let mut member = MemberView {
                            board_links: Some(vec![link.clone()]),
                            cooldown_reason: None,
                            held: held.clone(),
                            ..a_member(name, role)
                        };
                        let mut tasks = vec![task("T-1")];
                        if of == Some("T-1") {
                            member.terminals = vec![terminal("T-1", held)];
                        } else if of == Some("T-2") {
                            // The member's own `held` is its first terminal's, which has none.
                            member.held = None;
                            member.terminals = vec![terminal("T-1", None), terminal("T-2", held)];
                            tasks.push(task("T-2"));
                        } else {
                            member.terminals = vec![a_terminal(None, true, held)];
                        }
                        let view = BoardView { members: vec![member], tasks, ..a_board() };
                        let text =
                            if person { board(&view) } else { board_for(&view, Some(MemberRole::Lead), Channel::Mcp) };
                        let case = format!("{state:?} {of:?} {own:?} person={person}: {text}");
                        let its = text.lines().find(|said| said.starts_with(line)).expect("its line");
                        let words = super::board_link_words(&link, &view.members[0], reader);
                        let want = own.map_or_else(|| format!("  {words}"), |own| format!("  held: {own}  {words}"));
                        assert!(its.ends_with(&want), "{case}");
                        assert_eq!(text.matches(&words).count(), 1, "{case}");
                        assert_eq!(text.matches("  held: ").count(), usize::from(own.is_some()), "{case}");
                        assert!(!text.contains(&format!("held: {reason}")), "{case}");
                    }
                }
            }
        }
    }

    const NOT_CONNECTED: &str = "its board tools have not connected since its first message (not proof of failure)";

    /// `BC-13`: with no screen of a lost, unverified or failed terminal's own, the board sends nobody to one:
    /// of the first task and of one that is not, and of a standing seat, beside another task's
    /// terminal that has a pane, and beside one whose end is awaited, which keeps its own words.
    /// What the terminal says of itself is said once, from today's host and from one that still
    /// names the screen there is not. With a screen, running or kept, all is as it was.
    #[test]
    fn board_link_words_name_a_screen_only_where_there_is_one() {
        use BoardLinkAction as Action;
        use BoardLinkState as Shown;
        let why = "codex is not installed";
        let task = |id: &str| TaskView { id: id.to_owned(), state: TaskState::Working, ..a_task() };
        for person in [true, false] {
            let reader = if person { Reader::PERSON } else { Reader::of(Some(MemberRole::Lead), Channel::Mcp) };
            let none = if person { NO_SCREEN } else { NO_SCREEN_FOR_AN_AGENT };
            // Its state as its entry says it, after the word and its task too, and as `held` leads.
            for (state, word, more, head) in [
                (Shown::Lost, "lost", String::new(), "board link lost"),
                (Shown::Unverified, "unverified", format!(": {NOT_CONNECTED}"), NOT_CONNECTED),
                (Shown::RestartFailed, "restart failed", String::new(), "board link restart failed"),
            ] {
                for (name, role, of, beside) in [
                    ("w1", MemberRole::Worker, Some("T-1"), Some("T-2")),
                    ("w1", MemberRole::Worker, Some("T-2"), Some("T-1")),
                    ("chief", MemberRole::Chief, None, None),
                ] {
                    let look = match (person, of) {
                        (false, _) => "only the user can inspect the terminal".to_owned(),
                        (true, Some(task)) => format!("see: cf4 screen {name} {task}"),
                        (true, None) => format!("see: cf4 screen {name}"),
                    };
                    let on = of.map_or_else(String::new, |task| format!(" on {task}"));
                    let is_first = of != Some("T-2");
                    for (screen, older, awaited) in [
                        (None, false, false),
                        (None, true, false),
                        (None, false, true),
                        (None, true, true),
                        (Some(false), false, false),
                        (Some(true), false, false),
                    ] {
                        if awaited && beside.is_none() {
                            continue;
                        }
                        // What the host puts first in that terminal's `held`, and its own after it.
                        let said = if screen.is_some() || older { look.as_str() } else { none };
                        let held = Some(format!("{head}; {said}; {why}"));
                        let mut links = vec![a_board_link(of, state, Action::PersonInspect)];
                        let mut terminals = Vec::new();
                        terminals.extend(screen.map(|running| a_terminal(of, running, held.clone())));
                        match beside {
                            Some(beside) if awaited => links.push(a_board_link(
                                Some(beside),
                                Shown::EndUnconfirmed,
                                Action::PersonStopThenStart,
                            )),
                            Some(beside) => terminals.push(a_terminal(Some(beside), true, None)),
                            None => {}
                        }
                        links.sort_by(|a, b| a.task.cmp(&b.task));
                        terminals.sort_by(|a, b| a.task.cmp(&b.task));
                        let member = MemberView {
                            held: held.filter(|_| is_first),
                            board_links: Some(links),
                            terminals,
                            cooldown_reason: None,
                            running: false,
                            ..a_member(name, role)
                        };
                        let tasks = if of.is_some() { vec![task("T-1"), task("T-2")] } else { Vec::new() };
                        let text = board_as(&BoardView { members: vec![member], tasks, ..a_board() }, reader, 0);
                        let case = format!("{of:?} screen={screen:?} older={older} awaited={awaited}: {text}");

                        let action = if screen.is_some() { look.as_str() } else { none };
                        let words = format!("  board link {word}{on}{more} · {action}");
                        assert_eq!(text.matches(&words).count(), 1, "{case}");
                        assert_eq!(text.matches(&format!("board link {word}")).count(), 1, "{case}");
                        assert_eq!(text.matches(NOT_CONNECTED).count(), usize::from(!more.is_empty()), "{case}");
                        assert_eq!(text.contains("no screen is available"), screen.is_none(), "{case}");
                        // A terminal that is not the first, and has no pane, has no `held` to say.
                        // The first's is the member's too: said there again where it has a line.
                        let has_held = is_first || screen.is_some();
                        let also_on_its_line = is_first && screen.is_some() && beside.is_some();
                        let times = usize::from(has_held) + usize::from(also_on_its_line);
                        assert_eq!(text.matches(why).count(), times, "{case}");
                        assert_eq!(text.contains(&format!("  held: {why}  board link ")), has_held, "{case}");
                        // No other command comes with it: only the awaited one's stop and start.
                        assert_eq!(text.matches("cf4 team ").count(), usize::from(person && awaited) * 2, "{case}");
                        assert_eq!(text.contains("board link restart held"), awaited, "{case}");
                        assert!(person || !text.contains("cf4 "), "{case}");
                    }
                }
            }
        }
    }

    /// `BC-13`: a later task's terminal that is lost, or not verified, and has no pane, beside its
    /// member's first that works, and another member's in the same state that has one. The entry is
    /// of that member and that task, and sends nobody to the sibling's screen. The sibling's own
    /// reason stays the sibling's. No restart, retry or Resume is promised, a Start is not advised,
    /// and one not verified is not said to be lost or to have failed.
    #[test]
    fn a_later_terminal_with_no_screen_is_said_as_itself_beside_its_sibling() {
        use BoardLinkAction as Action;
        use BoardLinkState as Shown;
        let task = |id: &str, assignee: &str| TaskView {
            id: id.to_owned(),
            state: TaskState::Working,
            assignee: Some(assignee.to_owned()),
            ..a_task()
        };
        for person in [true, false] {
            let reader = if person { Reader::PERSON } else { Reader::of(Some(MemberRole::Lead), Channel::Mcp) };
            let (none, runs, look) = if person {
                (NO_SCREEN, "reports nothing; see: cf4 screen", "see: cf4 screen w2 T-3")
            } else {
                (NO_SCREEN_FOR_AN_AGENT, "reports nothing", "only the user can inspect the terminal")
            };
            let runs = |name: &str| if person { format!("{runs} {name}") } else { runs.to_owned() };
            for (state, word, more, head) in [
                (Shown::Lost, "lost", String::new(), "board link lost"),
                (Shown::Unverified, "unverified", format!(": {NOT_CONNECTED}"), NOT_CONNECTED),
            ] {
                for own in [None, Some(UNSENT)] {
                    // As the host has it: the member's summary is of its first terminal, T-1's.
                    let first = a_terminal(Some("T-1"), true, own.map(str::to_owned));
                    let w1 = MemberView {
                        pane_id: Some(first.pane_id.clone()),
                        running: true,
                        held: first.held.clone(),
                        terminals: vec![first],
                        board_links: Some(vec![a_board_link(Some("T-2"), state, Action::PersonInspect)]),
                        cooldown_reason: None,
                        ..a_member("w1", MemberRole::Worker)
                    };
                    let its = a_terminal(Some("T-3"), true, Some(format!("{head}; {look}")));
                    let w2 = MemberView {
                        pane_id: Some(its.pane_id.clone()),
                        running: true,
                        held: its.held.clone(),
                        terminals: vec![its],
                        board_links: Some(vec![a_board_link(Some("T-3"), state, Action::PersonInspect)]),
                        cooldown_reason: None,
                        ..a_member("w2", MemberRole::Worker)
                    };
                    let tasks = vec![task("T-1", "w1"), task("T-2", "w1"), task("T-3", "w2")];
                    let text = board_as(&BoardView { members: vec![w1, w2], tasks, ..a_board() }, reader, 0);
                    let team = text.split_once("Team\n").unwrap().1.split_once("Tasks\n").unwrap().0;
                    // Its sibling alone is why the member is held, or not.
                    let (is, held) = match own {
                        Some(own) => ("held", format!("held: {own}  ")),
                        None => ("busy", String::new()),
                    };
                    let want = format!(
                        "  w1  standard worker  pi  {is} on T-1, T-2 ({})  {held}board link {word} on T-2{more} · {none}\n  \
                         w2  standard worker  pi  held on T-3 ({})  board link {word} on T-3{more} · {look}\n",
                        runs("w1"),
                        runs("w2"),
                    );
                    assert_eq!(team, want, "person={person}");
                    let said = team.to_lowercase();
                    for never in ["starts its terminal again", "restart", "retry", "resume", "cf4 team", "cf4 project"]
                    {
                        assert!(!said.contains(never), "{never}: {team}");
                    }
                    for another in ["cf4 screen w1 T-1", "cf4 screen w1 T-2"] {
                        assert!(!team.contains(another), "{another}: {team}");
                    }
                    if state == Shown::Unverified {
                        let rest = said.replace("not proof of failure", "");
                        assert!(!rest.contains("lost") && !rest.contains("fail"), "{team}");
                    }
                    assert!(person || !team.contains("cf4 "), "{team}");
                }
            }
        }
    }

    /// `BC-13`, `B8`: the host keeps a member's summary (`pane_id`, `running`, `status`, `held`) of
    /// its first terminal, its oldest task's, also once that terminal's pane is gone, and lists in
    /// `terminals` only those that have one. A later task's terminal that is then the only one
    /// listed is not the one the member's line says: it has a line of its own, with its own
    /// status, `held` and board link, said once, as it had beside the first. The first's link
    /// stays on the member's line and names no screen. The shapes are made here as the host's
    /// `member_view` makes them (its words from the same `board_link_reason`), for the person and
    /// for a team member, from today's host and from one that sends no entries; no host is run.
    #[test]
    fn a_later_terminal_left_alone_after_the_first_is_removed_keeps_its_own_line() {
        use BoardLinkAction as Action;
        use BoardLinkState as Shown;
        #[derive(Debug, Clone, Copy, PartialEq, Eq)]
        enum Second {
            Unsent,
            Exited,
            Status,
            Linked,
        }
        let task = |id: &str| TaskView {
            id: id.to_owned(),
            state: TaskState::Working,
            assignee: Some("w1".to_owned()),
            ..a_task()
        };
        let tasks = || vec![task("T-1"), task("T-2")];
        let team_of = |text: &str| text.split_once("Team\n").unwrap().1.split_once("Tasks\n").unwrap().0.to_owned();
        let stop = |person: bool| {
            if person {
                "run cf4 team stop w1 to stop all its terminals. Run cf4 team start w1 only after the board confirms \
                 all have stopped"
            } else {
                "only the user can stop all its terminals and start it again after the board confirms all have stopped"
            }
        };
        for person in [true, false] {
            let reader = if person { Reader::PERSON } else { Reader::of(Some(MemberRole::Lead), Channel::Mcp) };
            let none = if person { NO_SCREEN } else { NO_SCREEN_FOR_AN_AGENT };
            let (reports, check) = if person {
                ("reports nothing; see: cf4 screen w1 T-2", "check its prompt: cf4 screen w1 T-2")
            } else {
                ("reports nothing", "only the user can inspect the terminal")
            };
            for (first_state, first_action, first_words) in [
                (Shown::Lost, Action::PersonInspect, format!("board link lost on T-1 · {none}")),
                (
                    Shown::Unverified,
                    Action::PersonInspect,
                    format!("board link unverified on T-1: {NOT_CONNECTED} · {none}"),
                ),
                // As the host's own test has it: the first's end is awaited, and it has no pane.
                (
                    Shown::EndUnconfirmed,
                    Action::PersonStopThenStart,
                    format!(
                        "board link restart held on T-1: its previous terminal could not be confirmed stopped · {}",
                        stop(person)
                    ),
                ),
            ] {
                let guarded = first_state == Shown::EndUnconfirmed;
                let first_link = a_board_link(Some("T-1"), first_state, first_action);
                for second in [Second::Unsent, Second::Exited, Second::Status, Second::Linked] {
                    let exited = match (guarded, person) {
                        (true, _) => "terminal exited while T-2 is in progress".to_owned(),
                        (false, true) => {
                            "terminal exited while T-2 is in progress; restart with: cf4 team start w1".to_owned()
                        }
                        (false, false) => {
                            "terminal exited while T-2 is in progress; a message to @w1 about T-2 restarts it"
                                .to_owned()
                        }
                    };
                    let (running, status, own) = match second {
                        Second::Unsent | Second::Linked => (true, None, Some(UNSENT.to_owned())),
                        Second::Exited => (false, None, Some(exited.clone())),
                        Second::Status => (true, Some(osc(ProgramState::Blocked, Some("approve the edit"))), None),
                    };
                    let second_link = (second == Second::Linked)
                        .then(|| a_board_link(Some("T-2"), Shown::PromptHeld, Action::PersonInspect));
                    // The host's: its board link's reason first, naming the screen it has, then its own.
                    let second_held = match (&second_link, &own) {
                        (Some(link), own) => {
                            let reason = board_link_reason(link, "w1", person, true);
                            Some(own.as_ref().map_or_else(|| reason.clone(), |own| format!("{reason}; {own}")))
                        }
                        (None, own) => own.clone(),
                    };
                    let second_terminal = cf_proto::TerminalView {
                        status: status.clone(),
                        ..a_terminal(Some("T-2"), running, second_held.clone())
                    };
                    for entries in [true, false] {
                        let links: Vec<BoardLinkView> =
                            [Some(first_link.clone()), second_link.clone()].into_iter().flatten().collect();
                        let board_links = entries.then_some(links);
                        let case = format!("person={person} {first_state:?} {second:?} entries={entries}");
                        let render = |member: MemberView| {
                            let view = BoardView { members: vec![member], tasks: tasks(), ..a_board() };
                            team_of(&board_as(&view, reader, 0))
                        };

                        // T-2's own line, as it is beside the first and once it is alone.
                        let its_held = if entries { own.clone() } else { second_held.clone() };
                        let mut second_line = format!(
                            "    T-2's terminal: {}",
                            match second {
                                Second::Status => "blocked: approve the edit",
                                // Listed with its pane, and not running: it ended, its last screen kept.
                                Second::Exited => "ended",
                                Second::Unsent | Second::Linked => reports,
                            }
                        );
                        if let Some(held) = &its_held {
                            let _ = write!(second_line, "  held: {held}");
                        }
                        if entries && second == Second::Linked {
                            let _ = write!(
                                second_line,
                                "  board link held on T-2: the board typed its first message but did not enter it \
                                 · {check}"
                            );
                        }
                        second_line.push('\n');

                        // Before: T-1's terminal runs, with a screen; both have a line of their own.
                        if !guarded {
                            let first_held = Some(board_link_reason(&first_link, "w1", person, true));
                            let first = a_terminal(Some("T-1"), true, first_held.clone());
                            let before = render(MemberView {
                                pane_id: Some(first.pane_id.clone()),
                                running: true,
                                held: first_held,
                                terminals: vec![first, second_terminal.clone()],
                                board_links: board_links.clone(),
                                cooldown_reason: None,
                                ..a_member("w1", MemberRole::Worker)
                            });
                            assert!(before.contains(&second_line), "{case}: {before}");
                            assert!(before.contains("\n    T-1's terminal: "), "{case}: {before}");
                        }

                        // After: T-1's pane is gone; the member's summary is still T-1's, with
                        // no pane, nothing running, no status, and its link's reason with no screen.
                        let after = render(MemberView {
                            pane_id: None,
                            running: false,
                            status: None,
                            held: Some(board_link_reason(&first_link, "w1", person, false)),
                            terminals: vec![second_terminal.clone()],
                            board_links,
                            cooldown_reason: None,
                            ..a_member("w1", MemberRole::Worker)
                        });
                        let first_said = if entries {
                            first_words.clone()
                        } else {
                            format!("held: {}", board_link_reason(&first_link, "w1", person, false))
                        };
                        let want = format!("  w1  standard worker  pi  held on T-1, T-2  {first_said}\n{second_line}");
                        assert_eq!(after, want, "{case}");

                        // Each thing is said once, of its own terminal; no screen of the first's.
                        if entries {
                            let links_said = 1 + usize::from(second == Second::Linked);
                            assert_eq!(after.matches(" · ").count(), links_said, "{case}: {after}");
                            assert_eq!(after.matches("board link ").count(), links_said, "{case}: {after}");
                        }
                        if let Some(own) = &own {
                            assert_eq!(after.matches(own.as_str()).count(), 1, "{case}: {after}");
                        }
                        assert!(!after.contains("cf4 screen w1 T-1"), "{case}: {after}");
                        assert!(!after.contains("cf4 screen w1)") && !after.contains("cf4 screen w1\n"), "{case}");
                        // While an end is awaited, a Start is said only as the Stop's, and once.
                        if guarded {
                            assert_eq!(after.matches("cf4 team start").count(), usize::from(person), "{case}: {after}");
                        }
                        assert!(person || !after.contains("cf4 "), "{case}: {after}");
                    }
                }
            }

            // Controls: the one task terminal listed is the one the member's line says.
            let only_line = |member: MemberView, tasks: Vec<TaskView>| {
                let view = BoardView { members: vec![member], tasks, ..a_board() };
                let team = team_of(&board_as(&view, reader, 0));
                assert!(!team.contains("'s terminal: "), "person={person}: {team}");
                assert_eq!(team.matches(UNSENT).count(), 1, "person={person}: {team}");
                team
            };
            // Only the first is listed (T-2 has no pane): its own reasons are the member's.
            let first = a_terminal(Some("T-1"), true, Some(UNSENT.to_owned()));
            let team = only_line(
                MemberView {
                    pane_id: Some(first.pane_id.clone()),
                    held: first.held.clone(),
                    terminals: vec![first.clone()],
                    board_links: Some(vec![a_board_link(Some("T-2"), Shown::Lost, Action::PersonInspect)]),
                    cooldown_reason: None,
                    ..a_member("w1", MemberRole::Worker)
                },
                tasks(),
            );
            assert!(team.contains(&format!("  held: {UNSENT}  board link lost on T-2 · {none}\n")), "{team}");
            // One task, one terminal (`B8`).
            only_line(
                MemberView {
                    pane_id: Some(first.pane_id.clone()),
                    held: first.held.clone(),
                    terminals: vec![first],
                    cooldown_reason: None,
                    ..a_member("w1", MemberRole::Worker)
                },
                vec![task("T-1")],
            );
            // A standing seat's own terminal, which has no task.
            let own = a_terminal(None, true, Some(UNSENT.to_owned()));
            only_line(
                MemberView {
                    pane_id: Some(own.pane_id.clone()),
                    held: own.held.clone(),
                    terminals: vec![own],
                    cooldown_reason: None,
                    ..a_member("chief", MemberRole::Chief)
                },
                Vec::new(),
            );

            // Only an ended pane's line says it ended: one of a member the person stopped says
            // so, and the member's own summary still says a start that is under way.
            let ended = a_terminal(Some("T-2"), false, None);
            let stopped = MemberView {
                pane_id: None,
                running: false,
                stopped: true,
                terminals: vec![ended.clone()],
                cooldown_reason: None,
                ..a_member("w1", MemberRole::Worker)
            };
            let view = BoardView { members: vec![stopped], tasks: tasks(), ..a_board() };
            let team = team_of(&board_as(&view, reader, 0));
            assert!(team.contains("  paused on T-1, T-2 (paused by person)"), "person={person}: {team}");
            assert!(team.ends_with("\n    T-2's terminal: paused by person\n"), "person={person}: {team}");
            let starting = MemberView {
                pane_id: None,
                running: false,
                terminals: Vec::new(),
                cooldown_reason: None,
                ..a_member("w1", MemberRole::Worker)
            };
            let view = BoardView { members: vec![starting], tasks: vec![task("T-1")], ..a_board() };
            let team = team_of(&board_as(&view, reader, 0));
            assert_eq!(team, "  w1  standard worker  pi  busy on T-1 (starting)\n", "person={person}");
        }
    }

    /// `BC-13`: only the very words of this link's reason are taken off `held`, with or without
    /// a screen: those that name a screen there is not are an older host's for the same entry.
    /// Those of another task's, another state's or another reader's are kept whole.
    #[test]
    fn an_older_hosts_screen_words_are_taken_off_only_word_for_word() {
        let agent = Reader::of(Some(MemberRole::Chief), Channel::Mcp);
        for reader in [Reader::PERSON, agent] {
            let (none, look) = if reader.person {
                (NO_SCREEN, "see: cf4 screen w1 T-1")
            } else {
                (NO_SCREEN_FOR_AN_AGENT, "only the user can inspect the terminal")
            };
            let link = a_board_link(Some("T-1"), BoardLinkState::Lost, BoardLinkAction::PersonInspect);
            let own = |held: &str, screen: bool| {
                let w1 = with_screen("w1", Some("T-1"), screen);
                held_beside_link(Some(held), Some(&link), &w1, reader).map(str::to_owned)
            };
            for said in [none, look] {
                let reason = format!("board link lost; {said}");
                assert_eq!(own(&reason, false), None);
                assert_eq!(own(&format!("{reason}; {UNSENT}"), false).as_deref(), Some(UNSENT));
                for other in [format!("{reason}x"), format!("now {reason}"), format!("{reason} {UNSENT}")] {
                    assert_eq!(own(&other, false), Some(other.clone()));
                }
            }
            assert_eq!(own(&format!("board link lost; {look}; {UNSENT}"), true).as_deref(), Some(UNSENT));
            for other in [
                "board link lost; see: cf4 screen w1 T-2".to_owned(),
                "board link lost; see: cf4 screen w1".to_owned(),
                format!("board link restart failed; {none}"),
                format!("board link restart failed; {look}"),
                "board link lost".to_owned(),
            ] {
                assert_eq!(own(&other, false), Some(other.clone()));
                assert_eq!(own(&other, true), Some(other.clone()));
            }
        }
    }

    /// `BC-13`: an older host's words for a terminal whose end is not confirmed are the same
    /// reason, and taken off `held` beside the entry: whole, of this member, to this reader, and of
    /// this entry's state and action. The terminal's own reason after them is always kept, and
    /// what to do is said once, in today's words.
    #[test]
    fn an_older_hosts_stop_words_are_taken_off_only_word_for_word() {
        use BoardLinkAction as Action;
        use BoardLinkState as Shown;
        let head = "board link restart held; its previous terminal could not be confirmed stopped";
        let for_person = |name: &str| {
            format!(
                "stop it, then start it: cf4 team stop {name}, then cf4 team start {name} (this stops all its \
                 terminals)"
            )
        };
        let for_agent = "only the user can stop it and start it".to_owned();
        let agent = Reader::of(Some(MemberRole::Lead), Channel::Mcp);
        for (reader, older, another_readers) in
            [(Reader::PERSON, for_person("w1"), &for_agent), (agent, for_agent.clone(), &for_person("w1"))]
        {
            for (task, screen) in [(Some("T-1"), false), (Some("T-1"), true), (None, false)] {
                let link = a_board_link(task, Shown::EndUnconfirmed, Action::PersonStopThenStart);
                let w1 = with_screen("w1", task, screen);
                let own = |held: &str, link: &BoardLinkView| {
                    held_beside_link(Some(held), Some(link), &w1, reader).map(str::to_owned)
                };
                let [.., (_, _, today), _] = host_reasons("w1", task, reader.person);
                for reason in [today, format!("{head}; {older}")] {
                    assert_eq!(own(&reason, &link), None);
                    for its in [UNSENT, "stopped by you", "one thing; and another"] {
                        assert_eq!(own(&format!("{reason}; {its}"), &link).as_deref(), Some(its), "{reason}");
                    }
                    for other in [format!("{reason}x"), format!("now {reason}"), format!("{reason} {UNSENT}")] {
                        assert_eq!(own(&other, &link), Some(other.clone()));
                    }
                    // Another entry's: nothing is taken for this one's.
                    for (state, action) in [
                        (Shown::Restarting, Action::None),
                        (Shown::RestartFailed, Action::PersonInspect),
                        (Shown::Lost, Action::PersonStopThenStart),
                        (Shown::EndUnconfirmed, Action::PersonInspect),
                    ] {
                        let other = a_board_link(task, state, action);
                        assert_eq!(own(&reason, &other).as_ref(), Some(&reason), "{state:?} {action:?}");
                    }
                }
                for other in [
                    // Another reader's, another member's, another state's, and half of it.
                    format!("{head}; {another_readers}"),
                    format!("{head}; {}", for_person("w2")),
                    format!("board link lost; {older}"),
                    older.clone(),
                    head.to_owned(),
                    format!("{head}; stop it, then start it: cf4 team stop w1, then cf4 team start w1"),
                ] {
                    assert_eq!(own(&other, &link), Some(other.clone()));
                }

                // On the board: today's words once, the terminal's own reason, and no more.
                let role = if task.is_some() { MemberRole::Worker } else { MemberRole::Lead };
                let member = MemberView {
                    held: Some(format!("{head}; {older}; {UNSENT}")),
                    board_links: Some(vec![link.clone()]),
                    cooldown_reason: None,
                    ..a_member("w1", role)
                };
                let words = super::board_link_words(&link, &member, reader);
                let tasks: Vec<_> =
                    task.map(|_| TaskView { state: TaskState::Working, ..a_task() }).into_iter().collect();
                let text = board_as(&BoardView { members: vec![member], tasks, ..a_board() }, reader, 0);
                assert!(text.contains(&format!("  held: {UNSENT}  {words}\n")), "{text}");
                assert_eq!(text.matches("only after the board confirms").count(), usize::from(reader.person), "{text}");
                assert!(!text.contains(&older) && !text.contains(head), "{text}");
                assert!(reader.person || !text.contains("cf4 "), "{text}");
            }
        }
    }

    /// `BC-13`, `QM-10`: while the end of one of a member's terminals is awaited, even of a task it
    /// holds no more, its held task's limit is said without the Start that tries it again, as a
    /// Start is of the whole member. What to do is said once, by the link; `held` is kept as the
    /// host sent it, and another member's line as ever. With no end awaited, the Start is said
    /// again. An older host's hold offers no Start at all (`QM-A26`).
    #[test]
    fn a_held_tasks_try_again_is_not_said_while_an_end_is_awaited() {
        use BoardLinkAction as Action;
        use BoardLinkState as Shown;
        let start = "cf4 team start w1";
        let held = |task: &str| LimitView {
            coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }),
            next: NextTry::AfterHeld { task: task.to_owned() },
            ..usage_limit(Some(task), today(14, 2))
        };
        let board_of = |links: Option<Vec<BoardLinkView>>, holds: bool, stopped: bool, reader| {
            // An older host's words: not this reader's to take apart.
            let held_words = stopped.then(|| "stopped by you; ask again".to_owned());
            let w1 = MemberView {
                board_links: links,
                stopped,
                held: held_words,
                limit: Some(held("T-1")),
                ..a_member("w1", MemberRole::Worker)
            };
            let w2 =
                MemberView { limit: Some(held("T-2")), cooldown_reason: None, ..a_member("w2", MemberRole::Worker) };
            let tasks = if holds { vec![TaskView { state: TaskState::Working, ..a_task() }] } else { Vec::new() };
            let members = vec![w1, w2, a_member("w3", MemberRole::Worker)];
            // A running project's: a paused one offers no Try again at all (`QM-A28`).
            let project = ProjectView { paused: false, ..a_board().project };
            let text = board_as(&BoardView { project, members, tasks, ..a_board() }, reader, NOW);
            let line = |name: &str| text.lines().find(|line| line.starts_with(name)).unwrap().to_owned();
            let other = "Usage limit reached · refused 14:02 UTC on T-2 · provider gave no reset time / T-2 on hold · \
                         no backup / New tasks wait until T-2 is reassigned, resumed or cancelled";
            let again = if reader.person { "  (try @w2 again now, resuming T-2: cf4 team start w2)" } else { "" };
            assert!(line("  w2").ends_with(&format!("{other}{again}")), "{text}");
            // An older host's hold beside it: no Start offered, to anyone.
            assert!(line("  w3").ends_with("  pi  On hold"), "{text}");
            line("  w1")
        };
        let agent = Reader::of(Some(MemberRole::Lead), Channel::Cli);
        for (holds, stopped) in [(true, false), (false, false), (true, true), (false, true)] {
            for (state, action, _) in host_reasons("w1", None, true) {
                for task in [Some("T-1"), Some("T-9"), None] {
                    let link = a_board_link(task, state, action);
                    let case = format!("{state:?} {task:?} holds={holds} stopped={stopped}");
                    let line = board_of(Some(vec![link.clone()]), holds, stopped, Reader::PERSON);
                    assert!(line.contains("T-1 on hold · no backup"), "{case}: {line}");
                    assert!(!line.contains("quota exhausted"), "{case}: {line}");
                    assert!(!stopped || line.contains("  held: stopped by you; ask again"), "{case}: {line}");
                    let awaited = matches!(state, Shown::EndUnconfirmed | Shown::Restarting);
                    assert_eq!(line.contains("(try @w1 again now"), !awaited, "{case}: {line}");
                    let starts = usize::from(!awaited || action == Action::PersonStopThenStart);
                    assert_eq!(line.matches(start).count(), starts, "{case}: {line}");
                    assert_eq!(
                        line.matches(&super::board_link_words(&link, &worker_member(), Reader::PERSON)).count(),
                        1,
                        "{case}"
                    );
                    let line = board_of(Some(vec![link]), holds, stopped, agent);
                    assert!(line.contains("T-1 on hold · no backup") && !line.contains("cf4 team"), "{case}: {line}");
                }
            }
            for links in [None, Some(Vec::new())] {
                let line = board_of(links, holds, stopped, Reader::PERSON);
                assert!(line.ends_with("(try @w1 again now, resuming T-1: cf4 team start w1)"), "{line}");
            }
        }
    }

    /// `BC-13`: the reply to a Stop whose member still has an end awaited says so from its typed
    /// entry, whether or not the Stop itself ended all it found, and does not go on to a bare
    /// Start. With none awaited it reads as ever.
    #[test]
    fn a_stop_that_awaits_an_end_does_not_advise_a_bare_start() {
        use BoardLinkAction as Action;
        use BoardLinkState as Shown;
        let stopped = |links: Option<Vec<BoardLinkView>>, all_ended| {
            let member = MemberView { stopped: true, board_links: links, ..worker_member() };
            reply(&BoardReply::MemberStopped { member, all_ended })
        };
        let ordinary = [
            "w1 is stopped: its terminal is ended, and it is not started again until you run: cf4 team start w1\n",
            "w1 is stopped, and is not started again until you run: cf4 team start w1\n\
             Not everything its terminal started is seen to be gone: something could not be \
             ended, or the board could not tell.\n",
        ];
        let unseen = "Not everything its terminal started is seen to be gone: something could not be ended, or the \
                      board could not tell.\n";
        let words = |on: &str| {
            format!(
                "  board link restart held on {on}: its previous terminal could not be confirmed stopped · run cf4 \
                 team stop w1 to stop all its terminals. Run cf4 team start w1 only after the board confirms all have \
                 stopped\n"
            )
        };
        let awaited = a_board_link(Some("T-1"), Shown::EndUnconfirmed, Action::PersonStopThenStart);
        let lost = a_board_link(Some("T-2"), Shown::Lost, Action::PersonInspect);
        for (all_ended, ordinary) in [(true, ordinary[0]), (false, ordinary[1])] {
            for links in [None, Some(Vec::new()), Some(vec![lost.clone()])] {
                assert_eq!(stopped(links, all_ended), ordinary);
            }
            let unseen = if all_ended { "" } else { unseen };
            let said = stopped(Some(vec![awaited.clone(), lost.clone()]), all_ended);
            assert_eq!(said, format!("w1 is stopped.\n{unseen}{}", words("T-1")));
            let restarting = a_board_link(Some("T-1"), Shown::Restarting, Action::None);
            let said = stopped(Some(vec![restarting]), all_ended);
            assert!(said.starts_with("w1 is stopped.\n") && !said.contains("cf4 team"), "{said}");
        }
    }

    /// `BC-13`, `BC-A25`, `BC-A27`, `BC-A30`: the board and its status lines say each terminal's
    /// board link once, from its typed entry, with its member and its task: a Chief's own, one
    /// with nothing unread, a sibling that is not the first, and one with no pane, to the person
    /// and to a team member. A board with no entries, or empty lists, reads as before.
    #[test]
    fn board_link_words_on_the_board_and_status_lines() {
        let view = |person: bool| {
            // An entry, and the `held` the host sends with it.
            let link = |task: &str, state, action| a_board_link(Some(task), state, action);
            let held = |name: &str, task: Option<&str>, state: BoardLinkState, own: Option<&str>| {
                let (_, _, reason) =
                    host_reasons(name, task, person).into_iter().find(|(of, _, _)| *of == state).unwrap();
                Some(own.map_or_else(|| reason.clone(), |own| format!("{reason}; {own}")))
            };
            let member = |name: &str, role, links| MemberView {
                board_links: Some(links),
                cooldown_reason: None,
                ..a_member(name, role)
            };
            let task = |id: &str, assignee: &str| TaskView {
                id: id.to_owned(),
                title: format!("Do {id}"),
                state: TaskState::Working,
                assignee: Some(assignee.to_owned()),
                ..a_task()
            };
            let terminal = |id: &str, held: Option<String>| a_terminal(Some(id), true, held);
            use BoardLinkAction as Action;
            use BoardLinkState as Shown;

            // A Chief's own terminal, which has no task.
            let mut chief =
                member("chief", MemberRole::Chief, vec![a_board_link(None, Shown::Lost, Action::PersonInspect)]);
            chief.held = held("chief", None, Shown::Lost, None);
            chief.terminals = vec![a_terminal(None, true, chief.held.clone())];
            // One terminal, nothing unread; its sibling T-2 has no pane, so no line of its own.
            let mut w1 = member(
                "w1",
                MemberRole::Worker,
                vec![
                    link("T-1", Shown::AwaitingReceipt, Action::None),
                    link("T-2", Shown::EndUnconfirmed, Action::PersonStopThenStart),
                ],
            );
            w1.held = held("w1", Some("T-1"), Shown::AwaitingReceipt, None);
            w1.terminals = vec![terminal("T-1", w1.held.clone())];
            // Two terminals, each on its own line; T-5 has no pane.
            let mut w2 = member(
                "w2",
                MemberRole::Worker,
                vec![
                    link("T-3", Shown::PromptHeld, Action::PersonInspect),
                    link("T-4", Shown::Lost, Action::PersonInspect),
                    link("T-5", Shown::RestartFailed, Action::PersonInspect),
                ],
            );
            w2.unread = 2;
            w2.held = held("w2", Some("T-3"), Shown::PromptHeld, Some(UNSENT));
            w2.terminals =
                vec![terminal("T-3", w2.held.clone()), terminal("T-4", held("w2", Some("T-4"), Shown::Lost, None))];
            // The first terminal has no entry: its own reason is not its sibling's link.
            let mut w3 =
                member("w3", MemberRole::Worker, vec![link("T-7", Shown::Lost, Action::BoardRestartsWhenSafe)]);
            w3.held = Some(UNSENT.to_owned());
            w3.terminals = vec![terminal("T-6", w3.held.clone())];
            BoardView {
                members: vec![chief, w1, w2, w3],
                tasks: [("T-1", "w1"), ("T-2", "w1"), ("T-3", "w2"), ("T-4", "w2"), ("T-5", "w2"), ("T-6", "w3")]
                    .into_iter()
                    .chain([("T-7", "w3")])
                    .map(|(id, assignee)| task(id, assignee))
                    .collect(),
                ..a_board()
            }
        };
        let team = |text: String| {
            let team = text.split_once("Team\n").unwrap().1.split_once("Tasks\n").unwrap().0;
            team.lines().map(str::to_owned).collect::<Vec<_>>()
        };
        let person = team(board(&view(true)));
        let agent = team(board_for(&view(false), Some(MemberRole::Lead), Channel::Mcp));
        let restart = "the board starts its terminal again on the same task once, when nothing is in flight";
        assert_eq!(
            person,
            [
                "  chief  chief  pi  reports nothing; see: cf4 screen chief  board link lost · see: \
                 cf4 screen chief",
                "  w1  standard worker  pi  busy on T-1, T-2 (reports nothing; see: cf4 screen w1)  board link connected \
                 on T-1: its first message is not read yet  board link restart held on T-2: its previous terminal could \
                 not be confirmed stopped · run cf4 team stop w1 to stop all its terminals. Run cf4 team start w1 \
                 only after the board confirms all have stopped",
                "  w2  standard worker  pi  held on T-3, T-4, T-5 (reports nothing; see: cf4 screen w2)  2 unread  held: \
                 you have unsent text in its terminal  board link restart failed on T-5 · no screen is available; check \
                 this member's status and holds on the Board",
                "    T-3's terminal: reports nothing; see: cf4 screen w2 T-3  held: you have unsent text in its terminal  \
                 board link held on T-3: the board typed its first message but did not enter it · check its prompt: cf4 \
                 screen w2 T-3",
                "    T-4's terminal: reports nothing; see: cf4 screen w2 T-4  board link lost on T-4 · see: cf4 \
                 screen w2 T-4",
                &format!(
                    "  w3  standard worker  pi  held on T-6, T-7 (reports nothing; see: cf4 screen w3)  held: you have \
                     unsent text in its terminal  board link lost on T-7 · {restart}"
                ),
            ]
        );
        assert_eq!(
            agent,
            [
                "  chief  chief  pi  reports nothing  board link lost · only the user can inspect the \
                 terminal",
                "  w1  standard worker  pi  busy on T-1, T-2 (reports nothing)  board link connected on T-1: its first \
                 message is not read yet  board link restart held on T-2: its previous terminal could not be confirmed \
                 stopped · only the user can stop all its terminals and start it again after the board confirms all \
                 have stopped",
                "  w2  standard worker  pi  held on T-3, T-4, T-5 (reports nothing)  2 unread  held: you have unsent \
                 text in its terminal  board link restart failed on T-5 · no screen is available; only the user can \
                 check this member's status and holds on the Board",
                "    T-3's terminal: reports nothing  held: you have unsent text in its terminal  board link held on T-3: \
                 the board typed its first message but did not enter it · only the user can inspect the terminal",
                "    T-4's terminal: reports nothing  board link lost on T-4 · only the user can inspect the terminal",
                &format!(
                    "  w3  standard worker  pi  held on T-6, T-7 (reports nothing)  held: you have unsent text in its \
                     terminal  board link lost on T-7 · {restart}"
                ),
            ]
        );

        // No entries, or empty lists: `held` is all there is, whole, as from an older host.
        let with = |links: Option<Vec<BoardLinkView>>| {
            let mut view = view(true);
            for member in &mut view.members {
                member.board_links = links.clone();
            }
            board(&view)
        };
        let none = with(None);
        assert_eq!(none, with(Some(Vec::new())));
        assert!(none.contains("  held: board link lost; see: cf4 screen chief\n"), "{none}");
        assert!(none.contains("  held: board link connected; its first message is not read yet\n"), "{none}");
    }

    /// `QM-A25`: a time is a clock time in UTC; once not today, with its day; past a week, with
    /// its date. Never a duration.
    #[test]
    fn a_time_is_said_as_a_clock_time_with_its_day_once_not_today() {
        assert_eq!(clock_words(today(14, 2), NOW), "14:02 UTC");
        assert_eq!(clock_words(today(0, 0), NOW), "00:00 UTC");
        assert_eq!(clock_words(today(23, 59), NOW), "23:59 UTC");
        assert_eq!(clock_words(today(14, 2) + 59_999, NOW), "14:02 UTC", "a clock shows no seconds");
        assert_eq!(clock_words(today(14, 2) - DAY, NOW), "Mon 14:02 UTC");
        assert_eq!(clock_words(today(14, 2) - 6 * DAY, NOW), "Wed 14:02 UTC");
        assert_eq!(clock_words(today(14, 2) - 7 * DAY, NOW), "2026-12-08 14:02 UTC");
        assert_eq!(clock_words(today(16, 25) + DAY, NOW), "Wed 16:25 UTC");
        assert_eq!(clock_words(today(16, 25) + 7 * DAY, NOW), "2026-12-22 16:25 UTC");
    }

    /// `QM-10`, `QM-A07`, `QM-A22`, `QM-A23`, `QM-A25`: the one formatter words each limit from its
    /// own facts alone. Usage with a reset stated, passed, or not given, and refused an earlier day;
    /// credit; a standing seat; a live rate error with its task and nothing else, even were more
    /// sent; a model, repeated-errors or unrecognised pause with when the board pause ends, and no
    /// provider words; every coverage and held reason, with its target; every next.
    #[test]
    fn a_limit_is_worded_from_the_hosts_facts_alone() {
        let words = |limit: &LimitView| limit_words(limit, "w3", Reader::PERSON, NOW);
        let fable = LimitView {
            heading: "Fable limit reached".to_owned(),
            provider_reset_ms: Some(today(16, 25)),
            coverage: Some(Coverage::Moved { to: "fe2-b".to_owned(), by: None }),
            next: NextTry::AfterTask { task: "T-21".to_owned(), on: "fe2-b".to_owned() },
            ..usage_limit(Some("T-21"), today(13, 5))
        };
        assert_eq!(
            limit_words(&fable, "fe2", Reader::PERSON, NOW),
            "Fable limit reached · refused 13:05 UTC on T-21 · provider resets 16:25 UTC / T-21 now with @fe2-b \
             (backup) / Takes new tasks once @fe2-b finishes T-21"
        );
        let held = LimitView {
            coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }),
            next: NextTry::AfterHeld { task: "T-9".to_owned() },
            ..usage_limit(Some("T-9"), today(14, 2))
        };
        assert_eq!(
            words(&held),
            "Usage limit reached · refused 14:02 UTC on T-9 · provider gave no reset time / T-9 on hold · no backup / \
             New tasks wait until T-9 is reassigned, resumed or cancelled"
        );
        // A stated reset passed, today or an earlier day; refused an earlier day.
        let passed =
            LimitView { provider_reset_ms: Some(today(13, 0)), ..usage_limit(Some("T-9"), today(14, 2) - DAY) };
        assert_eq!(
            words(&passed),
            "Usage limit reached · refused Mon 14:02 UTC on T-9 · provider's stated reset 13:00 UTC has passed"
        );
        let at_now = LimitView { provider_reset_ms: Some(NOW), ..passed.clone() };
        assert!(words(&at_now).ends_with("provider's stated reset 14:30 UTC has passed"), "{}", words(&at_now));
        let earlier = LimitView { provider_reset_ms: Some(today(16, 25) - DAY), ..passed };
        assert!(words(&earlier).ends_with("provider's stated reset Mon 16:25 UTC has passed"), "{}", words(&earlier));
        // Credit does not reset by itself, whatever else came with it.
        let credit = LimitView {
            kind: LimitKind::Credit,
            heading: "Out of credit".to_owned(),
            provider_reset_ms: Some(today(16, 25)),
            ..usage_limit(Some("T-9"), today(14, 2))
        };
        assert_eq!(words(&credit), "Out of credit · refused 14:02 UTC on T-9 · does not reset by itself");
        // A standing seat's own attempt: no task.
        let seat = LimitView {
            heading: "Account usage limit reached".to_owned(),
            coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }),
            ..usage_limit(None, today(14, 2))
        };
        assert_eq!(
            limit_words(&seat, "chief", Reader::PERSON, NOW),
            "Account usage limit reached · refused 14:02 UTC · provider gave no reset time / its work on hold · no backup"
        );
        // Rate: its heading, its task and its next alone. Nothing more is invented, nor said were
        // it sent: no coverage, reset, pause or refusal time.
        let rate = LimitView {
            kind: LimitKind::Rate,
            heading: "Rate limited by provider".to_owned(),
            at_ms: None,
            next: NextTry::TriesFirst,
            ..usage_limit(Some("T-9"), 0)
        };
        assert_eq!(words(&rate), "Rate limited by provider on T-9 / Its next new task tries @w3 first.");
        let sent_more = LimitView {
            at_ms: Some(today(14, 2)),
            provider_reset_ms: Some(today(16, 25)),
            pause_until_ms: Some(today(16, 25)),
            coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }),
            ..rate.clone()
        };
        assert_eq!(words(&sent_more), words(&rate));
        // A pause: when the board pause ends, and no provider words, were a reset sent.
        for (kind, heading, until, said) in [
            (LimitKind::Model, "Model unavailable", today(16, 25), "Model unavailable · Board pause ends 16:25 UTC"),
            (
                LimitKind::Errors,
                "Paused after errors",
                today(24 + 9, 0),
                "Paused after errors · Board pause ends Wed 09:00 UTC",
            ),
            (LimitKind::Legacy, "On hold", today(15, 0), "On hold · Board pause ends 15:00 UTC"),
        ] {
            let pause = LimitView {
                kind,
                heading: heading.to_owned(),
                at_ms: None,
                task: None,
                provider_reset_ms: Some(today(16, 25)),
                pause_until_ms: Some(until),
                ..usage_limit(None, 0)
            };
            assert_eq!(words(&pause), said);
            // And a usage limit never says a board pause, were one sent.
            let usage = LimitView { pause_until_ms: Some(until), ..usage_limit(Some("T-9"), today(14, 2)) };
            assert!(!words(&usage).contains("Board pause"), "{}", words(&usage));
        }
        // Every coverage, with its target, and every held reason.
        let (to, chief, person) = ("w1-b".to_owned(), Some("chief".to_owned()), Some(PERSON.to_owned()));
        for (coverage, said) in [
            (Coverage::Moved { to: to.clone(), by: None }, "T-9 now with @w1-b (backup)"),
            (Coverage::Moved { to: "w4".to_owned(), by: chief }, "T-9 moved to @w4 by @chief"),
            (Coverage::Moved { to: "w4".to_owned(), by: person.clone() }, "T-9 moved to @w4 by you"),
            (Coverage::Moved { to: String::new(), by: None }, "T-9 now with a member no longer on the team (backup)"),
            (Coverage::Moving { to: to.clone() }, "Moving T-9 to @w1-b"),
            (
                Coverage::Blocked { to: to.clone() },
                "Move of T-9 to @w1-b blocked: its terminal did not confirm its stop",
            ),
            (
                Coverage::Swapped { runs_on: "lead1-b".to_owned() },
                "Seat now runs its backup's model; the refused runs are on @lead1-b",
            ),
            (Coverage::Held { why: HeldWhy::NoBackup }, "T-9 on hold · no backup"),
            (Coverage::Held { why: HeldWhy::BackupLeft }, "T-9 on hold · backup left"),
            (Coverage::Held { why: HeldWhy::BackupStopped }, "T-9 on hold · backup stopped"),
            (
                Coverage::Held { why: HeldWhy::BackupBusy { task: "T-11".to_owned() } },
                "T-9 on hold · backup busy with T-11",
            ),
            (
                Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Model } },
                "T-9 on hold · backup held: model unavailable",
            ),
            (
                Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Errors } },
                "T-9 on hold · backup held: repeated errors",
            ),
            (
                Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Other } },
                "T-9 on hold · backup held: on hold",
            ),
            (Coverage::Held { why: HeldWhy::AlreadyMoved }, "T-9 on hold · already moved once"),
            (Coverage::Held { why: HeldWhy::AlreadySwapped }, "T-9 on hold · already swapped"),
            (
                Coverage::Held { why: HeldWhy::MoveNotCommitted { to: to.clone() } },
                "T-9 on hold · move to @w1-b not completed",
            ),
        ] {
            let limit = LimitView { coverage: Some(coverage), ..usage_limit(Some("T-9"), today(14, 2)) };
            assert_eq!(
                words(&limit),
                format!("Usage limit reached · refused 14:02 UTC on T-9 · provider gave no reset time / {said}")
            );
        }
        // The person reads its own move as "you"; an agent, as the user's.
        let by_person = Coverage::Moved { to: "w4".to_owned(), by: person };
        let agent = Reader::of(Some(MemberRole::Chief), Channel::Mcp);
        assert_eq!(coverage_words(&by_person, Some("T-9"), agent), "T-9 moved to @w4 by the user");
        // Every next; none for one that takes nothing now.
        for (next, said) in [
            (NextTry::TriesFirst, Some("Its next new task tries @w3 first.")),
            (
                NextTry::AfterTask { task: "T-9".to_owned(), on: "w1-b".to_owned() },
                Some("Takes new tasks once @w1-b finishes T-9"),
            ),
            (
                NextTry::AfterHeld { task: "T-9".to_owned() },
                Some("New tasks wait until T-9 is reassigned, resumed or cancelled"),
            ),
            (NextTry::NotRunning, None),
        ] {
            assert_eq!(next_words(&next, "w3").as_deref(), said);
        }
        // No evidence: nothing at all, not even an older host's words.
        assert_eq!(member_limit_words(&plain("w3", MemberRole::Worker), Reader::PERSON, NOW), None);
    }

    /// `QM-10`, `QM-A22`, `QM-A23`, `QM-A34`, `BC-13`: the board says each member's own limit once,
    /// from its `limit` alone (never its legacy fields beside it, never another member's), with the
    /// person's Try again only where it is offered; a backup that took a task shows no limit; a
    /// task moved away says whose it was, a held one what was done with it; a terminal's move after
    /// its turn is said on its own line or its member's; board links are said as ever, apart from
    /// the limit. An agent reads the same facts, with no command of the person's.
    #[test]
    fn the_board_says_each_members_own_limit_once_and_each_tasks_refusal() {
        let task = |id: &str, state, assignee: &str| TaskView {
            id: id.to_owned(),
            title: format!("Do {id}"),
            state,
            assignee: Some(assignee.to_owned()),
            parent_feature_id: None,
            needs: None,
            result: None,
            ..a_task()
        };
        let terminal = |task: &str, moving_to: Option<&str>| cf_proto::TerminalView {
            task: Some(task.to_owned()),
            pane_id: format!("%{task}"),
            running: true,
            status: None,
            held: None,
            moving_to: moving_to.map(str::to_owned),
        };
        // A host that sends `limit` still sends its legacy fields: they are not said beside it.
        let legacy = Some("quota reached; resets in about 2 h 5 min".to_owned());
        let fable = LimitView {
            heading: "Fable limit reached".to_owned(),
            provider_reset_ms: Some(today(16, 25)),
            coverage: Some(Coverage::Moved { to: "fe2-b".to_owned(), by: None }),
            next: NextTry::AfterTask { task: "T-21".to_owned(), on: "fe2-b".to_owned() },
            ..usage_limit(Some("T-21"), today(13, 5))
        };
        let fe2 =
            MemberView { limit: Some(fable), cooldown_reason: legacy.clone(), ..plain("fe2", MemberRole::Worker) };
        let fe2_b = MemberView { backup_of: Some("fe2".to_owned()), ..plain("fe2-b", MemberRole::Worker) };
        let held = LimitView {
            coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }),
            next: NextTry::AfterHeld { task: "T-9".to_owned() },
            ..usage_limit(Some("T-9"), today(14, 2))
        };
        let lost = a_board_link(Some("T-9"), BoardLinkState::Lost, BoardLinkAction::PersonInspect);
        let w3 = MemberView {
            limit: Some(held),
            cooldown_reason: legacy,
            board_links: Some(vec![lost.clone()]),
            terminals: vec![terminal("T-9", None)],
            ..plain("w3", MemberRole::Worker)
        };
        let rate = LimitView {
            kind: LimitKind::Rate,
            heading: "Rate limited by provider".to_owned(),
            at_ms: None,
            next: NextTry::TriesFirst,
            ..usage_limit(Some("T-12"), 0)
        };
        let w5 = MemberView {
            limit: Some(rate),
            status: Some(osc(ProgramState::Error, Some("429"))),
            terminals: vec![terminal("T-12", None)],
            ..plain("w5", MemberRole::Worker)
        };
        let swapped = LimitView {
            heading: "Fable limit reached".to_owned(),
            coverage: Some(Coverage::Swapped { runs_on: "lead1-b".to_owned() }),
            ..usage_limit(None, today(12, 0))
        };
        let lead1 = MemberView { limit: Some(swapped), ..plain("lead1", MemberRole::Lead) };
        // Two terminals each with a line: the later's move after its turn on its own line.
        let w1 = MemberView {
            terminals: vec![terminal("T-5", None), terminal("T-6", Some("w1-b"))],
            ..plain("w1", MemberRole::Worker)
        };
        // One terminal, said on its member's line.
        let w2 = MemberView { terminals: vec![terminal("T-7", Some("w2-b"))], ..plain("w2", MemberRole::Worker) };
        // After T-21's acceptance a host sends nothing: nothing is said.
        let after = plain("w6", MemberRole::Worker);
        let refusal = |coverage| TaskRefusalView {
            member: "fe2".to_owned(),
            heading: "Fable limit reached".to_owned(),
            at_ms: today(13, 5),
            coverage,
        };
        let t21 = TaskView {
            refusal: Some(refusal(Coverage::Moved { to: "fe2-b".to_owned(), by: None })),
            ..task("T-21", TaskState::Working, "fe2-b")
        };
        let t9 = TaskView {
            owner: Some("chief".to_owned()),
            caller_owns: true,
            refusal: Some(TaskRefusalView {
                member: "w3".to_owned(),
                heading: "Usage limit reached".to_owned(),
                at_ms: today(14, 2),
                coverage: Coverage::Held { why: HeldWhy::NoBackup },
            }),
            ..task("T-9", TaskState::Queued, "w3")
        };
        let link_words = super::board_link_words(&lost, &w3, Reader::PERSON);
        // A running project's: a paused one offers no Try again at all (`QM-A28`).
        let view = BoardView {
            project: ProjectView { paused: false, ..a_board().project },
            members: vec![fe2, fe2_b, w3, w5, lead1, w1, w2, after],
            tasks: vec![
                t21,
                t9,
                task("T-12", TaskState::Working, "w5"),
                task("T-5", TaskState::Working, "w1"),
                task("T-6", TaskState::Working, "w1"),
                task("T-7", TaskState::Working, "w2"),
            ],
            ..a_board()
        };
        let person = board_as(&view, Reader::PERSON, NOW);
        let line = |text: &str, start: &str| {
            text.lines().find(|line| line.starts_with(start)).unwrap_or_else(|| panic!("{start}: {text}")).to_owned()
        };
        let fe2_words = "Fable limit reached · refused 13:05 UTC on T-21 · provider resets 16:25 UTC / T-21 now with \
                         @fe2-b (backup) / Takes new tasks once @fe2-b finishes T-21";
        assert_eq!(line(&person, "  fe2  "), format!("  fe2  standard worker  pi  {fe2_words}"));
        assert_eq!(
            line(&person, "  fe2-b  "),
            "  fe2-b  backup of fe2 (standard worker)  pi  busy on T-21 (reports nothing; see: cf4 screen fe2-b)"
        );
        assert_eq!(
            line(&person, "  w3  "),
            format!(
                "  w3  standard worker  pi  held on T-9 (reports nothing; see: cf4 screen w3)  {link_words}  limit: \
                 Usage limit reached · refused 14:02 UTC on T-9 · provider gave no reset time / T-9 on hold · no \
                 backup / New tasks wait until T-9 is reassigned, resumed or cancelled  (try @w3 again now, resuming \
                 T-9: cf4 team start w3)"
            )
        );
        assert_eq!(
            line(&person, "  w5  "),
            "  w5  standard worker  pi  error on T-12 (error: 429)  limit: Rate limited by provider on T-12 / Its next \
             new task tries @w5 first.  (try @w5 again now, resuming T-12: cf4 team start w5)"
        );
        assert!(
            line(&person, "  lead1  ").ends_with(
                "  limit: Fable limit reached · refused 12:00 UTC · provider gave no reset time / Seat now runs its \
                 backup's model; the refused runs are on @lead1-b"
            ),
            "{person}"
        );
        assert!(line(&person, "    T-6's terminal: ").ends_with("  moves to @w1-b after this turn"), "{person}");
        assert!(!line(&person, "    T-5's terminal: ").contains("moves to"), "{person}");
        assert!(!line(&person, "  w1  ").contains("moves to"), "{person}");
        assert!(line(&person, "  w2  ").ends_with("  T-7 moves to @w2-b after this turn"), "{person}");
        assert_eq!(line(&person, "  w6  "), "  w6  standard worker  pi  available");
        assert_eq!(
            line(&person, "  T-21  "),
            "  T-21  working  fe2-b  Do T-21  (from @fe2 · Fable limit reached 13:05 UTC)"
        );
        assert_eq!(
            line(&person, "  T-9  "),
            "  T-9  queued  w3  Do T-9  (Usage limit reached · refused 14:02 UTC on @w3 / T-9 on hold · no backup)"
        );
        assert_eq!(line(&person, "  T-12  "), "  T-12  working  w5  Do T-12");
        // Each limit once, never its legacy fields, and nothing of an older host's.
        for unsaid in ["quota reached", "resets in about", "On hold", "cooling", "cooldown", "routing", "left)"] {
            assert!(!person.contains(unsaid), "{unsaid}: {person}");
        }
        assert_eq!(person.matches("limit: ").count(), 3, "{person}");
        assert_eq!(person.matches("Fable limit reached · refused 13:05").count(), 1, "{person}");
        // A board link is said as a link, and a limit as a limit.
        assert_eq!(person.matches(&link_words).count(), 1, "{person}");
        assert!(!link_words.contains("limit") && !link_words.contains("hold"), "{link_words}");
        // An agent reads every fact the same, with no Start, screen or command of the person's.
        for (channel, role) in
            [(Channel::Cli, MemberRole::Chief), (Channel::Mcp, MemberRole::Chief), (Channel::Mcp, MemberRole::Lead)]
        {
            let agent = reply_at(
                channel,
                Some(role),
                &BoardCall::Show { tasks: None },
                &BoardReply::Board { board: view.clone() },
                NOW,
            );
            assert!(line(&agent, "  fe2  ").ends_with(fe2_words), "{agent}");
            assert!(
                line(&agent, "  w3  ").ends_with("New tasks wait until T-9 is reassigned, resumed or cancelled"),
                "{agent}"
            );
            assert!(
                line(&agent, "  w5  ")
                    .ends_with("Rate limited by provider on T-12 / Its next new task tries @w5 first."),
                "{agent}"
            );
            assert_eq!(line(&agent, "  T-21  "), "  T-21  working  fe2-b  Do T-21  (moved from @fe2)");
            let t9 = line(&agent, "  T-9  ");
            assert!(
                t9.contains("T-9 · on hold with @w3 (it has no backup)")
                    && !t9.contains("Usage limit")
                    && !t9.contains("UTC"),
                "{channel:?}/{role:?}: {t9}"
            );
            match channel {
                Channel::Cli => assert!(t9.contains("cf4 say w3 --task T-9") && !t9.contains("task_assign"), "{t9}"),
                Channel::Mcp => assert!(t9.contains("`task_assign`") && !agent.contains("cf4 "), "{agent}"),
            }
            assert!(line(&agent, "  w2  ").ends_with("  T-7 moves to @w2-b after this turn"), "{agent}");
            assert!(!agent.contains("try @"), "{agent}");
        }
    }

    /// `QM-A28`, `QM-10`: a paused project's board offers the person no Try again, whatever it
    /// holds: a held task, a refused standing seat (whose next is `NotRunning`, as a seat's may be
    /// while it runs), a live rate error with its task, a member the person stopped, and a move
    /// interrupted between staging and commit (held, move not completed). Each fact, board link and
    /// the person's resume guidance stay as they are. Resumed with the same facts, the person is
    /// offered each again, `NotRunning` or not; a blocked move never. An agent reads the same facts
    /// and never a Start, on the command line and over MCP alike.
    #[test]
    fn a_paused_projects_board_offers_no_try_again_and_once_resumed_offers_it_again() {
        let held = |task: &str| LimitView {
            coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }),
            next: NextTry::NotRunning,
            ..usage_limit(Some(task), today(14, 2))
        };
        let seat = LimitView {
            heading: "Account usage limit reached".to_owned(),
            coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }),
            next: NextTry::NotRunning,
            ..usage_limit(None, today(13, 0))
        };
        let rate = LimitView {
            kind: LimitKind::Rate,
            heading: "Rate limited by provider".to_owned(),
            at_ms: None,
            next: NextTry::TriesFirst,
            ..usage_limit(Some("T-12"), 0)
        };
        let lost = a_board_link(Some("T-12"), BoardLinkState::Lost, BoardLinkAction::PersonInspect);
        let terminal = |task: &str| cf_proto::TerminalView {
            task: Some(task.to_owned()),
            pane_id: format!("%{task}"),
            running: true,
            status: None,
            held: None,
            moving_to: None,
        };
        let members = vec![
            MemberView { limit: Some(held("T-9")), ..plain("w3", MemberRole::Worker) },
            MemberView { limit: Some(seat), ..plain("lead1", MemberRole::Lead) },
            MemberView {
                limit: Some(rate),
                board_links: Some(vec![lost.clone()]),
                status: Some(osc(ProgramState::Error, Some("429"))),
                terminals: vec![terminal("T-12")],
                ..plain("w5", MemberRole::Worker)
            },
            MemberView { limit: Some(held("T-20")), stopped: true, ..plain("w6", MemberRole::Worker) },
            // An automatic move interrupted between its staging and its commit (`QM-A28`, m-2565):
            // held once its stop was confirmed, and blocked while it was not.
            MemberView {
                limit: Some(LimitView {
                    coverage: Some(Coverage::Held { why: HeldWhy::MoveNotCommitted { to: "w7-b".to_owned() } }),
                    ..held("T-30")
                }),
                ..plain("w7", MemberRole::Worker)
            },
            MemberView {
                limit: Some(LimitView { coverage: Some(Coverage::Blocked { to: "w8-b".to_owned() }), ..held("T-31") }),
                ..plain("w8", MemberRole::Worker)
            },
        ];
        let task = |id: &str, assignee: &str| TaskView {
            id: id.to_owned(),
            title: format!("Do {id}"),
            state: TaskState::Queued,
            assignee: Some(assignee.to_owned()),
            parent_feature_id: None,
            needs: None,
            result: None,
            ..a_task()
        };
        let board = |paused: bool| BoardView {
            project: ProjectView { paused, ..a_board().project },
            members: members.clone(),
            tasks: vec![
                task("T-9", "w3"),
                task("T-12", "w5"),
                task("T-20", "w6"),
                task("T-30", "w7"),
                task("T-31", "w8"),
            ],
            ..a_board()
        };
        let line = |text: &str, name: &str| {
            text.lines().find(|line| line.starts_with(&format!("  {name}  "))).unwrap_or_default().to_owned()
        };
        let (paused, resumed) =
            (board_as(&board(true), Reader::PERSON, NOW), board_as(&board(false), Reader::PERSON, NOW));
        assert!(paused.contains(
            "Paused: its team members are not started until it is resumed. Resume it with: cf4 project resume\n"
        ));
        assert!(!resumed.contains("Paused:"), "{resumed}");
        let offers = [
            ("w3", "  (try @w3 again now, resuming T-9: cf4 team start w3)"),
            ("lead1", "  (try @lead1 again now: cf4 team start lead1)"),
            ("w5", "  (try @w5 again now, resuming T-12: cf4 team start w5)"),
            ("w6", "  (try @w6 again now, resuming T-20: cf4 team start w6)"),
            ("w7", "  (try @w7 again now, resuming T-30: cf4 team start w7)"),
        ];
        for (name, offer) in offers {
            let (held_back, offered) = (line(&paused, name), line(&resumed, name));
            assert!(offered.ends_with(offer), "{name}: {resumed}");
            // The same facts, and the offer alone held back.
            assert_eq!(format!("{held_back}{offer}"), offered, "{name}: {paused}");
            assert!(held_back.contains("  limit: "), "{name}: {paused}");
        }
        assert_eq!(paused.matches("try @").count(), 0, "{paused}");
        assert_eq!(resumed.matches("try @").count(), 5, "{resumed}");
        // The interrupted stage says it, paused or not; a blocked one is never offered a Try again.
        let interrupted =
            "limit: Usage limit reached · refused 14:02 UTC on T-30 · provider gave no reset time / T-30 \
                           on hold · move to @w7-b not completed";
        let blocked = "  limit: Usage limit reached · refused 14:02 UTC on T-31 · provider gave no reset time / Move \
                       of T-31 to @w8-b blocked: its terminal did not confirm its stop";
        for text in [&paused, &resumed] {
            assert!(line(text, "w7").contains(interrupted), "{text}");
            assert!(line(text, "w8").ends_with(blocked), "{text}");
        }
        let link = super::board_link_words(&lost, &members[2], Reader::PERSON);
        assert!(line(&paused, "w5").contains(&link) && line(&resumed, "w5").contains(&link), "{paused}");
        // The rest of the board is the same, paused or not.
        let after_header = |text: &str| {
            text.lines()
                .filter(|line| !line.starts_with("Paused:"))
                .map(|line| offers.iter().fold(line.to_owned(), |line, (_, offer)| line.replace(offer, "")))
                .collect::<Vec<_>>()
        };
        assert_eq!(after_header(&paused), after_header(&resumed));
        // An agent: the same facts, no Start, paused or not; the command line and MCP alike.
        for is_paused in [true, false] {
            let person = if is_paused { &paused } else { &resumed };
            let shown = |channel| {
                reply_at(
                    channel,
                    Some(MemberRole::Chief),
                    &BoardCall::Show { tasks: None },
                    &BoardReply::Board { board: board(is_paused) },
                    NOW,
                )
            };
            let (cli, mcp) = (shown(Channel::Cli), shown(Channel::Mcp));
            assert_eq!(cli, mcp);
            assert!(!cli.contains("try @") && !cli.contains("cf4 "), "{cli}");
            for (name, offer) in offers {
                let facts =
                    |text: &str| line(text, name).split_once("  limit: ").map(|(_, limit)| limit.replace(offer, ""));
                assert_eq!(facts(&cli), facts(person), "{name} paused={is_paused}");
            }
        }
    }

    /// `QM-A24`, `QM-A27`, `QM-A34`: each refused member's row says its own limit once, in the one
    /// formatter's words, whatever its role: a Chief's and a Counsel's standing seat; a primary that
    /// moved its task (`Moved`) and its backup refused too (`Held(AlreadyMoved)`); and two workers on
    /// the same harness refused separately with the same heading and time, each on its own row by its
    /// own name and task, never grouped. The person, the Chief on the command line, and the Chief and
    /// a Lead over MCP read the same words; only the person is offered Try again, where held.
    #[test]
    fn each_refused_members_row_says_its_own_limit_once_whatever_its_role() {
        let seat = |heading: &str| LimitView {
            heading: heading.to_owned(),
            coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }),
            ..usage_limit(None, today(13, 0))
        };
        let held = |task: &str, why, at_ms| LimitView {
            coverage: Some(Coverage::Held { why }),
            ..usage_limit(Some(task), at_ms)
        };
        let moved = LimitView {
            coverage: Some(Coverage::Moved { to: "w1-b".to_owned(), by: None }),
            next: NextTry::AfterTask { task: "T-5".to_owned(), on: "w1-b".to_owned() },
            ..usage_limit(Some("T-5"), today(13, 5))
        };
        let members = vec![
            MemberView { limit: Some(seat("Account usage limit reached")), ..plain("chief", MemberRole::Chief) },
            MemberView {
                limit: Some(LimitView { kind: LimitKind::Credit, ..seat("Out of credit") }),
                ..plain("counsel", MemberRole::Counsel)
            },
            MemberView { limit: Some(moved), ..plain("w1", MemberRole::Worker) },
            MemberView {
                backup_of: Some("w1".to_owned()),
                limit: Some(held("T-5", HeldWhy::AlreadyMoved, today(13, 40))),
                ..plain("w1-b", MemberRole::Worker)
            },
            MemberView { limit: Some(held("T-7", HeldWhy::NoBackup, today(14, 2))), ..plain("w3", MemberRole::Worker) },
            MemberView { limit: Some(held("T-8", HeldWhy::NoBackup, today(14, 2))), ..plain("w4", MemberRole::Worker) },
        ];
        let task = |id: &str, assignee: &str| TaskView {
            id: id.to_owned(),
            title: format!("Do {id}"),
            state: TaskState::Queued,
            assignee: Some(assignee.to_owned()),
            parent_feature_id: None,
            needs: None,
            result: None,
            ..a_task()
        };
        let view = BoardView {
            project: ProjectView { paused: false, ..a_board().project },
            members,
            tasks: vec![task("T-5", "w1-b"), task("T-7", "w3"), task("T-8", "w4")],
            ..a_board()
        };
        let rows = |text: &str, name: &str| -> Vec<String> {
            text.lines().filter(|line| line.starts_with(&format!("  {name}  "))).map(str::to_owned).collect()
        };
        let no_reset = "provider gave no reset time";
        let said = [
            (
                "chief",
                format!("Account usage limit reached · refused 13:00 UTC · {no_reset} / its work on hold · no backup"),
                Some("  (try @chief again now: cf4 team start chief)"),
            ),
            (
                "counsel",
                "Out of credit · refused 13:00 UTC · does not reset by itself / its work on hold · no backup"
                    .to_owned(),
                Some("  (try @counsel again now: cf4 team start counsel)"),
            ),
            (
                "w1",
                format!(
                    "Usage limit reached · refused 13:05 UTC on T-5 · {no_reset} / T-5 now with @w1-b (backup) / Takes \
                     new tasks once @w1-b finishes T-5"
                ),
                None,
            ),
            (
                "w1-b",
                format!(
                    "Usage limit reached · refused 13:40 UTC on T-5 · {no_reset} / T-5 on hold · already moved once"
                ),
                Some("  (try @w1-b again now, resuming T-5: cf4 team start w1-b)"),
            ),
            (
                "w3",
                format!("Usage limit reached · refused 14:02 UTC on T-7 · {no_reset} / T-7 on hold · no backup"),
                Some("  (try @w3 again now, resuming T-7: cf4 team start w3)"),
            ),
            (
                "w4",
                format!("Usage limit reached · refused 14:02 UTC on T-8 · {no_reset} / T-8 on hold · no backup"),
                Some("  (try @w4 again now, resuming T-8: cf4 team start w4)"),
            ),
        ];
        let readers = [
            (Channel::Cli, None),
            (Channel::Cli, Some(MemberRole::Chief)),
            (Channel::Mcp, Some(MemberRole::Chief)),
            (Channel::Mcp, Some(MemberRole::Lead)),
        ];
        for (channel, role) in readers {
            let text = match role {
                None => board_as(&view, Reader::PERSON, NOW),
                Some(_) => reply_at(
                    channel,
                    role,
                    &BoardCall::Show { tasks: None },
                    &BoardReply::Board { board: view.clone() },
                    NOW,
                ),
            };
            for (name, words, try_again) in &said {
                let row = rows(&text, name);
                assert_eq!(row.len(), 1, "{name} {channel:?} {role:?}: {text}");
                // A free worker's status is its limit; any other row says it after "limit: ".
                let limit = if *name == "w1" { format!("  {words}") } else { format!("  limit: {words}") };
                let offer = try_again.filter(|_| role.is_none()).unwrap_or_default();
                assert!(row[0].ends_with(&format!("{limit}{offer}")), "{name} {channel:?} {role:?}: {}", row[0]);
                assert_eq!(text.matches(words.as_str()).count(), 1, "{name} {channel:?} {role:?}: {text}");
            }
            // Two rows refused alike, neither grouped with the other.
            assert_eq!(text.matches("Usage limit reached · refused 14:02 UTC on ").count(), 2, "{text}");
            assert!(!text.lines().any(|line| line.contains("@w3") && line.contains("@w4")), "{text}");
            assert_eq!(text.matches("try @").count(), if role.is_none() { 5 } else { 0 }, "{text}");
        }
    }

    /// `QM-10`, `QM-A19`, `QM-A32`: a `task assign`'s reply says what came of it from the task as
    /// the host sent it: moved with who moved it, in line on its new member, or blocked and still
    /// with its member, never as a move done. A held or blocked task is said to be one the person
    /// may give to another member; an agent reads the same facts without the command. The command
    /// line and MCP say the same to the same caller.
    #[test]
    fn a_task_assigns_reply_says_moved_in_line_or_blocked_as_the_host_sent_it() {
        let call = BoardCall::TaskAssign { task_id: "T-9".to_owned(), member: "w4".to_owned() };
        let refused = |coverage| TaskRefusalView {
            member: "w3".to_owned(),
            heading: "Usage limit reached".to_owned(),
            at_ms: today(14, 2),
            coverage,
        };
        let base = TaskView {
            id: "T-9".to_owned(),
            title: "Fix".to_owned(),
            state: TaskState::Queued,
            assignee: Some("w4".to_owned()),
            parent_feature_id: None,
            needs: None,
            result: None,
            ..a_task()
        };
        let by_chief = Coverage::Moved { to: "w4".to_owned(), by: Some("chief".to_owned()) };
        let moved = TaskView { refusal: Some(refused(by_chief.clone())), ..base.clone() };
        let lined = TaskView {
            state: TaskState::Lined,
            slot_wait: Some(cf_proto::SlotWait::Busy { member: "w4".to_owned(), holding: vec!["T-11".to_owned()] }),
            refusal: Some(refused(by_chief)),
            ..base.clone()
        };
        let blocked = TaskView {
            assignee: Some("w3".to_owned()),
            refusal: Some(refused(Coverage::Blocked { to: "w4".to_owned() })),
            ..base.clone()
        };
        let held = TaskView {
            assignee: Some("w3".to_owned()),
            owner: Some("chief".to_owned()),
            caller_owns: true,
            refusal: Some(refused(Coverage::Held { why: HeldWhy::BackupBusy { task: "T-11".to_owned() } })),
            ..base.clone()
        };
        let by_person = TaskView {
            refusal: Some(refused(Coverage::Moved { to: "w4".to_owned(), by: Some(PERSON.to_owned()) })),
            ..base
        };
        let said = |task: &TaskView, channel, role| {
            reply_at(channel, role, &call, &BoardReply::Task { task: task.clone() }, NOW)
        };
        let chief = Some(MemberRole::Chief);
        let moved_scope = "T-9 moved to @w4. This move is for T-9 only: you can still assign new work to @w3's slot \
                           as usual (by role/tier, or by primary name). CF4 tries the primary first and uses its \
                           current backup if needed and eligible.\n";
        for channel in [Channel::Cli, Channel::Mcp] {
            assert_eq!(
                said(&moved, channel, chief),
                format!("T-9  queued  w4  Fix  (moved from @w3 · moved by @chief)\n{moved_scope}")
            );
            assert_eq!(
                said(&lined, channel, chief),
                format!(
                    "T-9  in line  w4  Fix  (waits for w4 holding T-11)  (moved from @w3 · moved by @chief)\nIt waits \
                     in line for w4 holding T-11.\n{moved_scope}"
                )
            );
            let not_moved = "T-9  queued  w3  Fix  (Move of T-9 to @w4 blocked: its terminal did not confirm its stop \
                             · Only the user can stop w3.)\n";
            assert_eq!(said(&blocked, channel, chief), not_moved);
            let held_out = said(&held, channel, chief);
            assert!(
                held_out.starts_with(
                    "T-9  queued  w3  Fix  (T-9 · on hold with @w3 (its backup is busy with T-11) · @w3 may be \
                     available again at any time · "
                ) && !held_out.contains("Usage limit")
                    && !held_out.contains("14:02")
                    && !held_out.contains("You can still assign new work"),
                "{channel:?}: {held_out}"
            );
            match channel {
                Channel::Cli => {
                    assert!(
                        held_out.contains("cf4 say w3 --task T-9") && !held_out.contains("task_assign"),
                        "{held_out}"
                    );
                }
                Channel::Mcp => {
                    assert!(held_out.contains("`task_assign`") && !held_out.contains("cf4 "), "{held_out}");
                }
            }
            assert_eq!(
                said(&by_person, channel, chief),
                format!("T-9  queued  w4  Fix  (moved from @w3 · moved by the user)\n{moved_scope}")
            );
        }
        // The person: its own move as "you", and a held or blocked task as one to give to another.
        let give = "Give T-9 to another member with: cf4 task assign T-9 <member>\n";
        assert!(said(&by_person, Channel::Cli, None).contains("· moved by you)\n"));
        for (task, offered) in [(&moved, false), (&lined, false), (&blocked, true), (&held, true), (&by_person, false)]
        {
            let person = said(task, Channel::Cli, None);
            assert_eq!(person.ends_with(give), offered, "{person}");
            assert!(!said(task, Channel::Cli, chief).ends_with(give), "{task:?}");
            assert!(!said(task, Channel::Mcp, chief).contains("cf4 "), "{task:?}");
        }
        // `task show` says it too, whole, and NEVER emits the `task_assign` committed-move line.
        let shown = reply_at(
            Channel::Cli,
            None,
            &BoardCall::TaskShow { task_id: None },
            &BoardReply::Task { task: blocked.clone() },
            NOW,
        );
        assert!(shown.contains("blocked: its terminal did not confirm its stop)\n") && shown.contains(give), "{shown}");
        let shown_moved = reply_at(
            Channel::Mcp,
            chief,
            &BoardCall::TaskShow { task_id: Some("T-9".to_owned()) },
            &BoardReply::Task { task: moved.clone() },
            NOW,
        );
        assert!(
            !shown_moved.contains("you can still assign new work"),
            "task show must not emit task_assign confirmation: {shown_moved}"
        );

        // `m-6074`: pending (`Moving`), interrupted (`MoveNotCommitted`), same-member move, and
        // non-refused normal `task_assign` must NEVER emit the committed-move scope line; Lead
        // and Chief get the exact same scope line on CLI and MCP when a move commits.
        let moving = TaskView {
            assignee: Some("w3".to_owned()),
            refusal: Some(refused(Coverage::Moving { to: "w4".to_owned() })),
            ..moved.clone()
        };
        let interrupted = TaskView {
            assignee: Some("w3".to_owned()),
            refusal: Some(refused(Coverage::Held { why: HeldWhy::MoveNotCommitted { to: "w4".to_owned() } })),
            ..moved.clone()
        };
        let normal = TaskView { refusal: None, ..moved.clone() };
        let same_member = TaskView {
            assignee: Some("w3".to_owned()),
            refusal: Some(refused(Coverage::Moved { to: "w3".to_owned(), by: Some("chief".to_owned()) })),
            ..moved.clone()
        };
        // Custom-named backup origin (e.g. `@spare` -> `@w4`, and `@spare` -> `@w1`): guidance must
        // stay role-safe on both CLI and MCP without promising direct named assignment to `@spare`
        // or claiming `@spare` is tried first / has its own backup.
        let from_custom_backup = TaskView {
            assignee: Some("w4".to_owned()),
            refusal: Some(TaskRefusalView {
                member: "spare".to_owned(),
                heading: "Usage limit reached".to_owned(),
                at_ms: today(14, 2),
                coverage: Coverage::Moved { to: "w4".to_owned(), by: Some("chief".to_owned()) },
            }),
            ..moved.clone()
        };
        let custom_backup_scope = "T-9 moved to @w4. This move is for T-9 only: you can still assign new work to \
                                   @spare's slot as usual (by role/tier, or by primary name). CF4 tries the primary \
                                   first and uses its current backup if needed and eligible.\n";
        for channel in [Channel::Cli, Channel::Mcp] {
            for role in [Some(MemberRole::Chief), Some(MemberRole::Lead), None] {
                let committed = said(&moved, channel, role);
                assert!(committed.ends_with(moved_scope), "{channel:?}/{role:?}: {committed}");
                assert!(
                    !committed.to_ascii_lowercase().contains("restored")
                        && !committed.to_ascii_lowercase().contains("ready"),
                    "must never claim restored quota or immediate readiness: {committed}"
                );
                let backup_out = said(&from_custom_backup, channel, role);
                assert!(backup_out.ends_with(custom_backup_scope), "{channel:?}/{role:?}: {backup_out}");
                assert!(
                    !backup_out.contains("to @spare, including by name") && !backup_out.contains("try @spare first"),
                    "{channel:?}/{role:?} must stay role-safe for a custom-named backup: {backup_out}"
                );
                for non_commit in [&blocked, &held, &moving, &interrupted, &normal, &same_member] {
                    let out = said(non_commit, channel, role);
                    assert!(
                        !out.contains("You can still assign new work")
                            && !out.contains("you can still assign new work"),
                        "{channel:?}/{role:?} must not emit move confirmation for {non_commit:?}: {out}"
                    );
                }
            }
        }
    }

    /// `QM-10`, `QM-A19`: a worker's `team use-backup` reply is each move as the host did it, from
    /// `moves`: the backup asked for and who the board has the task with, each from its own field;
    /// moved only when moved there; waiting for the turn, blocked and not eligible each named, with
    /// the host's why where it gave one. No rest, pause or anything lasting is said. With no moves,
    /// no task to move, except from an older host, which says how it moves them and not how each
    /// went. A Lead's swap and a switch of what a member runs on read as ever. The command line
    /// and MCP say the same to the same caller.
    #[test]
    fn a_workers_use_backup_reply_is_each_move_as_the_host_did_it() {
        let call = BoardCall::MemberToBackup { name: "w1".to_owned(), now: false };
        let moved = |task: &str, assignee: &str, outcome, why: Option<&str>| MoveView {
            task: task.to_owned(),
            to: "w1-b".to_owned(),
            assignee: assignee.to_owned(),
            outcome,
            why: why.map(str::to_owned),
        };
        // A host that sends moves keeps its manual hold on the worker today: never said here.
        let pause = LimitView {
            kind: LimitKind::Legacy,
            heading: "On hold".to_owned(),
            at_ms: None,
            task: None,
            pause_until_ms: Some(today(15, 30)),
            ..usage_limit(None, 0)
        };
        let w1 = MemberView {
            limit: Some(pause),
            cooldown_reason: Some("switched to backup by you".to_owned()),
            ..plain("w1", MemberRole::Worker)
        };
        let moves = vec![
            moved("T-5", "w1-b", MoveOutcome::Moved, None),
            moved("T-6", "w1", MoveOutcome::AfterTurn, None),
            moved("T-7", "w1", MoveOutcome::Blocked, Some("its terminal could not be confirmed stopped")),
            moved("T-8", "w1", MoveOutcome::NotEligible, None),
            moved("T-9", "w1", MoveOutcome::Moved, None),
            moved("T-10", "w2", MoveOutcome::NotEligible, Some("its backup is busy")),
            moved("T-11", "", MoveOutcome::Blocked, None),
        ];
        let reply = BoardReply::MemberSwitched { member: w1.clone(), moves, start: None };
        let expected = "Moved T-5 to @w1-b.\n\
                        T-6 moves to @w1-b after this turn; it is with @w1 until then.\n\
                        T-7 was not moved to @w1-b (blocked) and is with @w1: its terminal could not be confirmed stopped.\n\
                        T-8 was not moved to @w1-b (not eligible) and is with @w1.\n\
                        T-9: its move to @w1-b was reported done, and the board has it with @w1.\n\
                        T-10 was not moved to @w1-b (not eligible) and is with @w2: its backup is busy.\n\
                        T-11 was not moved to @w1-b (blocked) and is with a member no longer on the team.\n";
        let readers = [
            (Channel::Cli, None),
            (Channel::Cli, Some(MemberRole::Chief)),
            (Channel::Mcp, Some(MemberRole::Chief)),
            (Channel::Mcp, Some(MemberRole::Lead)),
        ];
        for (channel, role) in readers {
            let text = reply_at(channel, role, &call, &reply, NOW);
            assert_eq!(text, expected, "{channel:?} {role:?}");
            for unsaid in ["rest", "pause", "On hold", "switched", "cooldown", "for a while", "preference"] {
                assert!(!text.contains(unsaid), "{unsaid}: {text}");
            }
        }
        // No moves from a host that sends them: no current task, with its hold or once it has none.
        let none = |member: MemberView| {
            reply_at(
                Channel::Mcp,
                Some(MemberRole::Chief),
                &call,
                &BoardReply::MemberSwitched { member, moves: Vec::new(), start: None },
                NOW,
            )
        };
        assert_eq!(none(w1.clone()), "w1 has no current task to move.\n");
        assert_eq!(none(plain("w1", MemberRole::Worker)), "w1 has no current task to move.\n");
        // An older host: its hold and no moves.
        let older = MemberView { limit: None, ..w1 };
        assert_eq!(
            none(older),
            "w1's tasks under way move to its backup, each as its terminal comes to rest, or now. This host does not \
             say how each move went.\n"
        );
        // A Lead's swap is its seat's, with no moves said:
        // `a_leads_use_backup_reply_is_its_seat_as_the_host_replied`.
    }

    /// `QM-10`: a Lead's `team use-backup` reply (`MemberToBackup`, answered `MemberSwitched` with
    /// no moves) says what the host's reply shows of its seat, as the window does
    /// (`U/words.ts` `seatSwitchWords`): put off to its turn's end while `switching_to` says so,
    /// whatever was asked; else on its backup's runs, from the member as replied, or set to them
    /// from its next start while a terminal still runs what it was started on. Never "switched",
    /// a task moved, a backup's name, a launch, a hand-over or a try again; only the person is
    /// pointed to its history. The command line and MCP say the same to the same caller. A
    /// person's Switch, plain or fresh, and a worker's moves read as ever, and the board's row
    /// says a pending change only as one, to its target.
    #[test]
    fn a_leads_use_backup_reply_is_its_seat_as_the_host_replied() {
        let lead = plain("lead1", MemberRole::Lead);
        let at = |now| BoardCall::MemberToBackup { name: "lead1".to_owned(), now };
        let said = |channel, role, call: &BoardCall, member: &MemberView| {
            reply_at(
                channel,
                role,
                call,
                &BoardReply::MemberSwitched { member: member.clone(), moves: Vec::new(), start: None },
                NOW,
            )
        };
        // Whoever asks: the person on the command line, the Chief on either.
        let each = |call: &BoardCall, member: &MemberView, person: &str, chief: &str| {
            assert_eq!(said(Channel::Cli, None, call, member), person, "person {call:?}");
            for channel in [Channel::Cli, Channel::Mcp] {
                let text = said(channel, Some(MemberRole::Chief), call, member);
                assert_eq!(text, chief, "{channel:?} {call:?}");
                assert!(!text.contains("cf4 "), "{text}");
            }
            for text in [person, chief] {
                for unsaid in
                    ["switched", "Moved", "moves", "conversation is started", "handed", "again", "Try", "lead1-b"]
                {
                    assert!(!text.contains(unsaid), "{unsaid}: {text}");
                }
            }
        };
        // Pending, though `now` was asked: the host put it off.
        let waits = MemberView { switching_to: Some("codex (gpt-5 · high)".to_owned()), ..lead.clone() };
        let pending = "lead1 changes to its backup's codex (gpt-5 · high) after its current turn.\n";
        each(&at(true), &waits, pending, pending);
        each(&at(false), &waits, pending, pending);
        // Done, though `now` was not asked: its seat runs its backup's runs, the refused ones on
        // the backup, with nothing to try again.
        let swapped = LimitView {
            coverage: Some(Coverage::Swapped { runs_on: "lead1-b".to_owned() }),
            ..usage_limit(None, today(14, 2))
        };
        let done = MemberView {
            harness: "codex".to_owned(),
            model: Some("gpt-5".to_owned()),
            effort: Some("high".to_owned()),
            running: false,
            limit: Some(swapped),
            ..lead.clone()
        };
        let history = "; cf4 history --of lead1 reads its earlier conversations";
        let now_on = "lead1 is now on its backup's codex (gpt-5 · high)";
        for call in [at(false), at(true)] {
            each(&call, &done, &format!("{now_on}{history}.\n"), &format!("{now_on}.\n"));
            // Idle in a terminal started on what it runs now: the same.
            each(
                &call,
                &MemberView { running: true, ..done.clone() },
                &format!("{now_on}{history}.\n"),
                &format!("{now_on}.\n"),
            );
        }
        // A terminal still on what it was started on: set from its next start, that terminal named.
        let differs = MemberView { running: true, started_on: Some("pi".to_owned()), ..done.clone() };
        let set = "lead1 is set to its backup's codex (gpt-5 · high), from its next start; its terminal runs pi";
        each(&at(true), &differs, &format!("{set}{history}.\n"), &format!("{set}.\n"));
        let at_rest = MemberView { restarts_at_rest: true, ..differs };
        let set =
            "lead1 is set to its backup's codex (gpt-5 · high), once its terminal is at rest; its terminal runs pi";
        each(&at(false), &at_rest, &format!("{set}{history}.\n"), &format!("{set}.\n"));
        // A person's Switch, plain and fresh, and a worker's moves: as ever.
        let switch = |skip_history| BoardCall::MemberSwitch {
            name: "lead1".to_owned(),
            harness: "codex".to_owned(),
            model: None,
            effort: None,
            read: None,
            now: false,
            skip_history,
        };
        assert_eq!(
            said(Channel::Cli, None, &switch(false), &done),
            "lead1 is switched to codex (gpt-5 · high): a new conversation, handed what is open; cf4 history reads the \
             earlier ones.\n"
        );
        assert_eq!(
            said(Channel::Mcp, Some(MemberRole::Chief), &switch(false), &waits),
            "lead1 is switched to codex (gpt-5 · high) once its turn ends: its terminal is then closed, and a new \
             conversation is started there and handed what is open.\n"
        );
        assert!(said(Channel::Cli, None, &switch(true), &done).contains("no hand-over"));
        let w1 = BoardCall::MemberToBackup { name: "w1".to_owned(), now: true };
        let moved = MoveView {
            task: "T-5".to_owned(),
            to: "w1-b".to_owned(),
            assignee: "w1-b".to_owned(),
            outcome: MoveOutcome::Moved,
            why: None,
        };
        let worker =
            BoardReply::MemberSwitched { member: plain("w1", MemberRole::Worker), moves: vec![moved], start: None };
        for (channel, role) in [(Channel::Cli, None), (Channel::Mcp, Some(MemberRole::Chief))] {
            assert_eq!(reply_at(channel, role, &w1, &worker, NOW), "Moved T-5 to @w1-b.\n");
        }
        // The board's row: a pending change, from whatever source, to its target only.
        let board = BoardView {
            members: vec![MemberView { switching_to: Some("claude".to_owned()), ..lead }],
            tasks: Vec::new(),
            ..a_board()
        };
        let row = render(Channel::Cli, Reader::PERSON, true, &BoardReply::Board { board }, NOW);
        assert!(row.contains("  lead1  lead  pi; changes to claude after this turn  "), "{row}");
        assert!(!row.contains("switched") && !row.contains("backup"), "{row}");
    }

    /// `QM-10`, `QM-A20` (renderer and `not_done` only, with host words as fixtures): the person's
    /// Start (`MemberStart`, the person's alone, on the command line) that failed says so with each
    /// task's reason as the host joined them, and never that it started, whatever limit the member
    /// still has; `not_done` makes it a failure. A clean Start says it started and is none. This
    /// proves no restart: that is the host's (`B/tests/terminals.rs`).
    #[test]
    fn a_persons_failed_start_says_each_tasks_reason_and_never_that_it_started() {
        let held = LimitView {
            coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }),
            ..usage_limit(Some("T-9"), today(14, 2))
        };
        let member = MemberView { limit: Some(held), running: false, ..plain("w3", MemberRole::Worker) };
        let call = BoardCall::MemberStart { name: "w3".to_owned() };
        // As the host words them: an unconfirmed stop (`lifecycle.rs` `END_NOT_CONFIRMED`), and a
        // launch's own reason, each after its task's terminal, joined by "; ".
        let stop = "T-9's terminal: its previous terminal could not be confirmed stopped; stop the whole member again \
                    and start only after the board confirms all terminals have stopped";
        let launch = "T-12's terminal: pi could not be launched: exit status 127";
        for why in [stop.to_owned(), launch.to_owned(), format!("{stop}; {launch}")] {
            let failed = BoardReply::MemberStarted { member: member.clone(), failed: Some(why.clone()) };
            let text = reply_at(Channel::Cli, None, &call, &failed, NOW);
            assert_eq!(text, format!("w3 could not be started: {why}\n"));
            assert!(!text.contains("is started") && !text.contains("try @") && !text.contains("limit"), "{text}");
            assert!(crate::not_done(&failed), "{failed:?}");
        }
        let started = BoardReply::MemberStarted { member: MemberView { running: true, ..member }, failed: None };
        assert_eq!(reply_at(Channel::Cli, None, &call, &started, NOW), "w3 is started.\n");
        assert!(!crate::not_done(&started));
        // A standing seat's: by the seat's own name and failure, with no task (`QM-A20`).
        let seat =
            LimitView { coverage: Some(Coverage::Held { why: HeldWhy::NoBackup }), ..usage_limit(None, today(14, 2)) };
        let seat = MemberView { limit: Some(seat), running: false, ..plain("lead1", MemberRole::Lead) };
        let why = "its previous terminal could not be confirmed stopped; stop the whole member again and start only \
                   after the board confirms all terminals have stopped";
        let failed = BoardReply::MemberStarted { member: seat, failed: Some(why.to_owned()) };
        let text = reply_at(Channel::Cli, None, &BoardCall::MemberStart { name: "lead1".to_owned() }, &failed, NOW);
        assert_eq!(text, format!("lead1 could not be started: {why}\n"));
        assert!(!text.contains("T-") && !text.contains("is started") && !text.contains("try @"), "{text}");
        assert!(crate::not_done(&failed), "{failed:?}");
    }

    /// `TO-03`: `cf4 board` shows discreet non-success outcomes (`done (blocked)`,
    /// `finished (partial)`, `finished by lead1 (blocked)`, `checked by chief (partial)`), stays
    /// quiet on `success`, and still displays `(needs T-...)` for lined dependents of non-success
    /// prerequisites; `cf4 task show` shows `Outcome: <word>` and explains `outcome_needs` (alone
    /// and combined with `cancelled_needs`) with channel- and role-appropriate next steps.
    #[test]
    fn board_and_task_show_render_outcomes_and_outcome_needs_guidance() {
        let done_blocked = TaskView {
            id: "T-1".to_owned(),
            title: "Push".to_owned(),
            state: TaskState::Done,
            outcome: Some(TaskOutcome::Blocked),
            ..a_task()
        };
        let finished_partial = TaskView {
            id: "T-2".to_owned(),
            title: "Docs".to_owned(),
            state: TaskState::Finished,
            outcome: Some(TaskOutcome::Partial),
            ..a_task()
        };
        let finished_success = TaskView {
            id: "T-3".to_owned(),
            title: "Tests".to_owned(),
            state: TaskState::Finished,
            outcome: Some(TaskOutcome::Success),
            ..a_task()
        };
        let lead_checked = TaskView {
            id: "T-4".to_owned(),
            title: "Feature".to_owned(),
            state: TaskState::Checked,
            assignee: Some("lead1".to_owned()),
            assignee_role: Some(MemberRole::Lead),
            checked: Some(cf_proto::CheckView { by: "chief".to_owned(), what: "spot-checked".to_owned() }),
            outcome: Some(TaskOutcome::Partial),
            ..a_task()
        };
        let lined_dep = TaskView {
            id: "T-5".to_owned(),
            title: "Followup".to_owned(),
            state: TaskState::Lined,
            needs: Some(vec!["T-2".to_owned(), "T-3".to_owned()]),
            outcome_needs: vec![OutcomeNeed { id: "T-2".to_owned(), outcome: TaskOutcome::Partial }],
            outcome: None,
            result: None,
            parent_feature_id: None,
            ..a_task()
        };
        let board_view = BoardView {
            tasks: vec![
                done_blocked.clone(),
                finished_partial.clone(),
                finished_success.clone(),
                lead_checked.clone(),
                lined_dep.clone(),
            ],
            ..a_board()
        };
        let rendered_board = board_as(&board_view, Reader::PERSON, NOW);
        assert!(rendered_board.contains("T-1  done (blocked)  w1  Push\n"), "{rendered_board}");
        assert!(rendered_board.contains("T-2  finished (partial)  w1  Docs\n"), "{rendered_board}");
        assert!(rendered_board.contains("T-3  finished  w1  Tests\n"), "success stays quiet: {rendered_board}");
        assert!(!rendered_board.contains("(success)"), "{rendered_board}");
        assert!(rendered_board.contains("T-4  checked by chief (partial)  lead1  Feature\n"), "{rendered_board}");
        assert!(
            rendered_board.contains("T-5  in line  w1  Followup  (needs T-2)\n"),
            "T-3 (success) is satisfied, T-2 (partial) still blocks T-5: {rendered_board}"
        );

        // `task show` renders `Outcome: <word>` whenever `outcome.is_some()`.
        let shown_ok = shown_as(None, Channel::Cli, &finished_success);
        assert!(shown_ok.contains("\nOutcome: success\nResult: THE WHOLE RESULT\n"), "{shown_ok}");
        let shown_blocked = shown_as(None, Channel::Cli, &done_blocked);
        assert!(
            shown_blocked.contains("T-1  done (blocked)  w1  Push\n") && shown_blocked.contains("\nOutcome: blocked\n"),
            "{shown_blocked}"
        );

        // `BoardReply::Accept` stays quiet on success and names non-success outcomes.
        assert_eq!(
            reply_for(Channel::Cli, &BoardReply::Accept { task: finished_success }),
            "T-3 is accepted: it is finished. Nothing in the project's folder was changed by accepting it.\n"
        );
        assert_eq!(
            reply_for(Channel::Cli, &BoardReply::Accept { task: finished_partial }),
            "T-2 is accepted: it is finished (partial). Nothing in the project's folder was changed by accepting it.\n"
        );

        // `task show` on a Lined task held by `outcome_needs` (owner vs non-owner, CLI vs MCP).
        let held = TaskView { owner: Some("lead1".to_owned()), caller_owns: true, ..lined_dep };
        let cli_owner = shown_as(Some(MemberRole::Lead), Channel::Cli, &held);
        assert!(
            cli_owner.contains(
                "T-2 finished with outcome partial, and T-5 cannot start while it still needs it. It also needs T-3.\n\
                 To go on without it: cf4 task edit T-5 --needs T-3 (name a replacement in --needs too, if one is needed). \
                 Or cancel T-5: cf4 task cancel T-5.\n"
            ),
            "{cli_owner}"
        );
        let mcp_owner = shown_as(Some(MemberRole::Lead), Channel::Mcp, &held);
        assert!(
            mcp_owner.contains("To go on without it: call `task_edit` with `task_id: \"T-5\"` and `needs: [\"T-3\"]`"),
            "{mcp_owner}"
        );
        let not_owner = TaskView { caller_owns: false, ..held };
        let chief_non_owner = shown_as(Some(MemberRole::Chief), Channel::Cli, &not_owner);
        assert!(
            chief_non_owner.contains(
                "Its owner, lead1, or the user may edit its needs. You may cancel T-5: cf4 task cancel T-5.\n"
            ),
            "{chief_non_owner}"
        );
        let worker_view = shown_as(Some(MemberRole::Worker), Channel::Cli, &not_owner);
        assert!(
            worker_view.contains("Its owner, lead1, or the user may edit its needs or cancel it.\n"),
            "{worker_view}"
        );

        // Combined `cancelled_needs` + mixed `outcome_needs` + remaining unmet need.
        let combined = TaskView {
            id: "T-9".to_owned(),
            state: TaskState::Backlog,
            assignee: None,
            needs: Some(vec!["T-1".to_owned(), "T-2".to_owned(), "T-4".to_owned(), "T-8".to_owned()]),
            cancelled_needs: vec!["T-1".to_owned()],
            outcome_needs: vec![
                OutcomeNeed { id: "T-2".to_owned(), outcome: TaskOutcome::Partial },
                OutcomeNeed { id: "T-4".to_owned(), outcome: TaskOutcome::Blocked },
            ],
            owner: Some("chief".to_owned()),
            caller_owns: true,
            outcome: None,
            result: None,
            parent_feature_id: None,
            ..a_task()
        };
        let shown_combined = shown_as(Some(MemberRole::Chief), Channel::Cli, &combined);
        assert!(
            shown_combined.contains(
                "T-1 was cancelled and T-2 (partial) and T-4 (blocked) did not finish as success, and T-9 cannot start while it still needs them. It also needs T-8.\n\
                 To go on without them: cf4 task edit T-9 --needs T-8"
            ),
            "{shown_combined}"
        );
    }

    /// `SW-02` / `SW-04`: `Off::Starting` renders as `"starting"` (never `"ready"` or `"ended"`),
    /// `pending_switch.waiting_on` appears concisely on the board row, and every `SwitchStart`
    /// variant plus `MemberSwitchNow` renders honestly without banned promises or agent CLI leaks.
    #[test]
    fn switch_start_variants_member_switch_now_off_starting_and_pending_waiting_reason() {
        // 1. `Off::Starting` renders `"starting"` on standing seats and workers alike (never `"ready"` or `"ended"`).
        let chief_starting = MemberView {
            running: false,
            status: None,
            off: Some(Off::Starting),
            held: Some("terminal has not started yet".to_owned()),
            unread: 1,
            ..plain("chief", MemberRole::Chief)
        };
        assert_eq!(member_status(&chief_starting, &[], Reader::PERSON, NOW), "starting");
        let counsel_starting = MemberView {
            running: false,
            status: None,
            off: Some(Off::Starting),
            ..plain("counsel", MemberRole::Counsel)
        };
        assert_eq!(member_status(&counsel_starting, &[], Reader::PERSON, NOW), "starting");
        let worker_starting = MemberView {
            running: false,
            status: None,
            off: Some(Off::Starting),
            held: Some("terminal has not started yet".to_owned()),
            ..plain("w1", MemberRole::Worker)
        };
        let t1 = TaskView { state: TaskState::Queued, ..a_task() };
        assert_eq!(member_status(&worker_starting, &[&t1], Reader::PERSON, NOW), "busy on T-1 (starting)");
        assert_eq!(member_status(&worker_starting, &[], Reader::PERSON, NOW), "starting");

        let board_starting =
            BoardView { members: vec![chief_starting.clone(), counsel_starting], tasks: Vec::new(), ..a_board() };
        let rendered_starting = board_as(&board_starting, Reader::PERSON, NOW);
        assert!(rendered_starting.contains("  chief  chief  pi  starting  1 unread"), "{rendered_starting}");
        assert!(rendered_starting.contains("  counsel  counsel  pi  starting\n"), "{rendered_starting}");
        assert!(
            !rendered_starting.to_ascii_lowercase().contains("ready")
                && !rendered_starting.to_ascii_lowercase().contains("ended"),
            "{rendered_starting}"
        );

        // 2. `cf4 board` includes `pending_switch.waiting_on` concisely when present, and preserves
        // exact format when `pending_switch` is `None`.
        let lead_waiting = MemberView {
            switching_to: Some("codex (gpt-6)".to_owned()),
            pending_switch: Some(cf_proto::PendingSwitchView {
                to: "codex (gpt-6)".to_owned(),
                skip_history: false,
                swap: false,
                waiting_on: Some("it is working on a turn".to_owned()),
            }),
            ..plain("lead1", MemberRole::Lead)
        };
        let lead_no_reason = MemberView {
            switching_to: Some("claude".to_owned()),
            pending_switch: None,
            ..plain("lead2", MemberRole::Lead)
        };
        let board_pending =
            BoardView { members: vec![lead_waiting.clone(), lead_no_reason], tasks: Vec::new(), ..a_board() };
        let rendered_pending = board_as(&board_pending, Reader::PERSON, NOW);
        assert!(
            rendered_pending
                .contains("  lead1  lead  pi; changes to codex (gpt-6) after this turn (it is working on a turn)  "),
            "{rendered_pending}"
        );
        assert!(
            rendered_pending.contains("  lead2  lead  pi; changes to claude after this turn  "),
            "{rendered_pending}"
        );

        // 3. Every `SwitchStart` variant rendered via `MemberSwitch` and `MemberSwitchNow`.
        let sw_call = |skip_history| BoardCall::MemberSwitch {
            name: "chief".to_owned(),
            harness: "codex".to_owned(),
            model: Some("gpt-6".to_owned()),
            effort: None,
            read: None,
            now: false,
            skip_history,
        };
        let sw_now = BoardCall::MemberSwitchNow { name: "chief".to_owned() };
        let switched_chief = MemberView {
            harness: "codex".to_owned(),
            model: Some("gpt-6".to_owned()),
            ..plain("chief", MemberRole::Chief)
        };

        // 3a. Deferred (person non-swap): target, waiting reason, and immediate cut hint.
        let deferred_reply = BoardReply::MemberSwitched {
            member: MemberView { name: "chief".to_owned(), role: MemberRole::Chief, ..lead_waiting.clone() },
            moves: Vec::new(),
            start: Some(SwitchStart::Deferred),
        };
        let deferred_text = reply_at(Channel::Cli, None, &sw_call(false), &deferred_reply, NOW);
        assert!(
            deferred_text.contains("chief is switched to codex (gpt-6) once its turn ends")
                && deferred_text.contains("Waiting on: it is working on a turn.")
                && deferred_text.contains("cf4 team switch chief --now"),
            "{deferred_text}"
        );
        // Deferred swap does NOT suggest `cf4 team switch <name> --now`.
        let deferred_swap = BoardReply::MemberSwitched {
            member: MemberView {
                pending_switch: Some(cf_proto::PendingSwitchView {
                    to: "codex (gpt-6)".to_owned(),
                    skip_history: false,
                    swap: true,
                    waiting_on: Some("it is working on a turn".to_owned()),
                }),
                ..lead_waiting
            },
            moves: Vec::new(),
            start: Some(SwitchStart::Deferred),
        };
        let swap_text = reply_at(Channel::Cli, None, &sw_call(false), &deferred_swap, NOW);
        assert!(
            swap_text.contains("Waiting on: it is working on a turn.") && !swap_text.contains("--now"),
            "{swap_text}"
        );

        // 3b. HandoverQueued (both `MemberSwitch` and `MemberSwitchNow`): honest progress, not running/ready.
        let queued = BoardReply::MemberSwitched {
            member: MemberView { off: Some(Off::Starting), running: false, ..switched_chief.clone() },
            moves: Vec::new(),
            start: Some(SwitchStart::HandoverQueued),
        };
        for call in [&sw_call(false), &sw_now] {
            let text = reply_at(Channel::Cli, None, call, &queued, NOW);
            assert!(
                text.contains("chief is switched to codex (gpt-6)")
                    && text.contains("hand-over queued")
                    && text.contains("new terminal starting")
                    && text.contains("cf4 history"),
                "{call:?}: {text}"
            );
            for false_claim in ["ready", "running", "idle until it is told something", "waiting for your message"] {
                assert!(!text.to_ascii_lowercase().contains(false_claim), "{call:?}: {text}");
            }
        }

        // 3c. Spawned (`--fresh` and `MemberSwitchNow`): no banned copy, mentions `cf4 history`.
        let spawned = BoardReply::MemberSwitched {
            member: MemberView { running: true, ..switched_chief.clone() },
            moves: Vec::new(),
            start: Some(SwitchStart::Spawned),
        };
        let spawned_fresh = reply_at(Channel::Cli, None, &sw_call(true), &spawned, NOW);
        assert!(
            spawned_fresh.contains("chief is switched to codex (gpt-6)")
                && spawned_fresh.contains("new terminal started")
                && spawned_fresh.contains("no hand-over")
                && spawned_fresh.contains("cf4 history"),
            "{spawned_fresh}"
        );
        for banned in ["0 tokens", "waiting for your message", "idle until it is told something"] {
            assert!(!spawned_fresh.contains(banned), "{spawned_fresh}");
        }
        let spawned_now = reply_at(Channel::Cli, None, &sw_now, &spawned, NOW);
        assert!(
            spawned_now.contains("chief is switched to codex (gpt-6)")
                && spawned_now.contains("new terminal started")
                && spawned_now.contains("cf4 history"),
            "{spawned_now}"
        );

        // 3d. NotStarted: switch applied, terminal not started with reason.
        let not_started = BoardReply::MemberSwitched {
            member: switched_chief.clone(),
            moves: Vec::new(),
            start: Some(SwitchStart::NotStarted { why: "project is paused".to_owned() }),
        };
        for call in [&sw_call(true), &sw_now] {
            let text = reply_at(Channel::Cli, None, call, &not_started, NOW);
            assert!(
                text.contains("chief is switched to codex (gpt-6)")
                    && text.contains("new terminal was not started (project is paused)"),
                "{call:?}: {text}"
            );
        }

        // 3e. StartFailed: switch applied, start failed with reason and actionable recovery (`cf4 team start`).
        let start_failed = BoardReply::MemberSwitched {
            member: MemberView {
                running: false,
                off: Some(Off::Ended),
                held: Some("codex could not be launched: No such file".to_owned()),
                ..switched_chief
            },
            moves: Vec::new(),
            start: Some(SwitchStart::StartFailed { why: "codex could not be launched: No such file".to_owned() }),
        };
        for call in [&sw_call(true), &sw_now] {
            let text = reply_at(Channel::Cli, None, call, &start_failed, NOW);
            assert!(
                text.contains("chief is switched to codex (gpt-6)")
                    && text.contains("starting the new terminal failed: codex could not be launched: No such file")
                    && text.contains("cf4 team start chief"),
                "{call:?}: {text}"
            );
        }

        // 4. Agent readers over MCP never see `cf4 ` hints for any `SwitchStart` variant.
        for reply in [&deferred_reply, &queued, &spawned, &not_started, &start_failed] {
            let text = reply_at(Channel::Mcp, Some(MemberRole::Chief), &sw_now, reply, NOW);
            assert!(!text.contains("cf4 "), "{reply:?}: {text}");
        }
    }

    /// `ITCS-02`: compact `LogPage`, full `LogPage` read/unread/withheld status tags, explicit
    /// empty-search `LogPage` messages, `Board` empty active/waiting filter messages, and
    /// `Message` `queued_while_working` wording across both CLI and MCP.
    #[test]
    fn inspection_tools_and_mid_turn_queue_rendering_match_across_cli_and_mcp() {
        let mut read_msg = note(MessageKind::Note, "w1", Some("T-3"));
        read_msg.id = "m-10".to_owned();
        read_msg.read_at_ms = Some(5);
        read_msg.body = "Read body".to_owned();

        let mut unread_msg = note(MessageKind::Question, "chief", None);
        unread_msg.id = "m-11".to_owned();
        unread_msg.body = "Unread body".to_owned();

        let mut unreached_msg = note(MessageKind::Task, "w2", Some("T-4"));
        unreached_msg.id = "m-12".to_owned();
        unreached_msg.unreached = true;
        unreached_msg.body = "Unreached body".to_owned();

        let mut pending_msg = note(MessageKind::Note, "chief", None);
        pending_msg.id = "m-13".to_owned();
        pending_msg.from = "counsel".to_owned();
        pending_msg.withheld = Some(cf_proto::Withheld::Pending);
        pending_msg.body = "Pending draft".to_owned();

        let mut declined_msg = pending_msg.clone();
        declined_msg.id = "m-14".to_owned();
        declined_msg.withheld = Some(cf_proto::Withheld::Declined);
        declined_msg.body = "Declined draft".to_owned();

        let mut replaced_msg = note(MessageKind::Handover, "lead1", None);
        replaced_msg.id = "m-15".to_owned();
        replaced_msg.withheld = Some(cf_proto::Withheld::Replaced);
        replaced_msg.body = "Old handover".to_owned();

        let messages = vec![read_msg, unread_msg, unreached_msg, pending_msg, declined_msg, replaced_msg];
        let log_call = |task_id: Option<&str>, find: Option<&str>, compact: bool| BoardCall::LogPage {
            task_id: task_id.map(str::to_owned),
            before_id: None,
            limit: None,
            find: find.map(str::to_owned),
            compact,
            message_id: None,
        };
        let full_call = log_call(None, None, false);
        let compact_call = log_call(None, None, true);
        let page_reply = BoardReply::LogPage { messages, has_more: true };

        for (channel, role) in [(Channel::Cli, None), (Channel::Mcp, Some(MemberRole::Counsel))] {
            let full = reply_at(channel, role, &full_call, &page_reply, NOW);
            for expected in [
                "m-10 · note from chief to w1 · T-3 · read\nRead body\n---\n",
                "m-11 · question from chief to chief · unread\nUnread body\n---\n",
                "m-12 · task from chief to w2 · T-4 · unread (unreached)\nUnreached body\n---\n",
                "m-13 · note from counsel to chief · pending approval\nPending draft\n---\n",
                "m-14 · note from counsel to chief · declined\nDeclined draft\n---\n",
                "m-15 · hand-over from chief to lead1 · replaced\nOld handover\n---\n",
                "Older messages remain before m-10.\n",
            ] {
                assert!(full.contains(expected), "{channel:?} missing {expected:?} in:\n{full}");
            }

            let compact = reply_at(channel, role, &compact_call, &page_reply, NOW);
            assert!(!compact.contains("\n---\n"), "compact must not include multi-line separators:\n{compact}");
            assert_eq!(
                compact,
                concat!(
                    "m-10 · note · chief -> w1 · T-3 · read: Read body\n",
                    "m-11 · question · chief -> chief · unread: Unread body\n",
                    "m-12 · task · chief -> w2 · T-4 · unread (unreached): Unreached body\n",
                    "m-13 · note · counsel -> chief · pending approval: Pending draft\n",
                    "m-14 · note · counsel -> chief · declined: Declined draft\n",
                    "m-15 · hand-over · chief -> lead1 · replaced: Old handover\n",
                    "Older messages remain before m-10.\n",
                )
            );
        }

        // Empty `LogPage`: unfiltered keeps "Nothing was written here yet.", filtered says explicitly what missed.
        let empty_reply = BoardReply::LogPage { messages: Vec::new(), has_more: false };
        assert_eq!(reply_at(Channel::Cli, None, &full_call, &empty_reply, NOW), "Nothing was written here yet.\n");
        for (channel, role) in [(Channel::Cli, None), (Channel::Mcp, Some(MemberRole::Counsel))] {
            let by_find = reply_at(channel, role, &log_call(None, Some("unicorn"), false), &empty_reply, NOW);
            assert_eq!(by_find, "No messages matched find \"unicorn\".\n");
            let by_task = reply_at(channel, role, &log_call(Some("T-99"), None, false), &empty_reply, NOW);
            assert_eq!(by_task, "No messages matched task T-99.\n");
            let by_both = reply_at(channel, role, &log_call(Some("T-99"), Some("unicorn"), true), &empty_reply, NOW);
            assert_eq!(by_both, "No messages matched task T-99, find \"unicorn\".\n");
        }

        // Empty filtered `Board`: explicit empty-filter lines vs unfiltered "none yet".
        let empty_board = BoardReply::Board { board: BoardView { tasks: Vec::new(), ..a_board() } };
        for (channel, role) in [(Channel::Cli, None), (Channel::Mcp, Some(MemberRole::Chief))] {
            let unfiltered = reply_at(channel, role, &BoardCall::Show { tasks: None }, &empty_board, NOW);
            assert!(unfiltered.contains("Tasks\n  none yet\n"), "{channel:?}: {unfiltered}");

            let active =
                reply_at(channel, role, &BoardCall::Show { tasks: Some(BoardTaskFilter::Active) }, &empty_board, NOW);
            assert!(active.contains("Tasks\n  No active tasks match.\n"), "{channel:?}: {active}");
            assert!(!active.contains("  none yet\n"), "{channel:?}: {active}");

            let waiting =
                reply_at(channel, role, &BoardCall::Show { tasks: Some(BoardTaskFilter::Waiting) }, &empty_board, NOW);
            assert!(waiting.contains("Tasks\n  No waiting tasks match.\n"), "{channel:?}: {waiting}");
            assert!(!waiting.contains("  none yet\n"), "{channel:?}: {waiting}");
        }

        // `BoardReply::Message` with `queued_while_working: true` vs `false` (and withheld stays pending).
        let say_call =
            BoardCall::Say { to: "w1".to_owned(), body: "Update".to_owned(), task_id: Some("T-1".to_owned()) };
        let queued = BoardReply::Message {
            message: note(MessageKind::Note, "w1", Some("T-1")),
            queued_while_working: true,
            held_retry: None,
        };
        let idle = BoardReply::Message {
            message: note(MessageKind::Note, "w1", Some("T-1")),
            queued_while_working: false,
            held_retry: None,
        };
        let mut pending = note(MessageKind::Note, "chief", None);
        pending.withheld = Some(cf_proto::Withheld::Pending);
        let pending_reply = BoardReply::Message { message: pending, queued_while_working: true, held_retry: None };

        for (channel, role) in [(Channel::Cli, Some(MemberRole::Lead)), (Channel::Mcp, Some(MemberRole::Lead))] {
            assert_eq!(
                reply_at(channel, role, &say_call, &queued, NOW),
                "m-4 is sent to w1 (queued while working — delivered when its current turn ends or before finish).\n"
            );
            assert_eq!(reply_at(channel, role, &say_call, &idle, NOW), "m-4 is sent to w1.\n");
            let withheld_text = reply_at(channel, Some(MemberRole::Counsel), &say_call, &pending_reply, NOW);
            assert!(
                withheld_text.starts_with("m-4 is queued for the user's approval before delivery to chief.\n")
                    && !withheld_text.contains("queued while working"),
                "{channel:?}: {withheld_text}"
            );
        }
    }

    #[test]
    fn held_task_lines_and_held_retry_feedback_match_channel_and_audience() {
        use cf_proto::board::{BackupHold, Coverage, HeldRetry, HeldWhy, TaskRefusalView};

        const NOW: u64 = 1_776_000_000_000;
        let task_with = |coverage: Coverage| {
            let mut task = a_task();
            task.id = "T-7".to_owned();
            task.state = TaskState::Working;
            task.assignee = Some("w1".to_owned());
            task.owner = Some("lead1".to_owned());
            task.caller_owns = true;
            task.refusal = Some(TaskRefusalView {
                member: "w1".to_owned(),
                heading: "Usage limit reached".to_owned(),
                at_ms: NOW,
                coverage,
            });
            task
        };

        let retryable = [
            Coverage::Held { why: HeldWhy::NoBackup },
            Coverage::Held { why: HeldWhy::BackupLeft },
            Coverage::Held { why: HeldWhy::BackupStopped },
            Coverage::Held { why: HeldWhy::BackupBusy { task: "T-9".to_owned() } },
            Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Model } },
            Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Errors } },
            Coverage::Held { why: HeldWhy::BackupHeld { hold: BackupHold::Other } },
            Coverage::Held { why: HeldWhy::AlreadyMoved },
            Coverage::Held { why: HeldWhy::AlreadySwapped },
        ];
        for cov in &retryable {
            let task = task_with(cov.clone());
            let board_reply = BoardReply::Board { board: BoardView { tasks: vec![task.clone()], ..a_board() } };
            let task_reply = BoardReply::Task { task: task.clone() };
            for (call, reply) in [
                (BoardCall::Show { tasks: None }, &board_reply),
                (BoardCall::TaskShow { task_id: Some("T-7".to_owned()) }, &task_reply),
            ] {
                // Coordinators (Chief, Lead): no heading, no clock time, channel-appropriate actions WITH retry.
                for role in [Some(MemberRole::Chief), Some(MemberRole::Lead)] {
                    let cli = reply_at(Channel::Cli, role, &call, reply, NOW);
                    assert!(cli.contains("on hold with @w1"), "{role:?} cli:\n{cli}");
                    assert!(cli.contains("cf4 say w1 --task T-7 \"<text>\""), "{role:?} cli:\n{cli}");
                    assert!(cli.contains("cf4 task assign T-7 <name>"), "{role:?} cli:\n{cli}");
                    assert!(cli.contains("cf4 task cancel T-7"), "{role:?} cli:\n{cli}");
                    assert!(!cli.contains("say T-7"), "never teach say T-n: {cli}");
                    assert!(!cli.contains("Usage limit"), "{cli}");
                    assert!(!cli.contains("task_assign") && !cli.contains("task_cancel"), "{cli}");

                    let mcp = reply_at(Channel::Mcp, role, &call, reply, NOW);
                    assert!(mcp.contains("on hold with @w1"), "{role:?} mcp:\n{mcp}");
                    assert!(mcp.contains("`say` with `to: \"w1\"`, `task_id: \"T-7\"`"), "{role:?} mcp:\n{mcp}");
                    assert!(mcp.contains("`task_assign`") && mcp.contains("`task_cancel`"), "{role:?} mcp:\n{mcp}");
                    assert!(!mcp.contains("cf4"), "MCP must never contain cf4 syntax:\n{mcp}");
                    assert!(!mcp.contains("Usage limit"), "{mcp}");
                }

                // Worker: state only, no heading, no coordinator actions.
                for channel in [Channel::Cli, Channel::Mcp] {
                    let worker = reply_at(channel, Some(MemberRole::Worker), &call, reply, NOW);
                    assert!(worker.contains("on hold with @w1"), "{channel:?} worker:\n{worker}");
                    assert!(!worker.contains("Usage limit"), "{worker}");
                    assert!(!worker.contains("cf4 ") && !worker.contains("task_assign"), "{worker}");
                }

                // Person & Counsel: full diagnostic heading retained.
                for (channel, role) in [(Channel::Cli, None), (Channel::Mcp, Some(MemberRole::Counsel))] {
                    let diag = reply_at(channel, role, &call, reply, NOW);
                    assert!(diag.contains("Usage limit reached"), "{role:?} diag:\n{diag}");
                }
            }
        }

        // MoveNotCommitted: coordinator gets reassign/cancel ONLY (no retry call!).
        {
            let task = task_with(Coverage::Held { why: HeldWhy::MoveNotCommitted { to: "w1-b".to_owned() } });
            let reply = BoardReply::Task { task };
            let call = BoardCall::TaskShow { task_id: Some("T-7".to_owned()) };
            let cli = reply_at(Channel::Cli, Some(MemberRole::Chief), &call, &reply, NOW);
            assert!(cli.contains("cf4 task assign T-7 <name>") && cli.contains("cf4 task cancel T-7"), "{cli}");
            assert!(!cli.contains("cf4 say ") && !cli.contains("Usage limit"), "{cli}");

            let mcp = reply_at(Channel::Mcp, Some(MemberRole::Chief), &call, &reply, NOW);
            assert!(mcp.contains("`task_assign`") && mcp.contains("`task_cancel`"), "{mcp}");
            assert!(!mcp.contains("`say`") && !mcp.contains("cf4") && !mcp.contains("Usage limit"), "{mcp}");
        }

        // Blocked: "Only the user can stop w1." — NO call at all (`T-1393 §4.3`).
        {
            let task = task_with(Coverage::Blocked { to: "w1-b".to_owned() });
            let reply = BoardReply::Task { task };
            let call = BoardCall::TaskShow { task_id: Some("T-7".to_owned()) };
            for channel in [Channel::Cli, Channel::Mcp] {
                let text = reply_at(channel, Some(MemberRole::Chief), &call, &reply, NOW);
                assert!(text.contains("Only the user can stop w1."), "{channel:?}: {text}");
                assert!(
                    !text.contains("cf4 ") && !text.contains("task_assign") && !text.contains("Usage limit"),
                    "{text}"
                );
            }
        }

        // Moving / Moved: no heading and no retry/reassign prompt for coordinators.
        for cov in [Coverage::Moving { to: "w1-b".to_owned() }, Coverage::Moved { to: "w1-b".to_owned(), by: None }] {
            let task = task_with(cov);
            let reply = BoardReply::Task { task };
            let call = BoardCall::TaskShow { task_id: Some("T-7".to_owned()) };
            for channel in [Channel::Cli, Channel::Mcp] {
                let text = reply_at(channel, Some(MemberRole::Chief), &call, &reply, NOW);
                assert!(!text.contains("Usage limit"), "{channel:?}: {text}");
                assert!(!text.contains("cf4 ") && !text.contains("task_assign"), "{channel:?}: {text}");
            }
        }

        // Non-owner coordinators (`caller_owns: false`): Chief viewing a Lead-owned held task gets
        // `owned by @lead1` and `Cancel:` ONLY (no Retry/Reassign); a sibling Lead gets `owned by
        // @lead1` ONLY (no Retry/Reassign/Cancel).
        {
            let mut non_owned = task_with(Coverage::Held { why: HeldWhy::NoBackup });
            non_owned.owner = Some("lead1".to_owned());
            non_owned.caller_owns = false;
            let board_reply = BoardReply::Board { board: BoardView { tasks: vec![non_owned.clone()], ..a_board() } };
            let task_reply = BoardReply::Task { task: non_owned };
            for (call, reply) in [
                (BoardCall::Show { tasks: None }, &board_reply),
                (BoardCall::TaskShow { task_id: Some("T-7".to_owned()) }, &task_reply),
            ] {
                let chief_cli = reply_at(Channel::Cli, Some(MemberRole::Chief), &call, reply, NOW);
                assert!(
                    chief_cli.contains("owned by @lead1") && chief_cli.contains("Cancel: cf4 task cancel T-7."),
                    "{chief_cli}"
                );
                assert!(
                    !chief_cli.contains("Retry:")
                        && !chief_cli.contains("Reassign:")
                        && !chief_cli.contains("cf4 say ")
                        && !chief_cli.contains("cf4 task assign"),
                    "{chief_cli}"
                );

                let chief_mcp = reply_at(Channel::Mcp, Some(MemberRole::Chief), &call, reply, NOW);
                assert!(
                    chief_mcp.contains("owned by @lead1") && chief_mcp.contains("Cancel: call `task_cancel`"),
                    "{chief_mcp}"
                );
                assert!(
                    !chief_mcp.contains("Retry:")
                        && !chief_mcp.contains("Reassign:")
                        && !chief_mcp.contains("`say`")
                        && !chief_mcp.contains("`task_assign`")
                        && !chief_mcp.contains("cf4"),
                    "{chief_mcp}"
                );

                for channel in [Channel::Cli, Channel::Mcp] {
                    let other_lead = reply_at(channel, Some(MemberRole::Lead), &call, reply, NOW);
                    assert!(other_lead.contains("owned by @lead1"), "{channel:?}: {other_lead}");
                    assert!(
                        !other_lead.contains("Retry:")
                            && !other_lead.contains("Reassign:")
                            && !other_lead.contains("Cancel:")
                            && !other_lead.contains("cf4 ")
                            && !other_lead.contains("`task_"),
                        "{channel:?}: {other_lead}"
                    );
                }
            }
        }

        // Honest held-retry feedback on `BoardReply::Message` renders cleanly on CLI and MCP.
        let say_call =
            BoardCall::Say { to: "w1".to_owned(), body: "Try again".to_owned(), task_id: Some("T-7".to_owned()) };
        let taken = BoardReply::Message {
            message: note(MessageKind::Note, "w1", Some("T-7")),
            queued_while_working: false,
            held_retry: Some(HeldRetry::Taken),
        };
        let not_taken = BoardReply::Message {
            message: note(MessageKind::Note, "w1", Some("T-7")),
            queued_while_working: false,
            held_retry: Some(HeldRetry::NotTaken { why: "its stop is not confirmed yet".to_owned() }),
        };
        for channel in [Channel::Cli, Channel::Mcp] {
            let taken_out = reply_at(channel, Some(MemberRole::Chief), &say_call, &taken, NOW);
            assert_eq!(taken_out, "m-4 is sent to w1.\nRetry taken: one retry scheduled for @w1.\n");
            let not_taken_out = reply_at(channel, Some(MemberRole::Chief), &say_call, &not_taken, NOW);
            assert_eq!(not_taken_out, "m-4 is sent to w1.\nRetry not taken: its stop is not confirmed yet.\n");
            assert!(!taken_out.contains("cf4") && !not_taken_out.contains("cf4"));
        }
    }

    #[test]
    fn memory_search_saved_ack_and_task_checks_blind_render_honestly() {
        use cf_proto::{
            MemoryBasis, MemoryFreshness, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryRecordView, MemorySavedAck,
            MemoryScope, MemorySearchHit, MemoryTopic, MemoryVerdict, MemoryWithdrawnAck,
        };

        let search_reply = BoardReply::MemorySearch {
            hits: vec![
                MemorySearchHit {
                    record: MemoryRecordView {
                        handle: "M-3".to_owned(),
                        author: "r1".to_owned(),
                        author_role: "reviewer".to_owned(),
                        created_at_ms: 1_764_672_069_000,
                        origin: MemoryOrigin::Finish,
                        scope: MemoryScope::Task,
                        source_task_id: Some("T-5".to_owned()),
                        source_removed: false,
                        source_cancelled: true,
                        kind: MemoryKind::Verification,
                        topic: MemoryTopic::Test,
                        summary: Some("Auth suite passed locally on macOS.".to_owned()),
                        limitation: MemoryLimitation::Environment,
                        basis: MemoryBasis::Observed,
                        task_outcome: Some(TaskOutcome::Partial),
                        attempt: None,
                        verdict: Some(MemoryVerdict::Pass),
                        supersedes: Some("M-1".to_owned()),
                        superseded_by: None,
                        superseded_by_author: None,
                        superseded_by_role: None,
                        withdrawn_at_ms: None,
                        withdrawn_by_name: None,
                        withdrawn_by_role: None,
                        freshness: MemoryFreshness::Unknown,
                    },
                    matched_terms: vec!["auth".to_owned(), "suite".to_owned()],
                },
                MemorySearchHit {
                    record: MemoryRecordView {
                        handle: "M-2".to_owned(),
                        author: "chief".to_owned(),
                        author_role: "chief".to_owned(),
                        created_at_ms: 1_764_672_000_000,
                        origin: MemoryOrigin::Save,
                        scope: MemoryScope::Task,
                        source_task_id: None,
                        source_removed: true,
                        source_cancelled: false,
                        kind: MemoryKind::Finding,
                        topic: MemoryTopic::Risk,
                        summary: None,
                        limitation: MemoryLimitation::Unknown,
                        basis: MemoryBasis::Reported,
                        task_outcome: None,
                        attempt: None,
                        verdict: None,
                        supersedes: None,
                        superseded_by: Some("M-4".to_owned()),
                        superseded_by_author: Some("lead1".to_owned()),
                        superseded_by_role: Some("lead".to_owned()),
                        withdrawn_at_ms: None,
                        withdrawn_by_name: None,
                        withdrawn_by_role: None,
                        freshness: MemoryFreshness::Unknown,
                    },
                    matched_terms: Vec::new(),
                },
                MemorySearchHit {
                    record: MemoryRecordView {
                        handle: "M-5".to_owned(),
                        author: "w1".to_owned(),
                        author_role: "worker".to_owned(),
                        created_at_ms: 1_764_672_010_000,
                        origin: MemoryOrigin::Finish,
                        scope: MemoryScope::Task,
                        source_task_id: None,
                        source_removed: true,
                        source_cancelled: true,
                        kind: MemoryKind::Finding,
                        topic: MemoryTopic::Gap,
                        summary: Some("Cancelled task finding".to_owned()),
                        limitation: MemoryLimitation::Partial,
                        basis: MemoryBasis::Reported,
                        task_outcome: None,
                        attempt: None,
                        verdict: None,
                        supersedes: None,
                        superseded_by: None,
                        superseded_by_author: None,
                        superseded_by_role: None,
                        withdrawn_at_ms: Some(1_764_672_120_000),
                        withdrawn_by_name: Some("you".to_owned()),
                        withdrawn_by_role: Some("person".to_owned()),
                        freshness: MemoryFreshness::Unknown,
                    },
                    matched_terms: Vec::new(),
                },
                MemorySearchHit {
                    record: MemoryRecordView {
                        handle: "M-6".to_owned(),
                        author: "w2".to_owned(),
                        author_role: "worker".to_owned(),
                        created_at_ms: 0,
                        origin: MemoryOrigin::Save,
                        scope: MemoryScope::Task,
                        source_task_id: None,
                        source_removed: false,
                        source_cancelled: false,
                        kind: MemoryKind::Decision,
                        topic: MemoryTopic::Choice,
                        summary: None,
                        limitation: MemoryLimitation::Unknown,
                        basis: MemoryBasis::Reported,
                        task_outcome: None,
                        attempt: None,
                        verdict: None,
                        supersedes: None,
                        superseded_by: None,
                        superseded_by_author: None,
                        superseded_by_role: None,
                        withdrawn_at_ms: None,
                        withdrawn_by_name: None,
                        withdrawn_by_role: None,
                        freshness: MemoryFreshness::Unknown,
                    },
                    matched_terms: Vec::new(),
                },
            ],
            total_matched: 7,
            truncated: true,
        };
        let rendered = reply(&search_reply);
        assert!(rendered.contains("M-3  verification · test  by r1 (reviewer)  scope: T-5 (cancelled)"), "{rendered}");
        assert!(rendered.contains("saved: 2025-12-02 10:41:09 UTC"), "{rendered}");
        assert!(rendered.contains("basis: author observed"), "{rendered}");
        assert!(!rendered.to_ascii_lowercase().contains("host verified"), "{rendered}");
        assert!(rendered.contains("freshness: unknown"), "{rendered}");
        assert!(!rendered.to_ascii_lowercase().contains("verified current"), "{rendered}");
        assert!(rendered.contains("outcome: partial · verdict: pass · supersedes: M-1"), "{rendered}");
        assert!(rendered.contains("matched: auth, suite"), "{rendered}");
        assert!(rendered.contains("Auth suite passed locally on macOS."), "{rendered}");
        assert!(rendered.contains("scope: detached (removed)"), "{rendered}");
        assert!(rendered.contains("basis: reported"), "{rendered}");
        assert!(rendered.contains("superseded by: M-4 (lead1, lead)"), "{rendered}");
        assert!(rendered.contains("scope: detached (cancelled task removed)"), "{rendered}");
        assert!(rendered.contains("withdrawn: 2025-12-02 10:42:00 UTC by you (person)"), "{rendered}");
        assert!(rendered.contains("M-6  decision · choice  by w2 (worker)  scope: detached\n"), "{rendered}");
        assert!(rendered.contains("saved: 1970-01-01 00:00:00 UTC"), "{rendered}");
        assert!(rendered.contains("Showing 4 of 7 matching entries"), "{rendered}");

        // `MemorySaved` confirmation NEVER echoes any summary.
        let saved_reply = BoardReply::MemorySaved {
            saved: MemorySavedAck {
                handle: "M-9".to_owned(),
                origin: MemoryOrigin::Save,
                scope: MemoryScope::Task,
                kind: MemoryKind::Decision,
                topic: MemoryTopic::Choice,
                source_task_id: Some("T-2".to_owned()),
                supersedes: Some("M-8".to_owned()),
            },
        };
        assert_eq!(reply(&saved_reply), "Saved M-9 (decision · choice · T-2 · supersedes M-8).\n");

        // `MemoryWithdrawn` confirmation renders UTC time and actor identity cleanly without any summary.
        let withdrawn_reply = BoardReply::MemoryWithdrawn {
            withdrawn: MemoryWithdrawnAck {
                handle: "M-5".to_owned(),
                withdrawn_at_ms: 1_764_672_120_000,
                withdrawn_by_name: "lead1".to_owned(),
                withdrawn_by_role: "lead".to_owned(),
            },
        };
        assert_eq!(reply(&withdrawn_reply), "Withdrew M-5 (at 2025-12-02 10:42:00 UTC by lead1 (lead)).\n");

        // `TaskView` keeps `Needs:` and `Checks:` distinct when an ID is in both, and shows blind status.
        let tv = TaskView {
            id: "T-7".to_owned(),
            title: "Independent audit".to_owned(),
            brief: "Verify neutral criteria.".to_owned(),
            state: TaskState::Queued,
            assignee: Some("r1".to_owned()),
            result: None,
            changed_at_ms: 0,
            checked: None,
            routed: None,
            assignee_role: Some(MemberRole::Reviewer),
            parent_feature_id: None,
            needs: Some(vec!["T-1".to_owned()]),
            continue_from: None,
            slot_wait: None,
            answer_queued: false,
            refusal: None,
            cancelled_needs: Vec::new(),
            owner: None,
            caller_owns: false,
            outcome: None,
            outcome_needs: Vec::new(),
            checks: vec!["T-1".to_owned(), "T-2".to_owned()],
            blind: true,
        };
        let task_out = reply(&BoardReply::Task { task: tv });
        assert!(task_out.contains("[blind]"), "{task_out}");
        assert!(task_out.contains("Needs: T-1\n"), "{task_out}");
        assert!(task_out.contains("Checks: T-1, T-2\n"), "{task_out}");
        assert!(task_out.contains("Blind: yes (CF4 host/board/memory isolated)\n"), "{task_out}");
    }
}
