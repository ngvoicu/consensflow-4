//! The board on the wire: projects, seats, tasks, messages, and the calls made on them.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::osc7501::Osc7501Record;
use crate::worktree::{AcceptOutcome, RemoveOutcome, WorktreeDiff, WorktreeRecord};

/// The name a message carries when it comes from, or goes to, the person.
pub const PERSON: &str = "you";
/// The name a message carries when the board itself wrote it.
pub const BOARD: &str = "board";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum SeatRole {
    Chief,
    Worker,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum TaskState {
    /// Written down, given to nobody.
    Backlog,
    /// Given to a seat, which has not read it yet.
    Queued,
    /// Read by its seat.
    Working,
    /// Its seat asked a question and waits for the answer.
    Waiting,
    /// Its seat reported the result; not accepted yet.
    Done,
    /// Accepted and merged.
    Finished,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export)]
pub enum MessageKind {
    Task,
    Result,
    Question,
    Answer,
    Note,
    Nudge,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ProjectView {
    /// The short name it was added under, by which `cf4 --project` knows it. It stays when
    /// the project is renamed.
    pub slug: String,
    /// The name it is shown by.
    pub name: String,
    pub dir: String,
    /// What the person wrote of it, for themselves. Given to the person only: no seat is
    /// told it.
    #[serde(default)]
    pub description: Option<String>,
    /// Its seats are not started by the board: the host was started since the project was
    /// last at work, or the person closed it. One Resume brings them back.
    #[serde(default)]
    pub paused: bool,
}

/// A seat to be added: who it is and what it runs on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SeatSpec {
    pub name: String,
    pub role: SeatRole,
    pub harness: String,
    pub model: Option<String>,
    /// The person's own arguments for the harness, each as one argument.
    pub args: Vec<String>,
}

