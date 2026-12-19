//! Board-generated task, result, reminder, and trouble message bodies (`CCB-17`).

use cf_proto::{MemberRole, TaskOutcome};

use super::{and_list, finish_or_ask, quoted, role_object, role_subject, Channel};

/// A connection problem is independent of task progress and missed-read notices.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoardLinkNotice {
    Unverified,
    Lost,
}

pub fn board_link_body(
    name: &str,
    task: Option<&str>,
    kind: BoardLinkNotice,
    person: bool,
    hold: Option<StartHold>,
) -> String {
    let on = task.map_or_else(String::new, |task| format!(" on {task}"));
    match kind {
        BoardLinkNotice::Unverified => {
            let action = if person {
                let arg = task.map_or_else(String::new, |task| format!(" {task}"));
                let screen = format!("See `cf4 screen {name}{arg}`");
                match hold {
                    Some(hold) => format!("{screen}. {}", hold.advice(name, Reader::Person)),
                    None => format!("{screen}, or stop it and start it."),
                }
            } else {
                "Only the user can inspect it.".to_owned()
            };
            format!("@{name}'s board tools have not connected since its first message{on} (not proof of failure). Messages stay queued. Resending does not help. The board will not restart it on its own. {action}")
        }
        BoardLinkNotice::Lost => {
            let same = if task.is_some() { " on the same task" } else { "" };
            format!("@{name} lost its board connection{on}. Messages stay queued. Resending does not help. The board restarts this terminal{same} once, only when nothing is in flight. The Board shows when the user is needed.")
        }
    }
}

pub fn task_body(task: &str, title: &str, brief: &str) -> String {
    if brief.trim().is_empty() {
        format!("{task}: {title}")
    } else {
        format!("{task}: {title}\n\n{brief}")
    }
}

/// Added to a task given afresh that was sent back to whoever held it before: the latest note
/// that sent it back, as it was written (`T-125 F-06`).
pub fn sent_back_before(note: &str) -> String {
    format!("\n\nIt was sent back to whoever held it before; the latest note that sent it back:\n{}", note.trim())
}

/// One line of what a task was told since, the latest last: `- <who> <how>: <what>`.
pub fn told_line(who: &str, how: &str, what: &str) -> String {
    format!("\n- {who} {how}: {}", what.trim())
}

/// The heading [`brief_told`] puts what a task was told since under.
const TOLD_SINCE: &str = "Since it was written, it was told, the latest last:";

/// A task's brief, told `what` by `who` before its member reads it: under one heading, each
/// line told since it was written, the latest last.
pub fn brief_told(brief: &str, who: &str, what: &str) -> String {
    let mut told = brief.trim_end().to_owned();
    if !told.contains(TOLD_SINCE) {
        if !told.is_empty() {
            told.push_str("\n\n");
        }
        told.push_str(TOLD_SINCE);
    }
    told + &told_line(who, "wrote", what)
}

/// A task's brief as it was written, before what [`brief_told`] added to it since; all of it,
/// told nothing.
pub fn original_brief(brief: &str) -> &str {
    let told = format!("{TOLD_SINCE}\n- ");
    if brief.starts_with(&told) {
        return "";
    }
    brief.find(&format!("\n\n{told}")).map_or(brief, |at| &brief[..at])
}

/// Whether a task whose brief is `stored` now was written with `brief`, told nothing or more
/// since ([`brief_told`]): what tells one task given twice from another.
pub fn written_with(stored: &str, brief: &str) -> bool {
    stored == brief
        || original_brief(stored) == brief
        // Written with the heading in it already: what it was told since follows it, line by line.
        || brief.contains(TOLD_SINCE) && stored.strip_prefix(brief).is_some_and(|told| told.starts_with("\n- "))
}

/// Added to a handed-over feature when a previous lead left an unanswered question on it.
pub fn open_question_before(question: &str, asker: &str, asked: &str) -> String {
    format!("\n\nOpen question {question} asked earlier by @{asker} (still awaiting an answer):\n{}", asked.trim())
}

pub fn result_body(task: &str, result: &str) -> String {
    result_body_with_outcome(task, result, TaskOutcome::Success)
}

pub fn result_body_with_outcome(task: &str, result: &str, outcome: TaskOutcome) -> String {
    match outcome {
        TaskOutcome::Success => format!("{task} is done: {result}"),
        TaskOutcome::Partial | TaskOutcome::Blocked => format!("{task} is done ({}): {result}", outcome.word()),
    }
}

/// A lead's finished feature result sent to the Chief (the single result; the lead is free for its next feature).
pub fn feature_result_body(task: &str, lead: &str, result: &str) -> String {
    feature_result_body_with_outcome(task, lead, result, TaskOutcome::Success)
}

/// [`feature_result_body`], noting a non-success execution outcome when reported (`TO-02`).
pub fn feature_result_body_with_outcome(task: &str, lead: &str, result: &str, outcome: TaskOutcome) -> String {
    let head = match outcome {
        TaskOutcome::Success => format!("{task} is finished by its lead, {lead}: {result}"),
        TaskOutcome::Partial | TaskOutcome::Blocked => {
            format!("{task} is finished ({}) by its lead, {lead}: {result}", outcome.word())
        }
    };
    format!(
        "{head}\n\nThis is the feature's one result; \
         {lead} is free for its next feature. If you find a defect and send it back, {lead} fixes it \
         alongside its current work."
    )
}

/// Notice sent to a lead when its finished feature is reopened with a defect.
pub fn feature_rework_body(task: &str, by: &str, defect: &str, in_hand: Option<&str>) -> String {
    let mut text = format!(
        "{task}, which you finished, was sent back by {by}: {defect}\n\nAddress and verify the fixes \
         (directly or by delegating to a team member on this board), then finish {task} again with what \
         changed and what you verified. If you need to ask about it, name {task} in your question."
    );
    if let Some(in_hand) = in_hand {
        text.push_str(&format!(" {in_hand} remains open alongside it; continue it and finish it by name too."));
    }
    text
}

/// One-time reminder sent to a lead whose turn ended with open feature(s) and no delegated tasks running.
pub fn finished_yet_body(features: &[String]) -> String {
    let (named, them) = match features {
        [one] => (one.clone(), "it"),
        _ => (and_list(features), "each"),
    };
    format!(
        "Your turn ended with {named} open and no delegated tasks running. Is {them} finished? If so, \
         finish {them} by its task id with what was asked, what changed, what you checked and how, and \
         any known gap. Only finishing sends the result to the Chief; otherwise continue working on {them}."
    )
}

