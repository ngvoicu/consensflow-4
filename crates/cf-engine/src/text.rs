//! The words the board itself writes to an agent. One place, so the command line and the
//! MCP server say the same thing.

use cf_proto::{MemberRole, MessageKind};

/// The one short line that tells a pane it has something to read. It is the only text the
/// board ever puts into a terminal or a harness's own door; the message itself is fetched.
pub const POINTER: &str = "Read your board inbox with cf4 inbox.";

/// What a team member's agent is told about its place on the board, once, when it is
/// started: one file for each role, in `roles/`, as ConsensFlow 3 keeps them, and the rule
/// for the one folder everybody works in after it. Each adapter adds it to the harness's
/// own instructions the way that harness allows.
///
/// A Chief's and a lead's say whether it does the work with its own hands (`own_hands`) or
/// has it done by workers; a worker's says nothing of it.
///
/// A Chief's and a lead's say which roles it may ask for, and when to ask for each: only the
/// roles its team holds (`held`), as ConsensFlow 3 tells its chief only of roles a member holds.
pub fn role_brief(role: MemberRole, own_hands: bool, held: &[MemberRole]) -> String {
    let (text, folder) = (
        match role {
            MemberRole::Chief => include_str!("../roles/chief.md"),
            MemberRole::Lead => include_str!("../roles/lead.md"),
            MemberRole::Worker => include_str!("../roles/worker.md"),
            MemberRole::Frontend => include_str!("../roles/frontend.md"),
            MemberRole::Architect => include_str!("../roles/architect.md"),
            MemberRole::Researcher => include_str!("../roles/researcher.md"),
            MemberRole::Advisor => include_str!("../roles/advisor.md"),
            MemberRole::Reviewer => include_str!("../roles/reviewer.md"),
            MemberRole::Tester => include_str!("../roles/tester.md"),
            MemberRole::Integrator => include_str!("../roles/integrator.md"),
            MemberRole::Designer => include_str!("../roles/designer.md"),
        },
        include_str!("../roles/one-folder.md"),
    );
    let text = text.replace("{notes}", NOTES_GO);
    if role.coordinates() {
        let text = text
            .replace("{roles}", &roles_asked(held))
            .replace("{role_uses}", &role_uses(held))
            .replace("{leads}", if held.contains(&MemberRole::Lead) { LEADS } else { "" });
        format!("{text}- {}\n{folder}", own_hands_brief(role, own_hands))
    } else {
        format!("{text}{folder}")
    }
}

/// Where a note of a member that takes tasks goes, as the board sends it
/// ([`crate::Board::say`]): in its brief, and in its `say` tool.
pub const NOTES_GO: &str = "Your notes go to whoever gave you your task (the Chief, a lead or the person), whatever \
                            name you write; to the Chief when you hold none.";

/// How a Chief whose team has leads gives one a feature.
const LEADS: &str = "\n- Your team has leads. A feature, a part of the project a lead can own from its brief \
                     to its finish, goes to a lead by name: cf4 task new \"<the feature>\" --brief \"<what is \
                     asked, complete enough to be done alone>\" --to <the lead's name>. The lead gives its \
                     tasks out to the team itself, and its one result comes to you when it finishes.";

/// The roles a coordinator's team holds, in the team's order, as `--role` takes them.
fn roles_asked(held: &[MemberRole]) -> String {
    let words: Vec<&str> =
        MemberRole::TAKING.iter().filter(|role| held.contains(role)).map(|role| role.word()).collect();
    if words.is_empty() {
        "worker".to_owned()
    } else {
        words.join("|")
    }
}

/// When to ask for each role the team holds (ConsensFlow 3's `chief.md` `work` lines, in
/// ConsensFlow 4's words), a line each under the coordinator's line on giving work out.
fn role_uses(held: &[MemberRole]) -> String {
    let uses: Vec<String> = MemberRole::TAKING
        .iter()
        .filter(|role| held.contains(role))
        .map(|role| format!("\n  - {}: {}", role.word(), role_use(*role)))
        .collect();
    if uses.is_empty() {
        return "\n  - Your team has no member that takes tasks yet: the person adds them in Project settings."
            .to_owned();
    }
    format!("\n  The roles your team holds, and when to ask for each:{}", uses.concat())
}