/// A harness this host can run a seat on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HarnessView {
    /// The short name a seat names it by.
    pub id: String,
    /// Whether its program is found where the host looks for programs.
    pub installed: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct SeatView {
    pub name: String,
    pub role: SeatRole,
    pub harness: String,
    pub model: Option<String>,
    /// The person's own launch arguments for this seat, passed to the harness as they are.
    pub args: Vec<String>,
    pub pane_id: Option<String>,
    /// Whether the seat's terminal is running now.
    pub running: bool,
    /// What the harness reports. A running terminal that has reported nothing shows a screen
    /// the harness says nothing about, such as a trust question at startup.
    pub status: Option<Osc7501Record>,
    /// Messages this seat has not read.
    pub unread: u32,
    /// Why this seat is not getting on, when it is not: a message for it that is held
    /// back, a terminal that could not be started, or a terminal that is gone in the middle
    /// of its task with nothing waiting that would start one.
    pub held: Option<String>,
    /// The person stopped it: its terminal is not started until they start it again.
    pub stopped: bool,
    /// What the terminal that runs now was started on (its harness, and its model when it
    /// had one), when the seat was changed since: `harness` and `model` are then what its
    /// next terminal is started on, and `status` is this one's.
    #[serde(default)]
    pub started_on: Option<String>,
    /// Something its reader should know of the terminal that runs now, and that holds
    /// nothing back: its conversation could not be taken up, and it was started on a new
    /// one.
    #[serde(default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct TaskView {
    /// `T-<n>`.
    pub id: String,
    pub title: String,
    pub brief: String,
    pub state: TaskState,
    pub assignee: Option<String>,
    pub result: Option<String>,
    pub copy: Option<WorktreeRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct MessageView {
    /// `m-<n>`.
    pub id: String,
    pub from: String,
    pub to: String,
    pub task_id: Option<String>,
    pub kind: MessageKind,
    pub body: String,
    pub reply_to: Option<String>,
    #[ts(type = "number")]
    pub created_at_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct BoardView {
    pub project: ProjectView,
    pub seats: Vec<SeatView>,
    pub tasks: Vec<TaskView>,
    /// Messages for the person that the person has not read.
    pub unread_for_you: u32,
    /// The number of the last change this board is as of. Changes are announced with their
    /// numbers, which count up for as long as the host runs: a board as of an older number
    /// than one announced since is out of date.
    #[ts(type = "number")]
    pub change: u64,
}

/// A seat that a Resume did not bring back, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export)]
pub struct NotStarted {
    pub seat: String,
    pub why: String,
}

/// One call on the board. Who may make it is the board's rule, not the caller's claim.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "call", rename_all = "camelCase")]
#[ts(export)]
pub enum BoardCall {
    ProjectAdd {
        dir: String,
        name: Option<String>,
    },
    ProjectList,
    /// A project with its staff, all of it or nothing: the folder is added as a project and
    /// each seat is added to it, and then its Chief's terminal is started. The person's alone.
    /// Brings a paused project back: its Chief, and each worker that holds unfinished
    /// work, each in its own conversation. A seat the person stopped stays stopped. The
    /// person's alone.
    ProjectResume,
    /// Ends every terminal of the project, and pauses it. No seat is marked as stopped: one
    /// Resume brings them back. The person's alone.
    ProjectClose,
    ProjectStart {
        dir: String,
        name: Option<String>,
        seats: Vec<SeatSpec>,
    },
    /// Another name for the project to be shown by. Its short name and its folder stay.
    /// The person's alone.
    ProjectRename {
        name: String,
    },
    /// One line the person writes of the project, for themselves; empty takes it away. No
    /// seat is told it. The person's alone.
    ProjectDescribe {
        description: String,
    },
    /// The harnesses this host can run a seat on.
    Harnesses,
    SeatAdd {
        name: String,
        role: SeatRole,
        harness: String,
        model: Option<String>,
        args: Vec<String>,
    },
    /// What a seat runs on from its next start: its harness, its model and the person's own
    /// arguments. A terminal that is running keeps what it was started with. The person's
    /// alone.
    SeatChange {
        name: String,
        harness: String,
        model: Option<String>,
        args: Vec<String>,
    },
    /// Ends a seat's terminal and keeps it from being started for a message, until
    /// `SeatStart`. The person's alone.
    SeatStop {
        name: String,
    },
    /// Lets a stopped seat be started again, and starts its terminal now when it has
    /// somewhere to work: the Chief always, a worker that holds a task. The person's alone.
    SeatStart {
        name: String,
    },
    Show,
    /// Removes the copy the board kept when a task was accepted. Without `anyway` the same
    /// look is taken as at accept, and the answer says why it is kept; with it the copy goes
    /// whatever it holds, but never while a program works in it. The person's alone.
    CopyRemove {
        task_id: String,
        anyway: bool,
    },
    Say {
        to: String,
        body: String,
    },
    TaskNew {
        title: String,
        brief: String,
        assignee: Option<String>,
    },
    TaskAssign {
        task_id: String,
        seat: String,
    },
    /// One task. With none named, the task the calling seat holds.
    TaskShow {
        task_id: Option<String>,
    },
    /// What a task changed. The answer names the work it is the picture of.
    TaskDiff {
        task_id: String,
        /// The caller keeps the name of the work it is shown and gives it when it accepts,
        /// as the window does, which reads the changes again whenever the board changes:
        /// this look is not written down as the last the caller had. A caller that keeps
        /// nothing (an agent, the command line) leaves it off, and the board remembers.
        #[serde(default)]
        kept_by_caller: bool,
    },
    /// Merges a done task's work: the work that was shown, and no other.
    TaskAccept {
        task_id: String,
        /// The work the caller looked at, by the name its diff gave: whole, or its first
        /// characters (eight or more). With none, the work the board last showed the
        /// caller.
        #[serde(default)]
        shown: Option<String>,
    },
    TaskRework {
        task_id: String,
        note: String,
    },
    TaskFinish {
        task_id: Option<String>,
        result: String,
    },
    Inbox,
    Ask {
        question: String,
    },
    Answer {
        message_id: String,
        body: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "reply", rename_all = "camelCase")]
#[ts(export)]
pub enum BoardReply {
    Projects {
        projects: Vec<ProjectView>,
    },
    Project {
        project: ProjectView,
    },
    /// A project has another name. `was` is the name it had; its short name is as it was.
    ProjectRenamed {
        project: ProjectView,
        was: String,
    },
    /// What the person wrote of a project is saved, or taken away.
    ProjectDescribed {
        project: ProjectView,
    },
    /// What a seat runs on was changed. It runs on it from its next start: `seat.running`
    /// says whether a terminal started before is still up.
    SeatChanged {
        seat: SeatView,
    },
    /// A project was added with its staff. Its Chief's terminal is up unless `chief_failed`
    /// says why it could not be started; the project and its seats are there either way.
    ProjectStarted {
        project: ProjectView,
        chief_failed: Option<String>,
    },
    /// A project was resumed: the seats whose terminals are up for it, and those that
    /// could not be started, each with why.
    ProjectResumed {
        project: ProjectView,
        started: Vec<String>,
        not_started: Vec<NotStarted>,
    },
    /// A project was closed: the seats whose terminals were ended, and whether everything
    /// they had started is seen to be gone.
    ProjectClosed {
        project: ProjectView,
        ended: Vec<String>,
        all_ended: bool,
    },
    Harnesses {
        harnesses: Vec<HarnessView>,
    },
    Seat {
        seat: SeatView,
    },
    SeatStopped {
        seat: SeatView,
        /// Whether everything its terminal started is seen to be gone. When not, something
        /// could not be ended, or the board could not tell.
        all_ended: bool,
    },
    /// The seat is no longer stopped. Its terminal is up when `seat.running`; when it could
    /// not be started, `failed` says why, and that is a failure to whoever asked.
    SeatStarted {
        seat: SeatView,
        failed: Option<String>,
    },
    /// What became of a kept copy the person asked to have removed.
    CopyRemoved {
        outcome: RemoveOutcome,
        task: TaskView,
    },
    Board {
        board: BoardView,
    },
    Task {
        task: TaskView,
    },
    Message {
        message: MessageView,
    },
    Inbox {
        messages: Vec<MessageView>,
        /// The seat's place on the board, given with the first read of a pane whose harness
        /// could not be handed it at launch.
        #[serde(default)]
        brief: Option<String>,
        /// The task the seat holds, as it stands, given with the first read of a pane that
        /// was not there when the task was read: a harness started again remembers nothing.
        #[serde(default)]
        standing: Option<String>,
        /// How many more messages wait for the seat. A seat is brought one at a time, each
        /// in a turn of its own, and is brought the next when its turn ends. Always 0 for
        /// the person, who reads everything at once.
        #[serde(default)]
        more: u32,
        /// These are the messages the seat was brought earlier in this same turn, given
        /// again because it asked again: an answer that was lost on its way is not a
        /// message lost. Nothing new is among them.
        #[serde(default)]
        again: bool,
    },
    Diff {
        diff: WorktreeDiff,
        /// The name of the work this is the picture of: the git tree a commit of the copy
        /// would hold now. Given with an accept, it is what is merged.
        #[serde(default)]
        shown: String,
    },
    Accept {
        outcome: AcceptOutcome,
        /// What became of the copy after a merge; `None` when nothing was merged.
        copy: Option<RemoveOutcome>,
        task: TaskView,
    },
}

/// `T-<n>` for a task's number.
pub fn task_label(id: i64) -> String {
    format!("T-{id}")
}

/// `m-<n>` for a message's number.
pub fn message_label(id: i64) -> String {
    format!("m-{id}")
}

/// The number in `T-<n>` or `m-<n>` (the letter and dash may be left out).
pub fn parse_label(prefix: char, text: &str) -> Option<i64> {
    let text = text.trim();
    let digits = text
        .strip_prefix(prefix)
        .or_else(|| text.strip_prefix(prefix.to_ascii_lowercase()))
        .or_else(|| text.strip_prefix(prefix.to_ascii_uppercase()))
        .map_or(text, |rest| rest.strip_prefix('-').unwrap_or(rest));
    digits.parse::<i64>().ok().filter(|n| *n > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_read_back_with_or_without_their_letter() {
        assert_eq!(task_label(7), "T-7");
        assert_eq!(parse_label('T', "T-7"), Some(7));
        assert_eq!(parse_label('T', "t-7"), Some(7));
        assert_eq!(parse_label('T', "7"), Some(7));
        assert_eq!(parse_label('m', "m-12"), Some(12));
        assert_eq!(parse_label('T', "T-0"), None);
        assert_eq!(parse_label('T', "T-x"), None);
    }
}
