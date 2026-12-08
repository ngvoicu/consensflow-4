//! Board-generated task, result, reminder, and trouble message bodies (`CCB-17`).

use cf_proto::MemberRole;

use super::{and_list, quoted, role_object, role_subject};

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

pub fn result_body(task: &str, result: &str) -> String {
    format!("{task} is done: {result}")
}

/// A lead's finished feature result sent to the Chief (the single result; the lead is free for its next feature).
pub fn feature_result_body(task: &str, lead: &str, result: &str) -> String {
    format!(
        "{task} is finished by its lead, {lead}: {result}\n\nThis is the feature's one result; \
         {lead} is free for its next feature. When you have verified it yourself, record what you \
         verified with `task check {task}` (or `cf4 task check {task} \"<what you verified>\"`). \
         If you find a defect, send it back with `task rework {task}` (or `cf4 task rework {task} \
         \"<defect>\"`); {lead} fixes it alongside its current work."
    )
}

/// Summary sent to the user when the Chief records a feature check.
pub fn checked_body(task: &str, lead: &str, what: &str) -> String {
    format!("{task}, finished by {lead}, is checked. Verified: {what}")
}

/// Notice sent to a lead when its finished feature is reopened with a defect.
pub fn feature_rework_body(task: &str, by: &str, defect: &str, in_hand: Option<&str>) -> String {
    let mut text = format!(
        "{task}, which you finished, was sent back by {by}: {defect}\n\nDelegate the defect fix to \
         a team member on this board, verify it yourself, and finish it again: \
         cf4 task finish {task} \"<what changed and what you verified>\". \
         To ask about it: cf4 ask {task} \"<question>\"."
    );
    if let Some(in_hand) = in_hand {
        text.push_str(&format!(" {in_hand} remains open alongside it; continue it and finish it by name too."));
    }
    text
}

/// One-time reminder sent to a lead whose turn ended with open feature(s) and no delegated tasks running.
pub fn finished_yet_body(features: &[String], to: &str) -> String {
    let (named, them, finish) = match features {
        [one] => (
            one.clone(),
            "it",
            format!(
                "cf4 task finish {one} \"<what was asked, what changed, what you checked and how, and any known gap>\""
            ),
        ),
        _ => (
            and_list(features),
            "each",
            "cf4 task finish <T-n> \"<what was asked, what changed, what you checked and how, and any known gap>\""
                .to_owned(),
        ),
    };
    format!(
        "Your turn ended with {named} open and no delegated tasks running. Is {them} finished? If so, \
         finish {them}: {finish}. Only that sends the result to {to}; otherwise continue delegating."
    )
}

/// Sent once to the Chief when a lead stays silent after its `finished_yet_body` reminder (`ARCH-21`).
pub fn lead_silent_escalation_body(lead: &str, features: &[String]) -> String {
    let named = and_list(features);
    format!(
        "Lead {lead} ended its turn again with {named} open and no delegated tasks running after one reminder \
         to finish. Write to it with: cf4 say {lead} \"<what to do>\"."
    )
}

/// Durable attention alert when a standing seat hits a harness error, auth prompt, or quota refusal (`ARCH-21`).
pub fn coordinator_attention_body(role: MemberRole, name: &str, why: &str, said: Option<&str>) -> String {
    let who = role_subject(role, name);
    let head = format!("Coordinator needs attention: {who} cannot continue ({why}).");
    let tail = if role == MemberRole::Lead {
        format!(
            "Switch it to its backup with: cf4 team use-backup {name} --now, or ask the user to inspect \
             or switch its harness/model."
        )
    } else {
        format!(
            "Inspect its terminal with: cf4 screen {name}, or switch its harness/model with: \
             cf4 team switch {name} --harness <harness> --model <model>."
        )
    };
    match said.map(str::trim).filter(|s| !s.is_empty()) {
        Some(said) => format!("{head}\nWhat its harness said:\n{}\n{tail}", quoted(said)),
        None => format!("{head} {tail}"),
    }
}

/// One-time notice sent to the user when Claude Code waits on folder trust via OSC 7501 (`TEAM-35`).
pub fn folder_trust_body(role: MemberRole, name: &str, dir: &str, task: Option<&str>) -> String {
    let who = role_subject(role, name);
    let screen = match (role.takes_tasks(), task) {
        (true, Some(task)) => format!("cf4 screen {name} {task}"),
        _ => format!("cf4 screen {name}"),
    };
    format!(
        "{who} (Claude Code) is waiting for one-time folder trust for {dir}. Open its terminal \
         ({screen}) and trust this folder once so it can continue."
    )
}

/// Answer forwarded to a backup worker when a question was answered after failover.
pub fn moved_question_answer(question: &str, asker: &str, task: &str, asked: &str, answer: &str) -> String {
    format!("The answer to {question}, which @{asker} asked on {task} before it moved to you (\"{asked}\"): {answer}")
}

pub fn rework_body(task: &str, note: &str) -> String {
    format!("{task} needs more work: {note}")
}

/// Summary delivered to a restarted worker terminal for its active task.
pub fn standing_task(task: &str, title: &str, brief: &str, sent_back: &[&str], reported: Option<&str>) -> String {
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
        None => text.push_str(
            "\n\nContinue in this folder; earlier changes are still here. When done, run: \
             cf4 task finish \"<result>\". If blocked, run: cf4 ask \"<question>\".",
        ),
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

/// Context describing whose trouble a notice is about and who reads it.
pub struct TroubleWith<'a> {
    pub task: &'a str,
    pub worker: &'a str,
    pub role: MemberRole,
    pub unread: Unread,
    pub for_the_person: bool,
    pub reported_before: bool,
}