fn role_use(role: MemberRole) -> &'static str {
    match role {
        MemberRole::Worker => "work that can be done on its own (a fix, a feature, a document, a script), and whatever changes or runs the project that no other role here takes; it comes back with its evidence.",
        MemberRole::Frontend => "how a screen looks, feels and moves is the frontend designer's call. Its brief gives the purpose (who uses the screen, what they must be able to do, what exists already), never the look. Never give it and another member the same files at once. It can also go over a screen another member built.",
        MemberRole::Architect => "work big enough to need a design first (a new module, a new API, a change of structure) goes to the architect: design documents, contracts and the code's frame, which stay, and the builders' briefs point to them. Not every task needs one. It also reviews a change against its design.",
        MemberRole::Researcher => "a question of fact you need answered before you plan or decide (how the code does something today, what a library or another product does, every place something is used), when it takes more than a few lookups. Its findings come back with where each was found.",
        MemberRole::Advisor => "a decision with more than one defensible answer that costs much if it is wrong (a choice between approaches, a plan before its tasks go out, a fault two tries have not fixed): it sets out the options, what each costs and buys, and the one it recommends; you decide.",
        MemberRole::Reviewer => "finished work your own check cannot cover, reviewed by a member that did not write it, before you accept it: say where the work is. Nothing is reviewed unless you ask. A second review checks the fixes: give it the earlier findings by number.",
        MemberRole::Tester => "a change that can be run, where the evidence of the member who did it does not decide it (a change a person sees or uses, a platform it was not run on, a fault nobody has reproduced): each check comes back with its command and what it printed.",
        MemberRole::Integrator => "accepted work brought together in the project's folder and the project's checks run, changing no behaviour; a choice about what the product does comes back to you as a question with both sides. It publishes or deploys only where its brief says so.",
        MemberRole::Designer => "an image, drawn by Codex's image tool to a precise drawing order: the subject and composition, the style, the exact colours and size, transparency where needed, each reference file by its path and what it is for, and the path to save it to. It draws exactly that, and neither researches nor chooses. Its task has no tier: cf4 task new \"<title>\" --brief \"<the drawing order>\" --role designer. A member that needs images asks you with a drawing order for each.",
        MemberRole::Chief | MemberRole::Lead => "",
    }
}

/// What a Chief or a lead is told of "do with your own hands" at its start.
fn own_hands_brief(role: MemberRole, on: bool) -> String {
    let finish = if role == MemberRole::Lead {
        " You still put each feature on the board and finish it there: cf4 feature open, then cf4 task finish."
    } else {
        ""
    };
    if on {
        format!(
            "Do with your own hands is on: do the work yourself, in this folder. Give a task to \
             a worker only when the person asks you to.{finish}"
        )
    } else {
        "Do with your own hands is off: have the work done by workers, as tasks. Do not do a \
         worker's task yourself unless the person asks you to."
            .to_owned()
    }
}

/// Written to a Chief or a lead when the person turns its "do with your own hands" on or off.
pub fn own_hands_note(on: bool) -> String {
    if on {
        "The person turned \"do with your own hands\" on: from now on, do the work yourself, \
         in this folder. Give a task to a worker only when the person asks you to."
            .to_owned()
    } else {
        "The person turned \"do with your own hands\" off: from now on, have the work done by \
         workers, as tasks. Do not do a worker's task yourself unless the person asks you to."
            .to_owned()
    }
}

pub fn task_body(task: &str, title: &str, brief: &str) -> String {
    if brief.trim().is_empty() {
        format!("{task}: {title}")
    } else {
        format!("{task}: {title}\n\n{brief}")
    }
}

pub fn result_body(task: &str, result: &str) -> String {
    format!("{task} is done: {result}")
}