const CANCELLED_BUT: &str = " was cancelled, but ";
const FINISHED_PARTIAL_BUT: &str = " finished with outcome partial, but ";
const FINISHED_BLOCKED_BUT: &str = " finished with outcome blocked, but ";
/// Reassigning a dependent never releases it (`BCC-02`): only editing its needs, or cancelling it.
const STILL_NEEDED: &str = " still needs it and will wait until cancelled or its dependencies are edited.";
/// The words boards wrote before `BCC-02`: an unread notice of theirs is still recognised,
/// refreshed in the words above, and retired.
const LEGACY_STILL_NEEDED: &str = " still needs it and will wait until cancelled or reassigned.";

fn is_task_label_list(label: &str, list: &str) -> bool {
    let task =
        |s: &str| s.strip_prefix("T-").is_some_and(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()));
    task(label)
        && match list.split_once(" and ") {
            Some((rest, last)) => rest.split(", ").all(task) && task(last),
            None => task(list),
        }
}

pub fn cancelled_still_needed_body(cancelled_label: &str, waiting_deps: &[String]) -> String {
    format!("{cancelled_label}{CANCELLED_BUT}{}{STILL_NEEDED}", and_list(waiting_deps))
}

pub fn is_cancelled_still_needed_body(body: &str) -> bool {
    let Some((label, list)) = body
        .strip_suffix(STILL_NEEDED)
        .or_else(|| body.strip_suffix(LEGACY_STILL_NEEDED))
        .and_then(|s| s.split_once(CANCELLED_BUT))
    else {
        return false;
    };
    is_task_label_list(label, list)
}

/// Durable board notice telling the owner of unfinished `--needs` dependents that a prerequisite
/// finished with a non-success outcome (`partial` or `blocked`) and holds them in line (`TO-02`).
pub fn outcome_still_needed_body(prereq_label: &str, outcome: TaskOutcome, waiting_deps: &[String]) -> String {
    let sep = match outcome {
        TaskOutcome::Partial => FINISHED_PARTIAL_BUT,
        TaskOutcome::Blocked => FINISHED_BLOCKED_BUT,
        TaskOutcome::Success => " finished with outcome success, but ",
    };
    format!("{prereq_label}{sep}{}{STILL_NEEDED}", and_list(waiting_deps))
}

pub fn is_outcome_still_needed_body(body: &str) -> bool {
    let Some(rest) = body.strip_suffix(STILL_NEEDED) else {
        return false;
    };
    let Some((label, list)) = rest.split_once(FINISHED_PARTIAL_BUT).or_else(|| rest.split_once(FINISHED_BLOCKED_BUT))
    else {
        return false;
    };
    is_task_label_list(label, list)
}

/// The one note of a feature's cancel (`ARCH-21`): that `label` was cancelled, and with it the
/// feature's tasks still unfinished (`cascaded`); `before` when `label` was cancelled already and
/// only those are cancelled now.
pub fn cancelled_body(label: &str, why: Option<&str>, cascaded: &[String], before: bool) -> String {
    let why = why.map(|why| format!(" ({why})")).unwrap_or_default();
    let (tasks, are) = match cascaded {
        [one] => (format!("task {one}"), "is"),
        _ => (format!("tasks {}", and_list(cascaded)), "are"),
    };
    match (cascaded.is_empty(), before) {
        (true, _) => format!("{label} was cancelled{why}."),
        (false, false) => format!("{label} was cancelled{why}, and with it its unfinished {tasks}."),
        (false, true) => format!("{label} was cancelled before; its unfinished {tasks} {are} cancelled now{why}."),
    }
}

/// Sent once to the Chief when a lead stays silent after its `finished_yet_body` reminder (`ARCH-21`).
pub fn lead_silent_escalation_body(lead: &str, features: &[String]) -> String {
    let named = and_list(features);
    format!(
        "Lead {lead} ended its turn again with {named} open and no delegated tasks running after one reminder \
         to finish. Write to @{lead} on the board with what to do."
    )
}

/// Shared opening of the board's own quota notices, for in-place updates.
const LEAD_HOLD: &str = "Lead on hold: ";

/// Only used for board-authored notes scoped to this seat and interruption.
/// Keep the previous release's wording updatable across an upgrade.
pub(crate) fn is_lead_hold_note(body: &str) -> bool {
    body.starts_with(LEAD_HOLD)
        || (body.starts_with("Coordinator needs attention: @")
            && body.contains("cannot continue now. It may be available again at any time:"))
        || (body.starts_with("Coordinator needs attention: Lead ") && body.contains(" cannot continue ("))
}

pub(crate) fn lead_blocked_action(name: &str, owner: bool) -> String {
    let next = if owner {
        "Use Try again after recovery or change the harness or model."
    } else {
        "Send one message after recovery to retry the current route, or ask the user to change the harness or model."
    };
    format!("Blocked: @{name} could not continue on either route. {next}")
}

