//! The words the board itself writes to an agent. One place, so the command line and the
//! MCP server say the same thing.

use cf_proto::MessageKind;

/// The one short line that tells a pane it has something to read. It is the only text the
/// board ever puts into a terminal or a harness's own door; the message itself is fetched.
pub const POINTER: &str = "Read your board inbox with cf4 inbox.";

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

pub fn nudge_body(task: &str) -> String {
    format!(
        "Your turn ended and {task} is not finished. When the work is done, run: cf4 task finish \
         \"<the result in one line>\". If you are blocked, run: cf4 ask \"<your question>\"."
    )
}

/// What an agent can do about a message it has just read, when there is something to do.
pub fn guidance(kind: MessageKind, task: Option<&str>, message: &str) -> Option<String> {
    match (kind, task) {
        (MessageKind::Task, Some(task)) => Some(format!(
            "Work in this folder; it is your own copy of the project. When the work is done, \
             run: cf4 task finish \"<the result in one line>\". If you are blocked, run: cf4 ask \
             \"<your question>\". ({task})"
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