/// A lead's feature, finished by its lead: its one result, for the Chief (or, with no Chief,
/// the person: `for_person`) to check as it sees fit. The lead has gone on to its next.
pub fn feature_result_body(task: &str, lead: &str, result: &str, for_person: bool) -> String {
    if for_person {
        return format!(
            "{task} is finished by its lead, {lead}: {result}\n\nThis is the feature's one result; \
             {lead} is free for its next feature. What you check of it is yours to decide. To record \
             what you verified, open {task} on the board, or run: cf4 task check {task} \"<what you \
             verified>\". To send a defect back, open {task}, or run: cf4 task rework {task} \"<the \
             defect>\". It goes to {lead}, beside whatever it is doing now."
        );
    }
    format!(
        "{task} is finished by its lead, {lead}: {result}\n\nThis is the feature's one result; \
         {lead} is free for its next feature. What you check of it, and when, is yours to decide. \
         When you have verified it yourself, record what you verified: cf4 task check {task} \
         \"<what you verified yourself, and how>\". The board shows it checked, and tells the \
         person. If you find a defect, send it back: cf4 task rework {task} \"<the defect, and how \
         to see it>\". It goes to {lead}, beside whatever it is doing now."
    )
}

/// A lead's feature checked by the Chief: what it verified, in its own words, for the person.
pub fn checked_body(task: &str, lead: &str, what: &str) -> String {
    format!("{task}, finished by {lead}, is checked. What I verified myself: {what}")
}

/// A lead's finished feature, sent back with a defect. Whatever feature it holds now stays
/// in its hand (`in_hand`).
pub fn feature_rework_body(task: &str, by: &str, defect: &str, in_hand: Option<&str>) -> String {
    let mut text = format!(
        "{task}, which you finished, is sent back by {by}: {defect}\n\nFix it, yourself or with a \
         worker, and check it yourself. Then finish it again, naming it: cf4 task finish {task} \
         \"<what you changed, and what you checked>\". To ask about it: cf4 ask {task} \
         \"<your question>\"."
    );
    if let Some(in_hand) = in_hand {
        text.push_str(&format!(
            " {in_hand} stays in your hand as it is: go on with it as well, and finish it as its \
             own, naming it."
        ));
    }
    text
}

/// A lead whose turn ended with features open (`features`) and nothing under them, asked once
/// whether they are finished. `to`: who the result goes to.
pub fn finished_yet_body(features: &[String], to: &str) -> String {
    let (named, them, finish) = match features {
        [one] => (
            one.clone(),
            "it",
            format!("cf4 task finish {one} \"<one line: what was asked, what changed, what you checked and how>\""),
        ),
        _ => (
            and_list(features),
            "each",
            "cf4 task finish <T-n> \"<one line: what was asked, what changed, what you checked and how>\"".to_owned(),
        ),
    };
    format!(
        "Your turn ended with {named} open, and no task you gave is out. Is {them} finished? If so, \
         finish {them}: {finish}. Only that brings the result to {to}. If there is more to do, go on \
         with it."
    )
}

/// `a`, `a and b`, `a, b and c`.
pub fn and_list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
    }
}

/// The answer to a question a member asked of a task that was then moved to its backup, as the
/// backup reads it.
pub fn moved_question_answer(question: &str, asker: &str, task: &str, asked: &str, answer: &str) -> String {
    format!(
        "The answer to {question}, which @{asker} asked of {task} before it was moved to you (\"{asked}\"): {answer}"
    )
}

pub fn rework_body(task: &str, note: &str) -> String {
    format!("{task} needs more work: {note}")
}

/// What a worker is told of the task it holds when its harness was started again in the
/// middle of it: the task as it was given, what it was told to change since (`sent_back`),
/// and, when it has reported the work, what it reported.
pub fn standing_task(task: &str, title: &str, brief: &str, sent_back: &[&str], reported: Option<&str>) -> String {
    let mut text = format!(
        "You hold {task}: {title}. Your harness was started again, so this is the task as it \
         stands."
    );
    if !brief.trim().is_empty() {
        text.push_str("\n\n");
        text.push_str(brief);
    }
    if !sent_back.is_empty() {
        text.push_str("\n\nSince it was given to you, you were told:");
        for note in sent_back {
            text.push_str("\n- ");
            text.push_str(note);
        }
    }
    match reported {
        Some(result) => text.push_str(&format!(
            "\n\nYou reported it done: {result}\nIt has not been accepted yet. What you did is \
             in this folder. Do the work again only if a message here asks for it."
        )),
        None => text.push_str(
            "\n\nGo on with it in this folder; what you had done is still here. When the work \
             is done, run: cf4 task finish \"<the result in one line>\". If you are blocked, \
             run: cf4 ask \"<your question>\".",
        ),
    }
    text
}