/// Durable attention alert when a standing seat is blocked and cannot go on by itself: an auth
/// prompt, a provider's quota, credit or rate refusal, or a hold no backup took (`ARCH-21`).
///
/// Worded per `reader` through [`Reader::reads_diagnostics`]: non-diagnostic readers (the Chief
/// reading about a Lead) never receive provider names, quota/credit headings, reset times,
/// cooldown durations, or raw harness quotes (`m-4431`, `T-1393 §4.2`).
pub fn coordinator_attention_body(
    role: MemberRole,
    name: &str,
    cause: &crate::board::Cause<'_>,
    has_backup: bool,
    reader: Reader<'_>,
) -> String {
    use crate::board::Cause;
    let who = role_subject(role, name);
    let prefix = if role == MemberRole::Lead
        && matches!(
            cause,
            Cause::ProviderRefusal { kind: crate::board::RefusalCause::Usage | crate::board::RefusalCause::Credit, .. }
        ) {
        LEAD_HOLD
    } else {
        "Coordinator needs attention: "
    };
    if reader.reads_diagnostics() {
        let (detail, said) = cause_diagnostic(cause);
        let head = format!("{prefix}{who} cannot continue ({detail}).");
        let tail = format!(
            "Inspect its terminal with: cf4 screen {name}, or switch its harness/model with: \
             cf4 team switch {name} --harness <harness> --model <model>."
        );
        return attention_body(&head, said.as_deref(), &tail);
    }
    match cause {
        // Fixed board reason: only the user can sign in (`T-1393 §4.2`).
        Cause::SignIn => {
            let head =
                format!("Coordinator needs attention: {who} cannot continue (harness is waiting to be signed in).");
            let tail = if has_backup {
                format!(
                    "Switch @{name} to its backup now, or ask the user to inspect its terminal or switch its \
                     harness or model."
                )
            } else {
                format!("Ask the user to inspect @{name}'s terminal or switch its harness or model.")
            };
            format!("{head} {tail}")
        }
        // Usage, credit, or rate refusal on a Lead: a new message retries it once (`T-1393 §4.2`).
        Cause::ProviderRefusal { kind, .. } if kind.retries_standing_seat() => {
            let middle = if has_backup {
                format!("You can also switch @{name} to its backup now.")
            } else {
                "Otherwise tell the user what you need.".to_owned()
            };
            format!(
                "{prefix}@{name} cannot continue now. It may be available again at any time: \
                 a new message to @{name} tries it again once. {middle} Keep assigning work by role and tier as usual."
            )
        }
        // Any other cause (e.g. model unavailable): no cause, no quote, no retry sentence (`T-1393 §4.2`).
        _ => {
            let tail = if has_backup {
                format!(
                    "Switch @{name} to its backup now, or ask the user to inspect its terminal or switch its \
                     harness or model."
                )
            } else {
                format!("Ask the user to inspect @{name}'s terminal or switch its harness or model.")
            };
            format!("Coordinator needs attention: @{name} cannot continue now. {tail}")
        }
    }
}

/// Durable attention alert when a standing seat's harness error stood that is no provider's
/// refusal (`ARCH-21`), most often one that failed its turn: diagnostic readers receive what its
/// harness said; non-diagnostic readers receive state and next steps with no harness quote
/// (`m-4431`).
pub fn coordinator_turn_failed_body(
    role: MemberRole,
    name: &str,
    cause: &crate::board::Cause<'_>,
    has_backup: bool,
    reader: Reader<'_>,
) -> String {
    let who = role_subject(role, name);
    let head = format!("Coordinator needs attention: {who} hit a harness error, and its work may be stalled.");
    if reader.reads_diagnostics() {
        let (_, said) = cause_diagnostic(cause);
        let tail = format!(
            "Open its terminal (cf4 screen {name}) and tell it to continue or retry. If the error persists, \
             switch its harness/model with: cf4 team switch {name} --harness <harness> --model <model>."
        );
        return attention_body(&head, said.as_deref(), &tail);
    }
    let persists = if has_backup {
        format!("switch @{name} to its backup, or ask the user to switch its harness or model")
    } else {
        "ask the user to switch its harness or model".to_owned()
    };
    let tail = format!(
        "Write to @{name} on the board to have it continue or retry, or ask the user to inspect its \
         terminal. If the error persists, {persists}."
    );
    format!("{head} {tail}")
}

/// The line added to a coordinator's attention alert once the same terminal, on the same harness
/// and model, completed a turn after it. It says that alone: not that what it was doing when the
/// error came was done, nor that it got going again by itself.
pub fn coordinator_later_turn_line(role: MemberRole, name: &str) -> String {
    format!("Update: {} later completed a turn.", role_subject(role, name))
}

/// An attention alert: its first line, what the harness said (quoted, where it said anything),
/// then what to do.
fn attention_body(head: &str, said: Option<&str>, tail: &str) -> String {
    match said.map(str::trim).filter(|s| !s.is_empty()) {
        Some(said) => format!("{head}\nWhat its harness said:\n{}\n{tail}", quoted(said)),
        None => format!("{head} {tail}"),
    }
}

/// The command that opens a member's terminal for the person: the task's, for a member that
/// takes tasks.
fn screen_command(role: MemberRole, name: &str, task: Option<&str>) -> String {
    match (role.takes_tasks(), task) {
        (true, Some(task)) => format!("cf4 screen {name} {task}"),
        _ => format!("cf4 screen {name}"),
    }
}

/// ` on T-1`, where there is a task.
fn on_task(task: Option<&str>) -> String {
    task.map(|task| format!(" on {task}")).unwrap_or_default()
}

/// `words` ended as a sentence: a full stop added where it ends in none of its own.
fn ended(words: &str) -> String {
    let words = words.trim_end();
    if words.ends_with(['.', '?', '!', '…']) {
        words.to_owned()
    } else {
        format!("{words}.")
    }
}

/// What a harness said, on one line, held to 240 characters; none where it said nothing.
fn detail_line(detail: Option<&str>) -> Option<String> {
    const MOST: usize = 240;
    let line = detail?.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.is_empty() {
        return None;
    }
    Some(match line.char_indices().nth(MOST - 1) {
        Some((cut, _)) if line.chars().count() > MOST => format!("{}…", &line[..cut]),
        _ => line,
    })
}

/// One-time notice sent to the user when Claude Code waits on folder trust via OSC 7501 (`TEAM-35`).
pub fn folder_trust_body(role: MemberRole, name: &str, dir: &str, task: Option<&str>) -> String {
    let who = role_subject(role, name);
    let screen = screen_command(role, name, task);
    format!(
        "{who} (Claude Code) is waiting for one-time folder trust for {dir}. Open its terminal \
         ({screen}) and trust this folder once so it can continue."
    )
}

/// Told to the user once when the board answered a prompt of a member's harness for it and the
/// prompt is still open: nothing is typed again.
pub fn auto_answer_stuck_body(role: MemberRole, name: &str, summary: &str, task: Option<&str>) -> String {
    let who = role_subject(role, name);
    let (on, screen) = (on_task(task), screen_command(role, name, task));
    let summary = ended(summary);
    format!(
        "{who}{on} is still waiting on a prompt the board answered for it: {summary} Its harness may have \
         changed how it asks. Open its terminal ({screen}) and answer it there."
    )
}

/// Told to the user once when a member's harness waits on a prompt the board knows of but not in
/// the shape it knows: nothing was typed.
pub fn auto_answer_unrecognized_body(
    role: MemberRole,
    name: &str,
    summary: &str,
    reason: &str,
    task: Option<&str>,
) -> String {
    let who = role_subject(role, name);
    let (on, screen) = (on_task(task), screen_command(role, name, task));
    let (summary, reason) = (ended(summary), ended(reason));
    format!(
        "{who}{on} is waiting on a prompt the board did not answer: {summary} {reason} Open its terminal \
         ({screen}) and answer it there."
    )
}