fn say_to_cmd(member: &str, role: MemberRole, task: Option<&str>) -> String {
    match (role.takes_tasks(), task) {
        (true, Some(task)) => format!("cf4 say {member} --task {task} \"<what to do>\""),
        _ => format!("cf4 say {member} \"<what to do>\""),
    }
}

fn look_at(worker: &str, role: MemberRole, task: &str, with: &TroubleWith<'_>) -> String {
    if with.for_the_person {
        if role.takes_tasks() {
            format!("Look at its terminal: cf4 screen {worker} {task}.")
        } else {
            format!("Look at its terminal: cf4 screen {worker}.")
        }
    } else {
        "Only the user can inspect its terminal: cf4 say person \"<what you need>\".".to_owned()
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
    use crate::board::Trouble;
    let TroubleWith { task, worker, role, .. } = *with;
    let subj = role_subject(role, worker);
    let obj = role_object(role, worker);
    let say_cmd = say_to_cmd(worker, role, Some(task));
    match trouble {
        Trouble::Silent { said_then, said_after, first_line } => {
            let head = format!(
                "{subj} ended its turn on {task} without reporting a result or asking a question, \
                 after one reminder."
            );
            let tail = format!(
                "{task} is still open: only its assignee's own report marks it done. Write to it with: {say_cmd}."
            );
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
            let why = match (stopped, with.for_the_person) {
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
            let next = what_would_help(worker, role, Some(task), &terminal, *gave_up, with.for_the_person);
            format!("{what} {gave_up_how} {next}")
        }
        Trouble::HarnessError { said } => {
            let head = format!(
                "{subj}'s harness reported an error while holding {task}. This is a harness error, \
                 not a question waiting for an answer."
            );
            let (look, reported) = (look_at(worker, role, task, with), reported(with));
            let tail = format!(
                "{task} is still open: {reported}. {look} Once resolved, send a message to start a turn: {say_cmd}."
            );
            match said {
                Some(said) if !said.trim().is_empty() => {
                    format!("{head}\nWhat the harness said (not a report):\n{}\n{tail}", quoted(said))
                }
                _ => format!("{head} {tail}"),
            }
        }
        Trouble::Refused { why, said } => {
            let (look, reported) = (look_at(worker, role, task, with), reported(with));
            format!(
                "{subj}'s provider refused its turn while holding {task}: {why}.\n\
                 What its harness said (not a report):\n{}\n\
                 {task} is still open: {reported}. {look} Once resolved, send a message to resume: {say_cmd}.",
                quoted(said)
            )
        }
        Trouble::TerminalEnded => {
            let line = format!("Send a message to restart it: {say_cmd}");
            let next = if with.for_the_person {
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
    for_the_person: bool,
) -> String {
    use crate::delivery::GaveUp;
    let ask_user = "cf4 say person \"<what you need>\"";
    let say_cmd = match (role.takes_tasks(), task) {
        (true, Some(task)) => format!("cf4 say {member} --task {task} \"<text>\""),
        _ => format!("cf4 say {member} \"<text>\""),
    };
    match (gave_up, for_the_person) {
        (GaveUp::NotRead, true) => {
            format!("Send another message to retry: {say_cmd}. Terminal: cf4 screen {terminal}.")
        }
        (GaveUp::NotRead, false) => {
            format!("Send another message to retry: {say_cmd}. Only the user can inspect its terminal: {ask_user}.")
        }
        (GaveUp::Stuck, true) => format!(
            "Delivery is paused until you interact with its terminal (type or press Enter). Screen: cf4 screen {terminal}."
        ),
        (GaveUp::Stuck, false) => {
            format!("Delivery is paused until the user interacts with its terminal: {ask_user}.")
        }
        (GaveUp::NotStarted | GaveUp::Stopped, true) => format!("Start it with: cf4 team start {member}."),
        (GaveUp::NotStarted | GaveUp::Stopped, false) => format!("Only the user can start it: {ask_user}."),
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
    for_the_person: bool,
) -> String {
    let who = role_subject(role, member);
    let waits = if role == MemberRole::Chief { " Pending reports wait there until it reads." } else { "" };
    let stopped = gave_up == crate::delivery::GaveUp::Stopped;
    let why = match (stopped, for_the_person) {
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
        what_would_help(member, role, None, member, gave_up, for_the_person)
    )
}

pub fn nudge_body(task: &str) -> String {
    format!(
        "Your turn ended and {task} is not finished. Reading the brief is not the work: complete it now \
         in this project folder. When done, run: cf4 task finish \"<result>\". \
         If blocked, run: cf4 ask \"<question>\"."
    )
}

pub fn started_again_body(task: &str) -> String {
    format!(
        "Your terminal restarted while {task} was in progress. Continue now. When done, run: \
         cf4 task finish \"<result>\". If blocked, run: cf4 ask \"<question>\"."
    )
}

pub fn ended_at_start_body(ended: &str) -> String {
    format!(
        "Your previous terminal exited while child commands were still running. Those commands were \
         stopped before restart: {ended}. Check what completed and re-run anything still needed."
    )
}