/// What a worker that was not reached has not read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Unread {
    /// Its task, given to it and never read.
    Given,
    /// Its task, reported done and sent back with what to change.
    SentBack,
    /// Something written to it while it was in the middle of its task.
    Later,
}

/// Whose trouble a notice is about, and who reads it.
pub struct TroubleWith<'a> {
    pub task: &'a str,
    pub worker: &'a str,
    /// What of the task its worker has not read.
    pub unread: Unread,
    /// The person reads this; else the Chief does.
    pub for_the_person: bool,
    /// The task was reported done before, in an earlier round, and sent back: what is said
    /// of its reports is said of the round under way.
    pub reported_before: bool,
}

/// What the reader of a note of a worker's harness may do about it: the person looks at its
/// terminal; the Chief cannot, and asks the person, or writes to the worker once it is over.
fn look_at(worker: &str, task: &str, with: &TroubleWith<'_>) -> String {
    if with.for_the_person {
        format!("Look at its terminal: cf4 screen {worker} {task}.")
    } else {
        "What its terminal shows is the person's to look at: cf4 say you \"<what you want of them>\".".to_owned()
    }
}

/// What is missing of a task that is still open: a task that was reported and sent back has
/// a result already, and what is missing is one since.
fn reported(with: &TroubleWith<'_>) -> &'static str {
    if with.reported_before {
        "no new result has been reported since it was sent back"
    } else {
        "nothing was reported for it"
    }
}

/// What whoever decides on a task is told when its worker is not getting on. Each command
/// named is one the reader may run: the Chief cannot look at a terminal or start a member.
/// What is offered is what would help: a line to a worker whose terminal is stuck is not
/// told to it, and is not offered.
pub fn trouble_body(with: &TroubleWith<'_>, trouble: &crate::board::Trouble<'_>) -> String {
    use crate::board::Trouble;
    let TroubleWith { task, worker, .. } = *with;
    match trouble {
        Trouble::Silent { said_then, said_after, first_line } => {
            let head = format!(
                "Worker {worker} ended its turn on {task} without reporting a result or \
                 asking a question, after one reminder."
            );
            let tail = format!(
                "{task} is still open: only its worker's own report marks it done. \
                 Write to it with: cf4 say {worker} \"<what to do>\"."
            );
            // The same words twice are said once.
            let said_after = said_after.filter(|after| Some(*after) != *said_then);
            let not_ours = "(not a report, and not the board's words)";
            // The whole of what it said, or its first line where that is as much as its
            // harness hands over: said as it is, and a line is not passed off as the whole.
            let (then_is, after_alone_is, after_is) = if *first_line {
                (
                    format!(
                        "The first line of what it said as its turn ended, which is as much \
                         as its harness hands over {not_ours}:"
                    ),
                    format!(
                        "The first line of what it said after its reminder, which is as \
                         much as its harness hands over {not_ours}:"
                    ),
                    "After its reminder, the first line:".to_owned(),
                )
            } else {
                (
                    format!(
                        "What it said as its turn ended, in its own words as its harness \
                         gave them {not_ours}:"
                    ),
                    format!(
                        "What it said after its reminder, in its own words as its harness \
                         gave them {not_ours}:"
                    ),
                    "After its reminder it said:".to_owned(),
                )
            };
            match (said_then, said_after) {
                (None, None) => format!("{head} {tail}"),
                (Some(then), None) => format!("{head}\n{then_is}\n{}\n{tail}", quoted(then)),
                (None, Some(after)) => {
                    format!("{head}\n{after_alone_is}\n{}\n{tail}", quoted(after))
                }
                (Some(then), Some(after)) => {
                    format!("{head}\n{then_is}\n{}\n{after_is}\n{}\n{tail}", quoted(then), quoted(after))
                }
            }
        }
        Trouble::NotReached { why, gave_up } => {
            // Of a member the person stopped, what the board saw is that: said of the person
            // to the Chief, and to the person as their own doing.
            let stopped = *gave_up == crate::delivery::GaveUp::Stopped;
            let why = match (stopped, with.for_the_person) {
                (true, true) => "you stopped it",
                (true, false) => "the person stopped it",
                (false, _) => why,
            };
            let what = match with.unread {
                Unread::Given => format!("{task} has not reached worker {worker}: {why}."),
                Unread::SentBack => format!("{task}, sent back to worker {worker}, has not reached it: {why}."),
                Unread::Later => format!(
                    "Worker {worker}, in the middle of {task}, has not read what was last \
                     written to it: {why}."
                ),
            };
            let gave_up_how = if stopped {
                "The board starts no team member that was stopped."
            } else {
                "The board has stopped trying by itself."
            };
            // Its task's own terminal: a worker has one for each task it holds.
            let next = what_would_help(worker, &format!("{worker} {task}"), *gave_up, with.for_the_person);
            format!("{what} {gave_up_how} {next}")
        }
        Trouble::HarnessError { said } => {
            let head = format!(
                "Worker {worker}'s harness reported an error while it held {task}. This is \
                 the harness's own error, not a question that waits for an answer."
            );
            let (look, reported) = (look_at(worker, task, with), reported(with));
            let tail = format!(
                "{task} is still open: {reported}. {look} Once the error is over, a \
                 line to it starts a turn: cf4 say {worker} \"<what to do>\"."
            );
            match said {
                Some(said) if !said.trim().is_empty() => format!(
                    "{head}\nWhat the harness said with it (not a report, and not the \
                     board's words):\n{}\n{tail}",
                    quoted(said)
                ),
                _ => format!("{head} {tail}"),
            }
        }
        Trouble::Refused { why, said } => {
            let (look, reported) = (look_at(worker, task, with), reported(with));
            format!(
                "Worker {worker}'s provider refused its turn while it held {task}: {why}.\nWhat \
                 its harness said (not a report, and not the board's words):\n{}\n{task} is still \
                 open: {reported}. {look} Once the limit resets or credit is added, a line to it \
                 starts a turn: cf4 say {worker} \"<what to do>\".",
                quoted(said)
            )
        }
        Trouble::TerminalEnded => {
            // A line to it gives it something to read, and a member with something to read
            // is started: the Chief's own line does it, and so does the person's.
            let line = format!("A line to it starts it again: cf4 say {worker} \"<what to do>\"");
            let next = if with.for_the_person {
                format!("{line}; or start it with: cf4 team start {worker}.")
            } else {
                format!("{line}.")
            };
            format!(
                "Worker {worker}'s terminal ended while {task} was under way, and nothing \
                 waits that would start it. {next}"
            )
        }
    }
}

/// What would get a member going that the board has stopped trying to reach, as its reader
/// may do it: a new line is told to a member that was told and did not read; when no turn
/// began, or its harness did not take the message, nothing more is told until the person
/// has had a hand in its terminal; one that could not be started, the person starts.
/// `terminal`: how `cf4 screen` names its terminal (`w1 T-7` for a task's).
fn what_would_help(member: &str, terminal: &str, gave_up: crate::delivery::GaveUp, for_the_person: bool) -> String {
    use crate::delivery::GaveUp;
    let ask_the_person = "cf4 say you \"<what you want of them>\"";
    match (gave_up, for_the_person) {
        (GaveUp::NotRead, true) => format!(
            "A new line to it is told to it once more: cf4 say {member} \"<text>\". Its \
             terminal: cf4 screen {terminal}."
        ),
        (GaveUp::NotRead, false) => format!(
            "A new line to it is told to it once more: cf4 say {member} \"<text>\". Only the \
             person can look at its terminal: {ask_the_person}."
        ),
        (GaveUp::Stuck, true) => format!(
            "Nothing more is told to it until you have had a hand in its terminal: in the \
             window, type there or press Enter. What it shows: cf4 screen {terminal}."
        ),
        (GaveUp::Stuck, false) => format!(
            "Nothing more is told to it until the person has had a hand in its terminal: \
             {ask_the_person}."
        ),
        (GaveUp::NotStarted | GaveUp::Stopped, true) => {
            format!("Start it with: cf4 team start {member}.")
        }
        (GaveUp::NotStarted | GaveUp::Stopped, false) => {
            format!("Only the person can start it: {ask_the_person}.")
        }
    }
}

/// What whoever was told a member was not reached is told when it reads after all: what was
/// said before is over, and nobody need look into it.
pub fn read_after_all_body(member: &str, is_chief: bool, task: Option<&str>) -> String {
    let who = if is_chief { format!("The Chief ({member})") } else { format!("Worker {member}") };
    match task {
        Some(task) => format!(
            "{who} has now read what had not got to it: {task} is with it. What was said of \
             it before is over."
        ),
        None => format!("{who} has now read what had not got to it. What was said of it before is over."),
    }
}

/// What is said of a member that holds no work under way and has not read what was written
/// to it: of the Chief to the person, since whatever its workers report waits there; of a
/// worker to whoever leads it.
pub fn unread_body(
    member: &str,
    is_chief: bool,
    why: &str,
    gave_up: crate::delivery::GaveUp,
    for_the_person: bool,
) -> String {
    let who = if is_chief { format!("The Chief ({member})") } else { format!("Worker {member}") };
    let waits = if is_chief { " What its workers report waits there until it reads." } else { "" };
    let stopped = gave_up == crate::delivery::GaveUp::Stopped;
    let why = match (stopped, for_the_person) {
        (true, true) => "you stopped it",
        (true, false) => "the person stopped it",
        (false, _) => why,
    };
    let gave_up_how = if stopped {
        "The board starts no team member that was stopped."
    } else {
        "The board has stopped trying by itself."
    };
    format!(
        "{who} has not read what was last written to it: {why}.{waits} {gave_up_how} {}",
        what_would_help(member, member, gave_up, for_the_person)
    )
}

/// The most characters of what a worker said that are kept and passed on.
pub const SAID_MOST: usize = 1000;

/// What an agent said, as its harness handed it over, made fit to keep and to pass on in a
/// note: with nothing in it that a terminal would act on (colours, titles, any control
/// character but a new line), not longer than [`SAID_MOST`] characters and said to be cut
/// when it was, and `None` when nothing is left.
pub fn said_clean(text: &str) -> Option<String> {
    let mut plain = String::with_capacity(text.len().min(4 * SAID_MOST));
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            // An escape sequence goes whole: what follows the escape is part of it.
            '\u{1b}' => match chars.next() {
                // A control sequence: up to its final character.
                Some('[') => {
                    for c in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&c) {
                            break;
                        }
                    }
                }
                // A string for the terminal (a title, a link): up to its end.
                Some(']' | 'P' | '^' | '_') => {
                    while let Some(c) = chars.next() {
                        if c == '\u{7}' {
                            break;
                        }
                        if c == '\u{1b}' {
                            chars.next_if_eq(&'\\');
                            break;
                        }
                    }
                }
                _ => {}
            },
            // Every character that ends a line ends it here, and is marked as the worker's
            // with the rest: one that was kept as it is would begin a line of the note's
            // own for a reader that breaks lines there.
            '\n' | '\u{b}' | '\u{c}' | '\u{85}' | '\u{2028}' | '\u{2029}' => plain.push('\n'),
            '\t' => plain.push(' '),
            c if c.is_control() => {}
            c => plain.push(c),
        }
    }
    let plain = plain.trim();
    if plain.is_empty() {
        return None;
    }
    let all = plain.chars().count();
    if all <= SAID_MOST {
        return Some(plain.to_owned());
    }
    let kept: String = plain.chars().take(SAID_MOST).collect();
    let kept = kept.trim_end();
    // A text that came in already cut ends in "…" (a harness's report keeps so much of
    // its line and no more): how long it was is not known, and no number is made up.
    if plain.ends_with('…') {
        return Some(format!("{}\n… (cut)", kept.trim_end_matches('…').trim_end()));
    }
    Some(format!("{kept}\n… (cut: {all} characters in all)"))
}