/// Told to the user once when a member's harness waits on a prompt the board could answer, but
/// input or an unsent draft in its terminal kept the board from typing past its wait limit.
pub fn auto_answer_deferred_body(role: MemberRole, name: &str, summary: &str, task: Option<&str>) -> String {
    let who = role_subject(role, name);
    let (on, screen) = (on_task(task), screen_command(role, name, task));
    let summary = ended(summary);
    format!(
        "{who}{on} is waiting on a prompt the board did not answer because input is held in its \
         terminal: {summary} Open its terminal ({screen}) and answer it there."
    )
}

fn blocked_waits_phrase(kind: Option<cf_proto::BlockedKind>) -> &'static str {
    match kind {
        Some(cf_proto::BlockedKind::Permission) => "waiting for permission approval",
        Some(cf_proto::BlockedKind::Question) => "waiting for an answer to a prompt",
        _ => "waiting for input",
    }
}

fn child_label(child_id: &str) -> Option<String> {
    const MOST: usize = 64;
    let clean: String = child_id
        .chars()
        .map(|c| if matches!(c, '\n' | '\r' | '\t') { ' ' } else { c })
        .filter(|c| !c.is_control())
        .collect();
    let trimmed = clean.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(match trimmed.char_indices().nth(MOST - 1) {
        Some((cut, _)) if trimmed.chars().count() > MOST => format!("{}…", &trimmed[..cut]),
        _ => trimmed.to_owned(),
    })
}

/// Told to the user once when a member's harness has waited a while on a permission, a
/// question, or input of another kind in its own terminal, which nobody answers there.
pub fn member_blocked_body(
    role: MemberRole,
    name: &str,
    kind: Option<cf_proto::BlockedKind>,
    detail: Option<&str>,
    task: Option<&str>,
) -> String {
    let who = role_subject(role, name);
    let (on, screen) = (on_task(task), screen_command(role, name, task));
    let waits = blocked_waits_phrase(kind);
    match detail_line(detail) {
        Some(detail) => format!(
            "{who}{on} is {waits} in its terminal: {} Open its terminal ({screen}) and answer it there.",
            ended(&detail)
        ),
        None => format!("{who}{on} is {waits} in its terminal. Open its terminal ({screen}) and answer it there."),
    }
}

/// Told to the user once when a sub-agent inside a member's terminal has waited a while on a
/// permission, a question, or input of another kind (`Osc7501Record` with `id: Some(_)`).
pub fn member_child_blocked_body(
    role: MemberRole,
    name: &str,
    child_id: &str,
    kind: Option<cf_proto::BlockedKind>,
    detail: Option<&str>,
    task: Option<&str>,
) -> String {
    let who = role_subject(role, name);
    let (on, screen) = (on_task(task), screen_command(role, name, task));
    let waits = blocked_waits_phrase(kind);
    let child = match child_label(child_id) {
        Some(label) => format!("a sub-agent ({label})"),
        None => "a sub-agent".to_owned(),
    };
    match detail_line(detail) {
        Some(detail) => format!(
            "{who}{on} has {child} {waits} in its terminal: {} Open its terminal ({screen}) and answer it there.",
            ended(&detail)
        ),
        None => {
            format!("{who}{on} has {child} {waits} in its terminal. Open its terminal ({screen}) and answer it there.")
        }
    }
}

/// Answer forwarded to a backup worker when a question was answered after failover.
pub fn moved_question_answer(question: &str, asker: &str, task: &str, asked: &str, answer: &str) -> String {
    format!("The answer to {question}, which @{asker} asked on {task} before it moved to you (\"{asked}\"): {answer}")
}

pub fn rework_body(task: &str, note: &str) -> String {
    format!("{task} needs more work: {note}")
}

/// Summary delivered to a restarted worker terminal for its active task, in the terminal's own
/// `channel` (built on read, never stored).
pub fn standing_task(
    task: &str,
    title: &str,
    brief: &str,
    sent_back: &[&str],
    reported: Option<&str>,
    channel: Channel,
) -> String {
    let mut text = format!("You hold {task}: {title}. Your terminal restarted; here is the task as it stands.");
    if !brief.trim().is_empty() {
        text.push_str("\n\n");
        text.push_str(brief);
    }
    if !sent_back.is_empty() {
        text.push_str("\n\nChanges requested since assignment:");
        for note in sent_back {
            text.push_str("\n- ");
            text.push_str(note);
        }
    }
    match reported {
        Some(result) => text.push_str(&format!(
            "\n\nYou reported it done: {result}\nIt has not been accepted yet. Your changes are still \
             in this folder — only redo work if a message asks for it."
        )),
        None => {
            text.push_str("\n\nContinue in this folder; earlier changes are still here. ");
            text.push_str(&finish_or_ask(channel, task));
        }
    }
    text
}

/// What kind of unread message failed to reach a member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    Given,
    SentBack,
    Later,
}

/// Who reads a trouble or unread notice: the user, or the coordinator that owns the work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reader<'a> {
    /// The user: told the exact `cf4` commands (person-only text).
    Person,
    /// The Chief: escalates to the user.
    Chief,
    /// A lead: escalates to the Chief (named when there is one), never to the user directly.
    Lead { chief: Option<&'a str> },
}

/// Why the person's Start must wait, even when it is a different terminal of this member.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartHold {
    Ending,
    EndUnconfirmed,
}

impl StartHold {
    pub(crate) fn advice(self, member: &str, reader: Reader<'_>) -> String {
        match self {
            Self::Ending => {
                let next = if reader.is_person() {
                    format!("Please wait for confirmation before starting {member}.")
                } else {
                    format!(
                        "Only the user can start {member} once the board confirms the stop. Please {}.",
                        reader.escalate(None)
                    )
                };
                format!("A terminal is still being stopped. {next}")
            }
            Self::EndUnconfirmed => {
                let next = if reader.is_person() {
                    format!("Stop {member} again with cf4 team stop {member}. \
                        Only after the board has confirmed that all its terminals have stopped, run cf4 team start {member}.")
                } else {
                    format!(
                        "Only the user can stop {member} again. They should start it only after the board has \
                        confirmed that all its terminals have stopped. Please {}.",
                        reader.escalate(None)
                    )
                };
                format!("The board could not confirm that a terminal stopped. Stop affects all of {member}'s terminals. {next}")
            }
        }
    }
}

