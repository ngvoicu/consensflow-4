//! The words the board itself writes to an agent. One place, so the command line and the
//! MCP server say the same thing.

use std::fmt::Write as _;

use cf_proto::MessageKind;

/// The one short line that tells a pane it has something to read. It is the only text the
/// board ever puts into a terminal or a harness's own door; the message itself is fetched.
pub const POINTER: &str = "Read your board inbox with cf4 inbox.";

/// What a seat's agent is told about its place on the board, once, when it is started. Each
/// adapter adds it to the harness's own instructions the way that harness allows.
pub fn role_brief(chief: bool) -> &'static str {
    if chief {
        "You are the Chief of this project on a ConsensFlow board. The person works through you. \
Workers do the work, each in its own copy of the project, one task at a time.

- When you are told there is something to read, run: cf4 inbox. What you read there is for you to act on. You are brought one message at a time: act on it and end your turn, and you are brought the next.
- To have work done: cf4 task new \"<title>\" --brief \"<what to do, complete enough to be done alone>\" --to <worker>
- To see the seats and the tasks: cf4 board
- When a worker reports a result, look at it with: cf4 task diff <T-n>. Then merge it with the command its diff ends with (cf4 task accept <T-n> --shown <name>), or send it back with: cf4 task rework <T-n> \"<what to change>\". Accept merges what you were shown and nothing written after: look first, and look again if you are told the work changed since.
- To answer a worker's question: cf4 answer <m-n> \"<answer>\"
- To ask the person: cf4 ask \"<question>\". To tell the person something: cf4 say you \"<text>\"
- If you have the board's tools (cf-board: inbox_read, board_show, task_new, task_assign, task_diff, task_accept, task_rework, answer, ask, say), use them in place of the commands. They do the same, and they reach the board where a sandbox keeps a command from it.
- After you give out a task, end your turn. You are told when there is news; do not wait in a loop, and do not do a worker's task yourself unless the person asks you to.
"
    } else {
        "You are a worker on a ConsensFlow board. You work in this folder, which is your own copy \
of the project. Your Chief gives you one task at a time, and does not see what you write in \
this terminal: the board's commands are how you answer it.

- When you are told there is something to read, run: cf4 inbox. What you read there is for you to act on, not to report. You are brought one message at a time.
- Do the task here. Whether you commit or not, your changes are taken from this folder when the task is accepted.
- When the work is done: cf4 task finish \"<the result in one line>\"
- If you are blocked: cf4 ask \"<your question>\"
- To read your task again: cf4 task show
- If you have the board's tools (cf-board: inbox_read, task_show, task_finish, ask, say), use them in place of the commands. They do the same, and they reach the board where a sandbox keeps a command from it.
- Then end your turn. You are told when there is news.
"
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

pub fn rework_body(task: &str, note: &str) -> String {
    format!("{task} needs more work: {note}")
}

/// What a worker is told of the task it holds when its harness was started again in the
/// middle of it: the task as it was given, what it was told to change since (`sent_back`),
/// and, when it has reported the work, what it reported.
pub fn standing_task(
    task: &str,
    title: &str,
    brief: &str,
    sent_back: &[&str],
    reported: Option<&str>,
) -> String {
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

/// What whoever decides on a task is told when its worker is not getting on. Each command
/// named is one the reader may run: the Chief cannot look at a terminal or start a seat.
/// What is offered is what would help: a line to a worker whose terminal is stuck is not
/// told to it, and is not offered.
pub fn trouble_body(with: &TroubleWith<'_>, trouble: &crate::board::Trouble<'_>) -> String {
    use crate::board::Trouble;
    let TroubleWith { task, worker, .. } = *with;
    let changes = format!("What it changed so far: cf4 task diff {task}.");
    match trouble {
        Trouble::Silent { said_then, said_after, first_line } => {
            let head = format!(
                "Worker {worker} ended its turn on {task} without reporting a result or \
                 asking a question, after one reminder."
            );
            let tail = format!(
                "{task} is still open: only its worker's own report marks it done. {changes} \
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
                (Some(then), Some(after)) => format!(
                    "{head}\n{then_is}\n{}\n{after_is}\n{}\n{tail}",
                    quoted(then),
                    quoted(after)
                ),
            }
        }
        Trouble::NotReached { why, gave_up } => {
            // Of a seat the person stopped, what the board saw is that: said of the person
            // to the Chief, and to the person as their own doing.
            let stopped = *gave_up == crate::delivery::GaveUp::Stopped;
            let why = match (stopped, with.for_the_person) {
                (true, true) => "you stopped it",
                (true, false) => "the person stopped it",
                (false, _) => why,
            };
            let what = match with.unread {
                Unread::Given => format!("{task} has not reached worker {worker}: {why}."),
                Unread::SentBack => format!(
                    "{task}, sent back to worker {worker}, has not reached it: {why}."
                ),
                Unread::Later => format!(
                    "Worker {worker}, in the middle of {task}, has not read what was last \
                     written to it: {why}. {changes}"
                ),
            };
            let gave_up_how = if stopped {
                "The board starts no seat that was stopped."
            } else {
                "The board has stopped trying by itself."
            };
            let next = what_would_help(worker, *gave_up, with.for_the_person);
            format!("{what} {gave_up_how} {next}")
        }
        Trouble::HarnessError { said } => {
            // What the reader may do about it: the person looks at the terminal; the Chief
            // cannot, and asks the person, or writes to the worker once the error is over.
            let head = format!(
                "Worker {worker}'s harness reported an error while it held {task}. This is \
                 the harness's own error, not a question that waits for an answer."
            );
            let look = if with.for_the_person {
                format!("Look at its terminal: cf4 screen {worker}.")
            } else {
                "What its terminal shows is the person's to look at: cf4 say you \"<what \
                 you want of them>\"."
                    .to_owned()
            };
            // A task its worker has not read yet has nothing changed in it to look at.
            let changes = match with.unread {
                Unread::Given => String::new(),
                Unread::SentBack | Unread::Later => format!("{changes} "),
            };
            // A task that was reported and sent back has a result already: what is missing
            // is one since.
            let reported = if with.reported_before {
                "no new result has been reported since it was sent back"
            } else {
                "nothing was reported for it"
            };
            let tail = format!(
                "{task} is still open: {reported}. {changes}{look} Once the error is over, a \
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
        Trouble::TerminalEnded => {
            // A line to it gives it something to read, and a seat with something to read
            // is started: the Chief's own line does it, and so does the person's.
            let line = format!("A line to it starts it again: cf4 say {worker} \"<what to do>\"");
            let next = if with.for_the_person {
                format!("{line}; or start it with: cf4 seat start {worker}.")
            } else {
                format!("{line}.")
            };
            format!(
                "Worker {worker}'s terminal ended while {task} was under way, and nothing \
                 waits that would start it. {changes} {next}"
            )
        }
    }
}

/// What would get a seat going that the board has stopped trying to reach, as its reader
/// may do it: a new line is told to a seat that was told and did not read; when no turn
/// began, or its harness did not take the message, nothing more is told until the person
/// has had a hand in its terminal; one that could not be started, the person starts.
fn what_would_help(seat: &str, gave_up: crate::delivery::GaveUp, for_the_person: bool) -> String {
    use crate::delivery::GaveUp;
    let ask_the_person = "cf4 say you \"<what you want of them>\"";
    match (gave_up, for_the_person) {
        (GaveUp::NotRead, true) => format!(
            "A new line to it is told to it once more: cf4 say {seat} \"<text>\". Its \
             terminal: cf4 screen {seat}."
        ),
        (GaveUp::NotRead, false) => format!(
            "A new line to it is told to it once more: cf4 say {seat} \"<text>\". Only the \
             person can look at its terminal: {ask_the_person}."
        ),
        (GaveUp::Stuck, true) => format!(
            "Nothing more is told to it until you have had a hand in its terminal: in the \
             window, type there or press Enter. What it shows: cf4 screen {seat}."
        ),
        (GaveUp::Stuck, false) => format!(
            "Nothing more is told to it until the person has had a hand in its terminal: \
             {ask_the_person}."
        ),
        (GaveUp::NotStarted | GaveUp::Stopped, true) => {
            format!("Start it with: cf4 seat start {seat}.")
        }
        (GaveUp::NotStarted | GaveUp::Stopped, false) => {
            format!("Only the person can start it: {ask_the_person}.")
        }
    }
}

/// What whoever asked for a task to be accepted is told when its merge is found made and
/// the board had not written it down: they were never answered. `copy` is where its copy
/// was kept, since nobody looked at what its terminal left; `None` when the copy had been
/// removed already.
pub fn merged_unwritten_body(
    task: &str,
    commit: &str,
    branch: &str,
    copy: &CopyFound<'_>,
    for_the_person: bool,
) -> String {
    let short: String = commit.chars().take(10).collect();
    // Said as what was found, which is all that is known: its work is in that branch. (A
    // task with nothing of its own to merge is found there too, and no merge was made.)
    let mut out = format!(
        "{task}'s work is in the project ({short}, in {branch}). It was being accepted when \
         the board stopped hearing of it, and the board had not written that down, so you \
         were not answered. {task} is finished now."
    );
    match copy {
        CopyFound::Kept(copy) => {
            let _ = write!(out, " Its copy was kept at {copy}: nothing there was looked at since.");
            if for_the_person {
                let _ = write!(out, " Remove it when you have looked: cf4 copy remove {task}");
            } else {
                out.push_str(" Removing it is the person's to ask.");
            }
        }
        // Its removal was under way when it stopped: the folder went, and git has not let
        // go of everything it kept for the copy. Said as that, not as a copy that is there.
        CopyFound::KeptWithNoFolder(copy) => {
            let _ = write!(
                out,
                " Its copy's folder ({copy}) is gone, and git still keeps something for the copy."
            );
            if for_the_person {
                let _ = write!(out, " What, and how to let it go: cf4 copy remove {task}");
            } else {
                out.push_str(" Letting it go is the person's to ask.");
            }
        }
        // The copy had gone before the board stopped hearing of the accept.
        CopyFound::Gone => out.push_str(" Its copy is removed."),
    }
    out
}

/// What was found of a task's copy when its merge was found made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CopyFound<'a> {
    /// Its folder is there, and is kept.
    Kept(&'a str),
    /// Its folder is not there, and git still keeps something for it.
    KeptWithNoFolder(&'a str),
    /// Nothing is left of it, and the board lists none.
    Gone,
}

/// What whoever asked for a task to be accepted is told when nothing more was heard of the
/// merge and the project cannot be read to look for it.
pub fn merge_not_looked_for_body(task: &str, branch: &str, why: &str) -> String {
    format!(
        "{task} was being merged when nothing more was heard of it, and whether the merge \
         was made could not be read from the project: {why}. {task} is left as it was. \
         Accept it again when the project can be read: if its work is in {branch} already, \
         that is only written down."
    )
}

/// What whoever was told a seat was not reached is told when it reads after all: what was
/// said before is over, and nobody need look into it.
pub fn read_after_all_body(seat: &str, is_chief: bool, task: Option<&str>) -> String {
    let who = if is_chief {
        format!("The Chief ({seat})")
    } else {
        format!("Worker {seat}")
    };
    match task {
        Some(task) => format!(
            "{who} has now read what had not got to it: {task} is with it. What was said of \
             it before is over."
        ),
        None => format!(
            "{who} has now read what had not got to it. What was said of it before is over."
        ),
    }
}

/// What is said of a seat that holds no work under way and has not read what was written
/// to it: of the Chief to the person, since whatever its workers report waits there; of a
/// worker to whoever leads it.
pub fn unread_body(
    seat: &str,
    is_chief: bool,
    why: &str,
    gave_up: crate::delivery::GaveUp,
    for_the_person: bool,
) -> String {
    let who = if is_chief {
        format!("The Chief ({seat})")
    } else {
        format!("Worker {seat}")
    };
    let waits = if is_chief {
        " What its workers report waits there until it reads."
    } else {
        ""
    };
    let stopped = gave_up == crate::delivery::GaveUp::Stopped;
    let why = match (stopped, for_the_person) {
        (true, true) => "you stopped it",
        (true, false) => "the person stopped it",
        (false, _) => why,
    };
    let gave_up_how = if stopped {
        "The board starts no seat that was stopped."
    } else {
        "The board has stopped trying by itself."
    };
    format!(
        "{who} has not read what was last written to it: {why}.{waits} {gave_up_how} {}",
        what_would_help(seat, gave_up, for_the_person)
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
    said.lines()
        .map(|line| format!("> {line}"))
        .collect::<Vec<_>>()
        .join("\n")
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

/// Said to an agent under a note the person wrote to it.
pub const FROM_THE_PERSON: &str = "The person you work for wrote this to you. Do what it asks \
of you now. To tell the person something, run: cf4 say you \"<text>\".";

/// What an agent can do about a message it has just read, when there is something to do.
pub fn guidance(kind: MessageKind, task: Option<&str>, message: &str) -> Option<String> {
    match (kind, task) {
        (MessageKind::Task, Some(task)) => Some(format!(
            "This is yours to do now: reading it is not the work. Work in this folder; it is \
             your own copy of the project. When the work is done, run: cf4 task finish \"<the \
             result in one line>\". If you are blocked, run: cf4 ask \"<your question>\". ({task})"
        )),
        (MessageKind::Result, Some(task)) => Some(format!(
            "See the changes with: cf4 task diff {task}. Then run: cf4 task accept {task}, or \
             cf4 task rework {task} \"<what to change>\"."
        )),
        (MessageKind::Question, _) => {
            Some(format!("Answer with: cf4 answer {message} \"<your answer>\"."))
        }
        _ => None,
    }
}