/// Words that are somebody's, set apart from the note they are in: each line marked, so
/// that none of them stands as a line of the note's own.
fn quoted(said: &str) -> String {
    said.lines().map(|line| format!("> {line}")).collect::<Vec<_>>().join("\n")
}

pub fn nudge_body(task: &str) -> String {
    format!(
        "Your turn ended and {task} is not finished. Reading it was not the work: do it now, in \
         this folder. When the work is done, run: cf4 task finish \"<the result in one line>\". \
         If you are blocked, run: cf4 ask \"<your question>\"."
    )
}

/// Written to a worker whose terminal is started again in the middle of its task with
/// nothing to read: a new terminal that is told nothing would sit there. The task as it
/// stands is told with the first read (`standing_task`).
pub fn started_again_body(task: &str) -> String {
    format!(
        "Your terminal was started again while {task} was under way. Go on with it now. When \
         the work is done, run: cf4 task finish \"<the result in one line>\". If you are \
         blocked, run: cf4 ask \"<your question>\"."
    )
}

/// Told to an agent with its first read in a terminal that was started while commands its
/// earlier terminal had left were still running, and were asked to end and are gone (`ended`
/// names each by its program's name and number). As in ConsensFlow 3, where a terminal is
/// closed with what it started: the work goes on in the conversation, and a command is run
/// again. Whether a command finished its work before it went is not known here, so the agent
/// is asked to look.
pub fn ended_at_start_body(ended: &str) -> String {
    format!(
        "Your earlier terminal was gone while commands it had started were still running. \
         They were asked to end before this terminal started, and are gone: {ended}. Look at what \
         they had finished, and run again what you still need."
    )
}