impl Reader<'_> {
    pub fn is_person(self) -> bool {
        self == Reader::Person
    }

    /// Whether this notice reader may receive provider/harness diagnostics
    /// ([`crate::board::reads_diagnostics`]).
    pub fn reads_diagnostics(self) -> bool {
        let role = match self {
            Reader::Person => None,
            Reader::Chief => Some(MemberRole::Chief),
            Reader::Lead { .. } => Some(MemberRole::Lead),
        };
        crate::board::reads_diagnostics(role)
    }

    /// Channel-neutral way for an agent reader to get what only the user can do.
    fn escalate(self, task: Option<&str>) -> String {
        match self {
            Reader::Person | Reader::Chief => "tell the user what you need".to_owned(),
            Reader::Lead { chief } => {
                let chief = chief.map_or_else(|| "the Chief".to_owned(), |name| format!("@{name}"));
                match task {
                    Some(task) => format!("report it to {chief}, or reassign or cancel {task}"),
                    None => format!("report it to {chief}"),
                }
            }
        }
    }
}

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

/// Shared coordinator routing reminder `[R]` (`T-1393 §4.2`, `m-6074`).
fn routing_reminder(worker: &str, task: &str) -> String {
    format!(
        "Keep assigning work by role and tier as usual. Work given to @{worker} by name waits while {task} is held."
    )
}

/// Non-diagnostic backup clause `[B]` from a ledger [`cf_ledger::HeldWhy`] (`T-1393 §4.2`).
pub fn held_backup_clause_ledger(why: cf_ledger::HeldWhy) -> String {
    match why {
        cf_ledger::HeldWhy::NoBackup => "it has no backup".to_owned(),
        cf_ledger::HeldWhy::BackupLeft => "its backup left the team".to_owned(),
        cf_ledger::HeldWhy::BackupStopped => "its backup is stopped".to_owned(),
        cf_ledger::HeldWhy::BackupBusy(other) => {
            format!("its backup is busy with {}", cf_proto::board::task_label(other))
        }
        cf_ledger::HeldWhy::BackupHeld(_) => "its backup cannot take it now".to_owned(),
        cf_ledger::HeldWhy::AlreadyMoved | cf_ledger::HeldWhy::AlreadySwapped => {
            "it already moved to a backup once".to_owned()
        }
        cf_ledger::HeldWhy::MoveNotCommitted => "its move was interrupted".to_owned(),
    }
}

/// Full diagnostic backup reason sentence for `Party::Person`.
fn person_held_backup_sentence(why: cf_ledger::HeldWhy) -> String {
    match why {
        cf_ledger::HeldWhy::NoBackup => "There is no backup.".to_owned(),
        cf_ledger::HeldWhy::BackupLeft => "The backup left the team.".to_owned(),
        cf_ledger::HeldWhy::BackupStopped => "The backup is stopped.".to_owned(),
        cf_ledger::HeldWhy::BackupBusy(other) => {
            format!("The backup is busy with {}.", cf_proto::board::task_label(other))
        }
        cf_ledger::HeldWhy::BackupHeld(hold) => match hold {
            cf_ledger::BackupHold::Model => "The backup's model is unavailable.",
            cf_ledger::BackupHold::Errors => "The backup is on hold after repeated harness errors.",
            cf_ledger::BackupHold::Other => "The backup has an unrecognised hold.",
        }
        .to_owned(),
        cf_ledger::HeldWhy::AlreadyMoved => "This task has already moved to its backup.".to_owned(),
        cf_ledger::HeldWhy::AlreadySwapped => "This seat has already swapped with its backup.".to_owned(),
        cf_ledger::HeldWhy::MoveNotCommitted => "Its move to the backup was not completed.".to_owned(),
    }
}

/// Extracts `(detail, optional_quoted_text)` from a typed [`crate::board::Cause`] for diagnostic
/// readers ONLY. Never call for `!reader.reads_diagnostics()`.
fn cause_diagnostic(cause: &crate::board::Cause<'_>) -> (String, Option<String>) {
    use crate::board::Cause;
    match *cause {
        Cause::ProviderRefusal { detail, said, backup_why, .. } => {
            let head = match backup_why.filter(|s| !s.is_empty()) {
                Some(backup) => format!("{detail}, {backup}"),
                None => detail.to_owned(),
            };
            let quoted = said.map(str::trim).filter(|s| !s.is_empty() && *s != detail).map(str::to_owned);
            (head, quoted)
        }
        Cause::HarnessError { said, rested_note } => {
            let combined = match (
                said.map(str::trim).filter(|s| !s.is_empty()),
                rested_note.map(str::trim).filter(|s| !s.is_empty()),
            ) {
                (Some(s), Some(r)) => Some(format!("{s}\n{r}")),
                (Some(s), None) => Some(s.to_owned()),
                (None, Some(r)) => Some(r.to_owned()),
                (None, None) => None,
            };
            ("harness reported an error".to_owned(), combined)
        }
        Cause::SignIn => ("harness is waiting to be signed in".to_owned(), None),
        Cause::TerminalFailure { why } => (why.to_owned(), None),
        Cause::Board(why) => (why.to_owned(), None),
    }
}

