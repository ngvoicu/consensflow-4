//! The words the board itself writes to an agent. One place, so the command line and the
//! MCP server say the same thing.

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

- When you are told there is something to read, run: cf4 inbox. What you read there is for you to act on.
- To have work done: cf4 task new \"<title>\" --brief \"<what to do, complete enough to be done alone>\" --to <worker>
- To see the seats and the tasks: cf4 board
- When a worker reports a result, look at it with: cf4 task diff <T-n>. Then merge it with: cf4 task accept <T-n>, or send it back with: cf4 task rework <T-n> \"<what to change>\"
- To answer a worker's question: cf4 answer <m-n> \"<answer>\"
- To ask the person: cf4 ask \"<question>\". To tell the person something: cf4 say you \"<text>\"
- If you have the board's tools (cf-board: inbox_read, board_show, task_new, task_assign, task_diff, task_accept, task_rework, answer, ask, say), use them in place of the commands. They do the same, and they reach the board where a sandbox keeps a command from it.
- After you give out a task, end your turn. You are told when there is news; do not wait in a loop, and do not do a worker's task yourself unless the person asks you to.
"
    } else {
        "You are a worker on a ConsensFlow board. You work in this folder, which is your own copy \
of the project. Your Chief gives you one task at a time, and does not see what you write in \
this terminal: the board's commands are how you answer it.

- When you are told there is something to read, run: cf4 inbox. What you read there is for you to act on, not to report.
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

/// Whose trouble a notice is about, and who reads it.
pub struct TroubleWith<'a> {
    pub task: &'a str,
    pub worker: &'a str,
    /// The task was given and its worker has not read it: the task itself did not arrive.
    pub task_unread: bool,
    /// The person reads this; else the Chief does.
    pub for_the_person: bool,
}

/// What whoever decides on a task is told when its worker is not getting on. Each command
/// named is one the reader may run: the Chief cannot look at a terminal or start a seat.
/// What is offered is what would help: a line to a worker whose terminal is stuck is not
/// told to it, and is not offered.
pub fn trouble_body(with: &TroubleWith<'_>, trouble: &crate::board::Trouble<'_>) -> String {
    use crate::board::Trouble;
    use crate::delivery::GaveUp;
    let TroubleWith { task, worker, .. } = *with;
    let changes = format!("What it changed so far: cf4 task diff {task}.");
    let ask_the_person = "cf4 say you \"<what you want of them>\"";
    match trouble {
        Trouble::Silent => format!(
            "Worker {worker} ended its turn on {task} without reporting a result or asking a \
             question, after one reminder. {task} is still open: only its worker's own report \
             marks it done. {changes} Write to it with: cf4 say {worker} \"<what to do>\"."
        ),
        Trouble::NotReached { why, gave_up } => {
            let what = if with.task_unread {
                format!("{task} has not reached worker {worker}: {why}.")
            } else {
                format!(
                    "Worker {worker}, in the middle of {task}, has not read what was last \
                     written to it: {why}. {changes}"
                )
            };
            let next = match (gave_up, with.for_the_person) {
                (GaveUp::NotRead, true) => format!(
                    "A new line to it is told to it once more: cf4 say {worker} \"<text>\". \
                     Its terminal: cf4 screen {worker}."
                ),
                (GaveUp::NotRead, false) => format!(
                    "A new line to it is told to it once more: cf4 say {worker} \"<text>\". \
                     Only the person can look at its terminal: {ask_the_person}."
                ),
                (GaveUp::Stuck, true) => format!(
                    "Nothing more is told to it until you have had a hand in its terminal: \
                     in the window, type there or press Enter. What it shows: cf4 screen {worker}."
                ),
                (GaveUp::Stuck, false) => format!(
                    "Nothing more is told to it until the person has had a hand in its \
                     terminal: {ask_the_person}."
                ),
                (GaveUp::NotStarted, true) => format!("Start it with: cf4 seat start {worker}."),
                (GaveUp::NotStarted, false) => {
                    format!("Only the person can start it: {ask_the_person}.")
                }
            };
            format!("{what} The board has stopped trying by itself. {next}")
        }
        Trouble::TerminalEnded => {
            let next = if with.for_the_person {
                format!("Start it again with: cf4 seat start {worker}.")
            } else {
                format!("Only the person can start it: {ask_the_person}.")
            };
            format!(
                "Worker {worker}'s terminal ended while {task} was under way, and nothing \
                 waits that would start it. {changes} {next}"
            )
        }
    }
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