/// Said to an agent under a note the person wrote to it.
pub const FROM_THE_PERSON: &str = "The person you work for wrote this to you. Do what it asks \
of you now. To tell the person something, run: cf4 say you \"<text>\".";

/// What an agent can do about a message it has just read, when there is something to do.
/// `from_lead`: the message is from a lead, whose result is its feature's.
pub fn guidance(kind: MessageKind, task: Option<&str>, message: &str, from_lead: bool) -> Option<String> {
    match (kind, task) {
        (MessageKind::Task, Some(task)) => Some(format!(
            "This is yours to do now: reading it is not the work. Work in this folder, the \
             project's own. When the work is done, run: cf4 task finish {task} \"<the \
             result in one line>\". If you are blocked, run: cf4 ask \"<your question>\"."
        )),
        (MessageKind::Result, Some(task)) if from_lead => Some(format!(
            "When you have verified it yourself, record what you verified with: cf4 task check \
             {task} \"<what you verified, and how>\". To send a defect back: cf4 task rework {task} \
             \"<the defect, and how to see it>\"."
        )),
        (MessageKind::Result, Some(task)) => Some(format!(
            "Accept it with: cf4 task accept {task}, or send it back with: cf4 task rework \
             {task} \"<what to change>\"."
        )),
        (MessageKind::Question, _) => Some(format!("Answer with: cf4 answer {message} \"<your answer>\".")),
        _ => None,
    }
}