/// Note body when a task is held after a provider refusal (`T-1393 §4.2` rows 1–2).
pub fn task_held_body(
    task: &str,
    worker: &str,
    why: cf_ledger::HeldWhy,
    interrupted_to: Option<&str>,
    cause: &crate::board::Cause<'_>,
    reader: Reader<'_>,
) -> String {
    if reader.reads_diagnostics() {
        let (detail, said) = cause_diagnostic(cause);
        let reason = person_held_backup_sentence(why);
        let head = format!("@{worker} holds {task} because its provider refused the turn ({detail}). {reason}");
        let tail = format!(
            "New tasks for this slot wait while {task} is held. Give {task} to another member with: cf4 task assign \
             {task} <member>, or resume it on @{worker} with: cf4 team start {worker} (or write to it once it can \
             run). Nothing will retry it on its own."
        );
        return match said {
            Some(said) => format!("{head}\nWhat its harness said (not a report):\n{}\n{tail}", quoted(&said)),
            None => format!("{head} {tail}"),
        };
    }
    let r = routing_reminder(worker, task);
    if why == cf_ledger::HeldWhy::MoveNotCommitted {
        let target = interrupted_to.map(|to| format!(" to @{to}")).unwrap_or_default();
        let ask_user = match reader {
            Reader::Lead { chief } => {
                let chief = chief.map_or_else(|| "the Chief".to_owned(), |name| format!("@{name}"));
                format!("report it to {chief}")
            }
            Reader::Person | Reader::Chief => "tell the user".to_owned(),
        };
        return format!(
            "{task} is on hold with @{worker}: its move{target} was interrupted. A note does not retry it. \
             Reassign {task} to another worker, or {ask_user}: only the user can start it again on @{worker}. {r}"
        );
    }
    let b = held_backup_clause_ledger(why);
    format!(
        "{task} is on hold with @{worker}: it could not run there, and {b}. @{worker} may recover at \
         any time, and nothing retries {task} by itself. A new note from you to @{worker} about {task}, or your \
         answer to a question @{worker} asked on it, tries it again once; the reply says whether it was taken. \
         You can also reassign {task} to another worker, or cancel it. {r}"
    )
}

/// Technical diagnostic note to `Party::Person` when an automatic Lead backup exchange could not
/// proceed because the outgoing terminal's stop was not confirmed (`m-4431`).
pub fn blocked_exchange_body(member: &str, cause: Option<&crate::board::Cause<'_>>) -> String {
    let Some(cause) = cause else {
        return format!(
            "@{member} has not switched to its backup because its terminal did not confirm its stop. \
             Stop the member again before starting it."
        );
    };
    let (detail, said) = cause_diagnostic(cause);
    let head =
        format!("@{member} has not switched to its backup ({detail}) because its terminal did not confirm its stop.");
    let tail = "Stop the member again before starting it.";
    match said {
        Some(said) => format!("{head}\nWhat its harness said (not a report):\n{}\n{tail}", quoted(&said)),
        None => format!("{head} {tail}"),
    }
}

/// Note body when moving a task to its backup was blocked because its stop was not confirmed
/// (`T-1393 §4.2` row 3).
pub fn failover_blocked_body(
    task: &str,
    holder: &str,
    backup: &str,
    cause: &crate::board::Cause<'_>,
    reader: Reader<'_>,
) -> String {
    if reader.reads_diagnostics() {
        let (detail, said) = cause_diagnostic(cause);
        let head = format!(
            "{task} was NOT moved to backup @{backup} ({detail}) because @{holder}'s previous terminal could not \
             be confirmed stopped."
        );
        let tail = format!(
            "Stop its remaining processes before handing {task} over so two agents do not write in the project \
             folder at once."
        );
        return match said {
            Some(said) => format!("{head}\nWhat its harness said (not a report):\n{}\n{tail}", quoted(&said)),
            None => format!("{head} {tail}"),
        };
    }
    let escalate = capitalize(&reader.escalate(Some(task)));
    let r = routing_reminder(holder, task);
    format!(
        "{task} was not moved to @{backup}: @{holder}'s terminal did not confirm its stop. Nothing can run {task} \
         until the user stops @{holder} and the board confirms it. A note does not retry it. {escalate}. {r}"
    )
}

/// Note body when reassigning an exhausted unread task was blocked because its stop was not
/// confirmed (`BCC-01`).
pub fn reassignment_blocked_body(
    task: &str,
    holder: &str,
    target: &str,
    cause: &crate::board::Cause<'_>,
    reader: Reader<'_>,
) -> String {
    if reader.reads_diagnostics() {
        let (detail, said) = cause_diagnostic(cause);
        let head = format!(
            "{task} was NOT reassigned to @{target} ({detail}) because @{holder}'s previous terminal could not be \
             confirmed stopped."
        );
        let tail = format!(
            "Stop its remaining processes before handing {task} over so two agents do not write in the project \
             folder at once."
        );
        return match said {
            Some(said) => format!("{head}\nWhat its harness said (not a report):\n{}\n{tail}", quoted(&said)),
            None => format!("{head} {tail}"),
        };
    }
    if let crate::board::Cause::Board(why) = cause {
        return format!(
            "{task} was NOT reassigned to @{target} ({why}) because @{holder}'s previous terminal could not be \
             confirmed stopped. Stop its remaining processes before handing {task} over so two agents do not write \
             in the project folder at once."
        );
    }
    let escalate = capitalize(&reader.escalate(Some(task)));
    let r = routing_reminder(holder, task);
    format!(
        "{task} was not reassigned to @{target}: @{holder}'s terminal did not confirm its stop. Nothing can run \
         {task} until the user stops @{holder} and the board confirms it. A note does not retry it. {escalate}. {r}"
    )
}

/// Note body when a task moved to a backup (`T-1393 §4.2` row 4).
pub fn moved_to_backup_body(
    task: &str,
    holder: &str,
    backup: &str,
    cause: &crate::board::Cause<'_>,
    manual: bool,
    reader: Reader<'_>,
) -> String {
    if reader.reads_diagnostics() {
        let why = cause.stored_reason();
        return if manual {
            format!("{task} is moved to @{backup}, {holder}'s backup ({why}). It finishes there.")
        } else {
            format!(
                "{task} is moved to @{backup}, {holder}'s backup: {holder} could not run it ({why}). It finishes there."
            )
        };
    }
    format!("{task} is moved to @{backup}, @{holder}'s backup. It finishes there.")
}

/// Lead handover cause line for automatic failover (`T-1393 §4.2` row 11).
pub fn handover_failed_cause(cause: &crate::board::Cause<'_>, reads_diagnostics: bool) -> String {
    if reads_diagnostics {
        format!("automatically failed over to its backup ({})", cause.stored_reason())
    } else {
        "automatically moved to its backup".to_owned()
    }
}

/// Context describing whose trouble a notice is about and who reads it.
pub struct TroubleWith<'a> {
    pub task: &'a str,
    pub worker: &'a str,
    pub role: MemberRole,
    pub unread: Unread,
    pub reader: Reader<'a>,
    pub reported_before: bool,
}