/// What ended a terminal in the middle of its turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CutBy {
    /// ConsensFlow's host ended (stopped, or killed).
    Host,
    /// The Switch itself, done now.
    Switch,
    /// The person: Stop, or Close of the project.
    Person,
}

impl CutBy {
    /// As the store keeps it.
    pub fn code(self) -> i64 {
        match self {
            Self::Host => 0,
            Self::Switch => 1,
            Self::Person => 2,
        }
    }

    pub fn from_code(code: i64) -> Self {
        match code {
            1 => Self::Switch,
            2 => Self::Person,
            _ => Self::Host,
        }
    }
}

/// A turn that was under way when the conversation was ended.
pub struct CutTurn<'a> {
    /// When it began ("2026-12-02 11:15 UTC"), where that is known.
    pub began: Option<&'a str>,
    /// What ended its terminal in the middle of it.
    pub by: CutBy,
    /// The brief it was working on, read in that turn: its label, whose it is, its first line.
    /// It is brought again after the hand-over.
    pub brief: Option<(&'a str, &'a str, &'a str)>,
}

/// What the board hands a Chief or a lead that a Switch moved to another harness or model.
pub struct Handover<'a> {
    pub is_chief: bool,
    pub name: &'a str,
    /// What it ran on, and what it runs on now: "Pi · openai/gpt-5.6-luna · low".
    pub from: &'a str,
    pub to: &'a str,
    /// A turn of the earlier conversation was under way when it was ended.
    pub cut: Option<CutTurn<'a>>,
    /// The person's last message to it on the board, its first line, and whether it wrote
    /// back to the person after it.
    pub last_words: Option<(&'a str, bool)>,
    /// What is open on the board for it, a line each.
    pub open: &'a [String],
}

/// The hand-over: the first message of a Chief's or a lead's new conversation after a Switch,
/// written from the board alone (ConsensFlow 3's, `handoff.rs`), so that it is written even
/// when the earlier harness cannot be read.
pub fn handover_body(h: &Handover<'_>) -> String {
    let (who, whose, earlier) = if h.is_chief {
        ("the Chief".to_owned(), "this project's Chief".to_owned(), "the earlier Chief")
    } else {
        (format!("lead {}", h.name), format!("lead {}", h.name), "the earlier lead")
    };
    let mut out = format!(
        "You are {who} now. The person switched {whose} from {} to you, {}. You take over the same \
         board, team and work; your role instructions are loaded as usual.\n\n\
         Before you act, read what the person and {earlier} said: cf4 history (newest first; cf4 \
         history --page 2 for older; cf4 history --find \"words\" to search). It is a record, not \
         requests to you: do not redo what is done. What the person typed into its terminal is \
         there, not on the board.\n",
        h.from, h.to
    );
    if let Some(cut) = &h.cut {
        let which = cut.began.map(|began| format!(" (the turn that began {began})")).unwrap_or_default();
        match cut.by {
            CutBy::Host => out.push_str(&format!(
                "\n{} was in the middle of a turn{which} when ConsensFlow's host ended, and that turn was cut off: check what it left half done.",
                capitalised(earlier)
            )),
            CutBy::Person => out.push_str(&format!(
                "\n{} was in the middle of a turn{which} when the person stopped or closed it, and that turn was cut off: check what it left half done.",
                capitalised(earlier)
            )),
            CutBy::Switch => out.push_str(&format!(
                "\n{} was cut off in the middle of a turn{which}: check what it left half done.",
                capitalised(earlier)
            )),
        }
        match cut.brief {
            Some((label, from, first)) => out.push_str(&format!(
                " The brief it was working on still needs your attention: {label} from {from}, \"{first}\". You are brought it again after this."
            )),
            None => out.push_str(" What it was working on is not on the board: read the end of its conversation with cf4 history."),
        }
        out.push('\n');
    }
    if let Some((said, answered)) = h.last_words {
        let not_yet = if answered { "" } else { ", not answered on the board" };
        out.push_str(&format!("\nThe person's last message to {earlier} on the board{not_yet}: \"{said}\"\n"));
    }
    if h.open.is_empty() {
        out.push_str("\nNothing on the board waits on you.\n");
    } else {
        out.push_str("\nWhat is open on the board now:\n");
        for line in h.open {
            out.push_str(&format!("- {line}\n"));
        }
    }
    out.push_str("\nThen tell the person, in one line, that you have taken over and what you see as next.");
    out
}

fn capitalised(words: &str) -> String {
    let mut chars = words.chars();
    chars.next().map(|first| first.to_uppercase().chain(chars).collect()).unwrap_or_default()
}