/// How the reader writes to `member` again: the `cf4` command for the user, plain words for an agent.
fn write_to(member: &str, role: MemberRole, task: Option<&str>, reader: Reader<'_>, text: &str) -> String {
    match (reader.is_person(), role.takes_tasks(), task) {
        (true, true, Some(task)) => format!("cf4 say {member} --task {task} \"<{text}>\""),
        (true, _, _) => format!("cf4 say {member} \"<{text}>\""),
        (false, true, Some(task)) => format!("write to @{member} on the board about {task}"),
        (false, _, _) => format!("write to @{member} on the board"),
    }
}

fn look_at(worker: &str, role: MemberRole, task: &str, with: &TroubleWith<'_>) -> String {
    if with.reader.is_person() {
        if role.takes_tasks() {
            format!("Look at its terminal: cf4 screen {worker} {task}.")
        } else {
            format!("Look at its terminal: cf4 screen {worker}.")
        }
    } else {
        format!("Only the user can inspect its terminal: {}.", with.reader.escalate(Some(task)))
    }
}

fn reported(with: &TroubleWith<'_>) -> &'static str {
    if with.reported_before {
        "no new result has been reported since it was sent back"
    } else {
        "nothing was reported for it"
    }
}

/// Notice delivered to a task's owner when its assignee stalls, errors, or loses its terminal.
pub fn trouble_body(with: &TroubleWith<'_>, trouble: &crate::board::Trouble<'_>) -> String {
    trouble_body_with_hold(with, trouble, None)
}

pub(crate) fn trouble_body_with_hold(
    with: &TroubleWith<'_>,
    trouble: &crate::board::Trouble<'_>,
    hold: Option<StartHold>,
) -> String {
    use crate::board::Trouble;
    let TroubleWith { task, worker, role, reader, .. } = *with;
    let subj = role_subject(role, worker);
    let obj = role_object(role, worker);
    let say_cmd = write_to(worker, role, Some(task), reader, "what to do");
    match trouble {
        Trouble::Silent { said_then, said_after, first_line } => {
            let head = format!(
                "{subj} ended its turn on {task} without reporting a result or asking a question, \
                 after one reminder."
            );
            let tail =
                format!("{task} is still open: only its assignee's own report marks it done. Write to it: {say_cmd}.");
            let said_after = said_after.filter(|after| Some(*after) != *said_then);
            let not_ours = "(not a report, and not the board's words)";
            let (then_is, after_alone_is, after_is) = if *first_line {
                (
                    format!("First line at turn end {not_ours}:"),
                    format!("First line after its reminder {not_ours}:"),
                    "After its reminder, the first line:".to_owned(),
                )
            } else {
                (
                    format!("Last output at turn end {not_ours}:"),
                    format!("Last output after its reminder {not_ours}:"),
                    "After its reminder it said:".to_owned(),
                )
            };
            match (said_then, said_after) {
                (None, None) => format!("{head} {tail}"),
                (Some(then), None) => format!("{head}\n{then_is}\n{}\n{tail}", quoted(then)),
                (None, Some(after)) => format!("{head}\n{after_alone_is}\n{}\n{tail}", quoted(after)),
                (Some(then), Some(after)) => {
                    format!("{head}\n{then_is}\n{}\n{after_is}\n{}\n{tail}", quoted(then), quoted(after))
                }
            }
        }
        Trouble::NotReached { why, gave_up } => {
            let stopped = *gave_up == crate::delivery::GaveUp::Stopped;
            let why = match (stopped, reader.is_person()) {
                (true, true) => "you stopped it",
                (true, false) => "the user stopped it",
                (false, _) => why,
            };
            let what = match with.unread {
                Unread::Given => format!("{task} has not reached {obj}: {why}."),
                Unread::SentBack => format!("{task}, sent back to {obj}, has not reached it: {why}."),
                Unread::Later => format!("{subj}, working on {task}, has not read the last message: {why}."),
            };
            let gave_up_how = if stopped {
                "The board does not start stopped members."
            } else {
                "The board has stopped retrying automatically."
            };
            let terminal = if role.takes_tasks() { format!("{worker} {task}") } else { worker.to_owned() };
            let next = what_would_help(worker, role, Some(task), &terminal, *gave_up, reader, hold);
            format!("{what} {gave_up_how} {next}")
        }
        Trouble::HarnessError(cause) => {
            let head = format!(
                "{subj}'s harness reported an error while holding {task}. This is a harness error, \
                 not a question waiting for an answer."
            );
            let (look, reported) = (look_at(worker, role, task, with), reported(with));
            if reader.reads_diagnostics() {
                let (_, said) = cause_diagnostic(cause);
                let tail = format!(
                    "{task} is still open: {reported}. {look} Once resolved, send a message to start a turn: {say_cmd}."
                );
                match said {
                    Some(said) => {
                        format!("{head}\nWhat the harness said (not a report):\n{}\n{tail}", quoted(&said))
                    }
                    None => format!("{head} {tail}"),
                }
            } else {
                // No raw harness quote, no cooldown duration, and no unverified retry promise (`T-1393 §4.2`).
                format!("{head} {task} is still open: {reported}. {look}")
            }
        }
        Trouble::Refused(cause) => {
            if reader.reads_diagnostics() {
                let (detail, said) = cause_diagnostic(cause);
                let (look, reported) = (look_at(worker, role, task, with), reported(with));
                let tail = format!(
                    "{task} is still open: {reported}. {look} Once resolved, send a message to resume: {say_cmd}."
                );
                return match said {
                    Some(said) => format!(
                        "{subj}'s provider refused its turn while holding {task}: {detail}.\n\
                         What its harness said (not a report):\n{}\n{tail}",
                        quoted(&said)
                    ),
                    None => format!("{subj}'s provider refused its turn while holding {task}: {detail}. {tail}"),
                };
            }
            match cause {
                crate::board::Cause::ProviderRefusal { kind: crate::board::RefusalCause::Rate, .. } => format!(
                    "{task} did not run on @{worker} just now. Nothing retries it by itself. A new note from you to \
                     @{worker} about {task} tries it again once. It cannot be reassigned while it only waits like this."
                ),
                // Model unavailable (not moved) or any other unheld refusal: no cause, no quote, no retry sentence.
                _ => format!(
                    "{task} cannot run on @{worker} now. Only the user can make @{worker} run again: {}. \
                     You can cancel {task}.",
                    reader.escalate(None)
                ),
            }
        }
        Trouble::TerminalEnded => {
            let line = format!("Send a message to restart it: {say_cmd}");
            let next = if let Some(hold) = hold {
                format!("{line}. {}", hold.advice(worker, reader))
            } else if reader.is_person() {
                format!("{line}; or start it with: cf4 team start {worker}.")
            } else {
                format!("{line}.")
            };
            format!("{subj}'s terminal ended while {task} was in progress, with nothing unread to restart it. {next}")
        }
    }
}

fn what_would_help(
    member: &str,
    role: MemberRole,
    task: Option<&str>,
    terminal: &str,
    gave_up: crate::delivery::GaveUp,
    reader: Reader<'_>,
    hold: Option<StartHold>,
) -> String {
    use crate::delivery::GaveUp;
    if let (GaveUp::NotStarted | GaveUp::Stopped | GaveUp::Unconfirmed, Some(hold)) = (gave_up, hold) {
        return hold.advice(member, reader);
    }
    let say_cmd = write_to(member, role, task, reader, "text");
    let escalate = reader.escalate(task);
    match (gave_up, reader.is_person()) {
        (GaveUp::NotRead, true) => {
            format!("Send another message to retry: {say_cmd}. Terminal: cf4 screen {terminal}.")
        }
        (GaveUp::NotRead, false) => {
            format!("Send another message to retry: {say_cmd}. Only the user can inspect its terminal: {escalate}.")
        }
        (GaveUp::Stuck, true) => format!(
            "Delivery is paused until you interact with its terminal (type or press Enter). Screen: cf4 screen {terminal}."
        ),
        (GaveUp::Stuck, false) => {
            format!("Delivery is paused until the user interacts with its terminal: {escalate}.")
        }
        (GaveUp::Unconfirmed, true) => {
            format!("Stop and start it to notify it again: cf4 team stop {member}, then cf4 team start {member}.")
        }
        (GaveUp::Unconfirmed, false) => format!("Only the user can stop and start it: {escalate}."),
        (GaveUp::NotStarted | GaveUp::Stopped, true) => format!("Start it with: cf4 team start {member}."),
        (GaveUp::NotStarted | GaveUp::Stopped, false) => format!("Only the user can start it: {escalate}."),
    }
}

pub fn read_after_all_body(member: &str, role: MemberRole, task: Option<&str>) -> String {
    let who = role_subject(role, member);
    match task {
        Some(task) => format!("{who} has now read the pending message for {task}. The earlier alert is resolved."),
        None => format!("{who} has now read the pending message. The earlier alert is resolved."),
    }
}

pub fn unread_body(
    member: &str,
    role: MemberRole,
    why: &str,
    gave_up: crate::delivery::GaveUp,
    reader: Reader<'_>,
) -> String {
    unread_body_with_hold(member, role, why, gave_up, reader, None)
}

pub(crate) fn unread_body_with_hold(
    member: &str,
    role: MemberRole,
    why: &str,
    gave_up: crate::delivery::GaveUp,
    reader: Reader<'_>,
    hold: Option<StartHold>,
) -> String {
    let who = role_subject(role, member);
    let waits = if role == MemberRole::Chief { " Pending reports wait there until it reads." } else { "" };
    let stopped = gave_up == crate::delivery::GaveUp::Stopped;
    let why = match (stopped, reader.is_person()) {
        (true, true) => "you stopped it",
        (true, false) => "the user stopped it",
        (false, _) => why,
    };
    let gave_up_how = if stopped {
        "The board does not start stopped members."
    } else {
        "The board has stopped retrying automatically."
    };
    format!(
        "{who} has not read the last message: {why}.{waits} {gave_up_how} {}",
        what_would_help(member, role, None, member, gave_up, reader, hold)
    )
}

/// Reminder (`MessageKind::Nudge`) to a worker whose turn ended with its task open. How to finish
/// or ask is added on read in the reader's channel ([`super::guidance_for`]).
pub fn nudge_body(task: &str) -> String {
    format!(
        "Your turn ended and {task} is not finished. Reading the brief is not the work: complete it now \
         in this project folder, then finish {task} with your result, or ask if you are blocked."
    )
}

/// Reminder (`MessageKind::Nudge`) to a worker whose terminal restarted mid-task.
pub fn started_again_body(task: &str) -> String {
    format!(
        "Your terminal restarted while {task} was in progress. Continue now, then finish {task} with \
         your result, or ask if you are blocked."
    )
}

pub fn ended_at_start_body(ended: &str) -> String {
    format!(
        "Your previous terminal exited while child commands were still running. Those commands were \
         stopped before restart: {ended}. Check what completed and re-run anything still needed."
    )
}

/// Told a standing seat beside what it reads, when the team changed since it saw it (`BFR-08`):
/// a line a member (`+` joined, `~` changed, `-` left), and the roles staffed now when its role
/// brief changed with them.
pub fn team_changed_body(lines: &[String], roles: Option<&[MemberRole]>) -> String {
    team_body("The team changed since you last saw it:", lines, roles)
}

/// Told a standing seat that has not seen its team in the conversation it is in (`BCC-05`): the
/// team as it may see it now, a line a member (`@name: what it is`), and the roles staffed now
/// when its role brief changed with them.
pub fn team_now_body(lines: &[String], roles: Option<&[MemberRole]>) -> String {
    team_body("Your team as it stands:", lines, roles)
}

/// `heading` with its lines under it, where there are any, and the roles staffed now, where given.
fn team_body(heading: &str, lines: &[String], roles: Option<&[MemberRole]>) -> String {
    let mut parts = Vec::new();
    if !lines.is_empty() {
        parts.push(format!("{heading}\n{}", lines.join("\n")));
    }
    if let Some(roles) = roles {
        let mut words: Vec<&str> = Vec::with_capacity(roles.len());
        for role in roles {
            let word = role.effective().word();
            if !words.contains(&word) {
                words.push(word);
            }
        }
        parts.push(format!(
            "Staffed roles now: {}. Your role brief changed with them: read it again.",
            words.join(", ")
        ));
    }
    parts.join("\n")
}

/// Board note to a standing seat whose role brief changed with the user's global rules. One constant
/// body: a second save while it is unread adds no second note, and how to re-read the brief is said
/// on read in the reader's own channel ([`super::reread_role_brief`]).
pub fn global_rules_changed_body() -> &'static str {
    "The user changed the global rules that apply to you. Re-read your role brief now and follow its \
     \"User's global rules\" section from here on: it replaces the rules you started with. If the section \
     is gone, those rules no longer apply."
}
