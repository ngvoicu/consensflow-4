//! A reply from the board as plain text, for a person or an agent to read.

use std::fmt::Write as _;

use cf_engine::text::guidance;
use cf_proto::board::PERSON;
use cf_proto::{
    AcceptOutcome, BoardReply, BoardView, MessageKind, MessageView, ProgramState, RemoveOutcome,
    SeatRole, SeatView, TaskState, TaskView,
};

fn state_word(state: TaskState) -> &'static str {
    match state {
        TaskState::Backlog => "backlog",
        TaskState::Queued => "queued",
        TaskState::Working => "working",
        TaskState::Waiting => "waiting",
        TaskState::Done => "done",
        TaskState::Finished => "finished",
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
    }
}

fn seat_status(seat: &SeatView) -> String {
    let Some(status) = &seat.status else {
        return if seat.running {
            format!("reports nothing; see: cf4 screen {}", seat.name)
        } else if seat.stopped {
            "stopped".to_owned()
        } else {
            "not running".to_owned()
        };
    };
    let mut word = match status.state {
        ProgramState::Idle => "idle",
        ProgramState::Working => "working",
        ProgramState::Done => "idle (turn ended)",
        ProgramState::Blocked => "blocked",
        ProgramState::Error => "error",
    }
    .to_owned();
    if let Some(msg) = status.msg.as_deref().filter(|msg| !msg.is_empty()) {
        let _ = write!(word, ": {msg}");
    }
    word
}

fn task_line(task: &TaskView) -> String {
    format!(
        "{}  {}  {}  {}",
        task.id,
        state_word(task.state),
        task.assignee.as_deref().unwrap_or("nobody"),
        task.title
    )
}

pub fn board(view: &BoardView) -> String {
    let mut out = format!("{} ({})\n", view.project.name, view.project.dir);
    if view.project.paused {
        // Said first: nothing below is started by the board until it is resumed.
        out.push_str("Paused: its seats are not started until it is resumed. Resume it with: cf4 project resume\n");
    }
    out.push_str("Seats\n");
    if view.seats.is_empty() {
        out.push_str("  none yet; add one with: cf4 seat add <name> --harness <harness>\n");
    }
    for seat in &view.seats {
        let role = match seat.role {
            SeatRole::Chief => "chief",
            SeatRole::Worker => "worker",
        };
        let holds = view
            .tasks
            .iter()
            .find(|task| {
                task.assignee.as_deref() == Some(seat.name.as_str())
                    && !matches!(task.state, TaskState::Backlog | TaskState::Finished)
            })
            .map(|task| format!("  holds {}", task.id))
            .unwrap_or_default();
        // A seat changed while its terminal runs: what is reported is that terminal's, and
        // it runs what it was started on.
        let runs_on = match &seat.started_on {
            None => seat.harness.clone(),
            Some(started_on) => {
                let next = match &seat.model {
                    Some(model) => format!("{} ({model})", seat.harness),
                    None => seat.harness.clone(),
                };
                format!("{next}, from its next start; its terminal runs {started_on}")
            }
        };
        let _ = write!(
            out,
            "  {}  {}  {}  {}{}",
            seat.name,
            role,
            runs_on,
            seat_status(seat),
            holds
        );
        if seat.unread > 0 {
            let _ = write!(out, "  {} unread", seat.unread);
        }
        if let Some(why) = &seat.held {
            let _ = write!(out, "  held: {why}");
        }
        if let Some(note) = &seat.note {
            let _ = write!(out, "  note: {note}");
        }
        out.push('\n');
    }
    out.push_str("Tasks\n");
    if view.tasks.is_empty() {
        out.push_str("  none yet\n");
    }
    for task in &view.tasks {
        let _ = writeln!(out, "  {}", task_line(task));
    }
    if view.unread_for_you > 0 {
        let _ = writeln!(out, "For you: {} unread; read with: cf4 inbox", view.unread_for_you);
    }
    out
}

fn message(message: &MessageView) -> String {
    // To the agent that reads it, "you" is the agent: the person is named.
    let to_agent = message.to != PERSON;
    let from = if to_agent && message.from == PERSON {
        "the person"
    } else {
        message.from.as_str()
    };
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
        if let Some(next) = guidance(message.kind, message.task_id.as_deref(), &message.id) {
            let _ = write!(out, "\n{next}\n");
        } else if message.from == PERSON && message.kind == MessageKind::Note {
            let _ = write!(out, "\n{}\n", cf_engine::text::FROM_THE_PERSON);
        }
    } else if message.kind == MessageKind::Question {
        let _ = write!(out, "\nAnswer with: cf4 answer {} \"<your answer>\"\n", message.id);
    }
    out
}

/// The task's branch, when it was still there after its copy had gone and is deleted now.
fn branch_deleted_words(branch: Option<&str>) -> String {
    branch.map_or_else(String::new, |branch| {
        format!(" Its branch {branch}, which holds nothing the project lacks, is deleted.")
    })
}

/// The task's branch, when it is still there after its copy went, and why.
fn branch_left_words(branch_left: Option<&str>) -> String {
    branch_left.map_or_else(String::new, |why| format!(" Its branch is left: {why}."))
}

fn accept(outcome: &AcceptOutcome, copy: Option<&RemoveOutcome>, task: &TaskView) -> String {
    match outcome {
        AcceptOutcome::Merged {
            merged_commit,
            nothing_landed,
            ..
        } => {
            let short: String = merged_commit.chars().take(10).collect();
            // Said as what happened: with nothing to land, no merge was made.
            let mut out = if *nothing_landed {
                format!(
                    "{} is accepted. Its work changes nothing in the project, so no commit was made in the project (it is at {short}).",
                    task.id
                )
            } else {
                format!("{} is merged into the project ({short}).", task.id)
            };
            match copy {
                Some(RemoveOutcome::Kept {
                    explanation,
                    blocking_paths,
                    ..
                }) => {
                    let _ = write!(out, " Its copy was kept: {explanation}");
                    if !blocking_paths.is_empty() {
                        let _ = write!(out, " ({})", blocking_paths.join(", "));
                    }
                }
                Some(RemoveOutcome::Removed { branch_left }) => {
                    out.push_str(" Its copy is removed.");
                    out.push_str(&branch_left_words(branch_left.as_deref()));
                }
                Some(RemoveOutcome::NotThere {
                    branch_deleted,
                    branch_left,
                }) => {
                    out.push_str(" Its copy was no longer there.");
                    out.push_str(&branch_deleted_words(branch_deleted.as_deref()));
                    out.push_str(&branch_left_words(branch_left.as_deref()));
                }
                None => out.push_str(" Its copy is removed."),
            }
            out.push('\n');
            out
        }
        AcceptOutcome::Conflict {
            conflicting_paths, ..
        } => format!(
            "{id} was not merged: it conflicts with the project in {paths}. Nothing in the \
             project was changed. \
             Send it back with: cf4 task rework {id} \"<what to change>\"\n",
            id = task.id,
            paths = conflicting_paths.join(", ")
        ),
        AcceptOutcome::BlockedByMainFiles { message, .. }
        | AcceptOutcome::CarriedPathsCommitted { message, .. } => {
            format!(
                "{} was not merged: {message}. Nothing in the project was changed.\n",
                task.id
            )
        }
        AcceptOutcome::HeadMoved { .. } => format!(
            "{} was not merged: the project changed while it was being merged. Nothing in the \
             project was changed; try again.\n",
            task.id
        ),
    }
}

/// A terminal's screen as text: everything the pane's program wrote is replayed into a
/// terminal of the pane's size, and what is on it at the end is read off.
pub fn screen(rows: u16, cols: u16, written: &[u8]) -> String {
    let mut terminal = vt100::Parser::new(rows.max(1), cols.max(1), 0);
    terminal.process(written);
    let mut shown = terminal.screen().contents();
    while shown.ends_with('\n') {
        shown.pop();
    }
    shown.push('\n');
    shown
}

/// How much of a work's name is written out: enough to name it, short enough to copy.
const SHOWN_NAME_SHORT: usize = 12;

pub fn reply(reply: &BoardReply) -> String {
    match reply {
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
            format!("Project {} ({}) is at {}\n", project.name, project.slug, project.dir)
        }
        BoardReply::ProjectRenamed { project, was } if *was == project.name => {
            format!("{} keeps its name.\n", project.name)
        }
        BoardReply::ProjectRenamed { project, was } => format!(
            "{was} is now {}. Its short name for cf4 stays {}.\n",
            project.name, project.slug
        ),
        BoardReply::ProjectDescribed { project } => match &project.description {
            Some(_) => format!("The description of {} is saved.\n", project.name),
            None => format!("{} has no description.\n", project.name),
        },
        BoardReply::ProjectStarted {
            project,
            chief_failed: None,
        } => format!("Project {} ({}) is started at {}\n", project.name, project.slug, project.dir),
        BoardReply::ProjectStarted {
            project,
            chief_failed: Some(why),
        } => format!(
            "Project {} ({}) is added at {}, and its Chief could not be started: {why}\n",
            project.name, project.slug, project.dir
        ),
        BoardReply::ProjectResumed {
            project,
            started,
            not_started,
        } => {
            let mut out = match started.as_slice() {
                [] => format!("{} is resumed. No seat had anything to be started for.\n", project.name),
                seats => format!("{} is resumed. Started: {}.\n", project.name, seats.join(", ")),
            };
            for seat in not_started {
                let _ = writeln!(out, "{} was not started: {}", seat.seat, seat.why);
            }
            out
        }
        BoardReply::ProjectClosed {
            project,
            ended,
            all_ended,
        } => {
            let mut out = match ended.as_slice() {
                [] => format!("{} is closed. No terminal was running.", project.name),
                seats => format!("{} is closed. Its terminals are ended: {}.", project.name, seats.join(", ")),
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
        BoardReply::Seat { seat } => format!("Seat {} ({}) is on the board.\n", seat.name, seat.harness),
        BoardReply::SeatChanged { seat } => {
            let on = match &seat.model {
                Some(model) => format!("{} ({model})", seat.harness),
                None => seat.harness.clone(),
            };
            let still = if seat.running {
                " The terminal it has now goes on as it was started."
            } else {
                ""
            };
            format!("{} runs on {on} from its next start.{still}\n", seat.name)
        }
        BoardReply::SeatStopped {
            seat,
            all_ended: true,
        } => format!(
            "{name} is stopped: its terminal is ended, and it is not started again until you \
             run: cf4 seat start {name}\n",
            name = seat.name
        ),
        BoardReply::SeatStopped { seat, .. } => format!(
            "{name} is stopped, and is not started again until you run: cf4 seat start {name}\n\
             Not everything its terminal started is seen to be gone: something could not be \
             ended, or the board could not tell.\n",
            name = seat.name
        ),
        BoardReply::CopyRemoved { outcome, task } => match outcome {
            RemoveOutcome::Removed { branch_left } => format!(
                "{}'s copy is removed.{}\n",
                task.id,
                branch_left_words(branch_left.as_deref())
            ),
            RemoveOutcome::NotThere {
                branch_deleted,
                branch_left,
            } => format!(
                "{}'s copy is no longer there: nothing is at its folder and git has no \
                 checkout at it. The board no longer lists it.{}{}\n",
                task.id,
                branch_deleted_words(branch_deleted.as_deref()),
                branch_left_words(branch_left.as_deref())
            ),
            RemoveOutcome::Kept {
                explanation,
                blocking_paths,
                anyway_removes,
            } => {
                let mut out = format!("{}'s copy is kept: {explanation}", task.id);
                if !blocking_paths.is_empty() {
                    let _ = write!(out, " ({})", blocking_paths.join(", "));
                }
                out.push_str(".\n");
                // Said only where the person's word would remove it: never for a program
                // working in it, and never in answer to that word itself.
                if *anyway_removes {
                    let _ = writeln!(
                        out,
                        "To remove it all the same, with what it holds: cf4 copy remove {} --anyway",
                        task.id
                    );
                }
                out
            }
        },
        BoardReply::SeatStarted {
            seat,
            failed: Some(why),
        } => format!("{} could not be started: {why}\n", seat.name),
        BoardReply::SeatStarted { seat, .. } if seat.running => {
            format!("{} is started.\n", seat.name)
        }
        // Not up, and not for a start that failed: a worker that holds no task, which has
        // nowhere to be started. Nothing it is written brings its terminal up; a task does.
        BoardReply::SeatStarted { seat, .. } => format!(
            "{} is not stopped. It holds no task: its terminal comes up when it is given one.\n",
            seat.name
        ),
        BoardReply::Board { board: view } => board(view),
        BoardReply::Task { task } => {
            let mut out = task_line(task);
            out.push('\n');
            if !task.brief.is_empty() {
                let _ = writeln!(out, "{}", task.brief);
            }
            if let Some(result) = &task.result {
                let _ = writeln!(out, "Result: {result}");
            }
            if let Some(copy) = &task.copy {
                let _ = writeln!(out, "Copy: {} (branch {})", copy.path, copy.branch);
            }
            out
        }
        BoardReply::Message { message } => format!("{} is sent to {}.\n", message.id, message.to),
        BoardReply::Inbox {
            messages,
            brief,
            standing,
            more,
            again,
        } => {
            // A seat is brought one message a turn: what waits is said, so that it ends
            // its turn to be brought the next, and does not read on for it.
            let waits = match more {
                0 => String::new(),
                1 => "1 more waits for you: end your turn, and you are brought it.\n".to_owned(),
                more => format!("{more} more wait for you: end your turn, and you are brought the next.\n"),
            };
            // Given again because it was asked for again in the same turn: said, so that
            // it is not taken for a new message and done twice.
            let same = if *again {
                "You were brought this earlier in this turn; it is given again, and nothing \
                 new is with it.\n"
            } else {
                ""
            };
            let read = match (messages.is_empty(), *more, *again) {
                (true, 0, _) => "Nothing new.\n".to_owned(),
                (true, _, _) => format!("Nothing more for this turn. {waits}"),
                (false, 0, false) => messages.iter().map(message).collect::<Vec<_>>().join("\n---\n"),
                (false, _, _) => {
                    let read = messages.iter().map(message).collect::<Vec<_>>().join("\n---\n");
                    format!("{}\n---\n{same}{waits}", read.trim_end())
                }
            };
            // The seat's place on the board, then the task it holds, before what is new.
            let mut out = String::new();
            for first in [brief, standing].into_iter().flatten() {
                let _ = write!(out, "{}\n---\n", first.trim_end());
            }
            out + &read
        }
        BoardReply::Diff { diff, shown } => {
            let mut out = if diff.withheld {
                // Not drawn, which is another thing than nothing being changed.
                format!("{}'s changes are not shown.\n", diff.task_id)
            } else if diff.files.is_empty() {
                // What is known is what an accept would do, and that is said. Not that the
                // copy holds no change: a lent file may have changed there (a note says
                // so), and a change the project already has, or that its own merge
                // settings do not take, changes nothing either.
                format!("{} would change nothing in the project.\n", diff.task_id)
            } else {
                let mut out = format!("{} changed {} file(s):\n", diff.task_id, diff.files.len());
                for file in &diff.files {
                    let _ = writeln!(out, "  {:?}  {}", file.kind, file.path);
                }
                out
            };
            // What the patch does not show, said before it.
            for note in &diff.notes {
                let _ = writeln!(out, "Note: {note}");
            }
            if !diff.files.is_empty() {
                let _ = write!(out, "\n{}", diff.patch);
            }
            // The work as it was shown here has a name: accepted by it, it is what is
            // merged, whatever is written into the copy afterwards. It stands last, where
            // whoever read the changes has it at hand.
            let name: String = shown.chars().take(SHOWN_NAME_SHORT).collect();
            if !diff.conflicts.is_empty() {
                // It cannot be merged as it is: no command to merge it is offered.
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                let _ = writeln!(
                    out,
                    "\nIt cannot be merged as it is. Send it back with: cf4 task rework {} \"<what to change>\"",
                    diff.task_id
                );
            } else if !name.is_empty() {
                if !out.ends_with('\n') {
                    out.push('\n');
                }
                let _ = writeln!(
                    out,
                    "\nTo merge it as it is shown here, and nothing written after: cf4 task accept {} --shown {name}",
                    diff.task_id
                );
            }
            out
        }
        BoardReply::Accept {
            outcome,
            copy,
            task,
        } => accept(outcome, copy.as_ref(), task),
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
            to: to.to_owned(),
            task_id: task.map(str::to_owned),
            kind,
            body: "T-1: Say hi".to_owned(),
            reply_to: None,
            created_at_ms: 1,
        }
    }

    #[test]
    fn a_screen_is_what_the_terminal_shows_at_the_end_not_everything_ever_written() {
        // Text, then the cursor moved home and the first line cleared and written again.
        let written = b"old first line\r\nsecond line\x1b[H\x1b[2Knew first line";
        assert_eq!(screen(5, 40, written), "new first line\nsecond line\n");
        assert_eq!(screen(5, 40, b""), "\n");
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
        assert!(result.contains("cf4 task diff T-1"), "{result}");
        assert!(result.contains("cf4 task accept T-1"), "{result}");

        let question = reply(&BoardReply::Inbox {
            messages: vec![note(MessageKind::Question, PERSON, None)],
            brief: None,
            standing: None,
            more: 0,
            again: false,
        });
        assert!(question.contains("cf4 answer m-4"), "{question}");
        let nothing = BoardReply::Inbox {
            messages: Vec::new(),
            brief: None,
            standing: None,
            more: 0,
            again: false,
        };
        assert_eq!(reply(&nothing), "Nothing new.\n");

        // A harness that could not be handed the seat's place at launch reads it first.
        let first = reply(&BoardReply::Inbox {
            messages: vec![note(MessageKind::Task, "w1", Some("T-1"))],
            brief: Some("You are a worker.\n".to_owned()),
            standing: None,
            more: 0,
            again: false,
        });
        assert!(first.starts_with("You are a worker.\n---\nm-4 · task from chief"), "{first}");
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
        assert!(text.starts_with("m-4 · note from the person\nPlease add a hello file.\n"), "{text}");
        assert!(text.contains("The person you work for wrote this to you. Do what it asks"), "{text}");
        assert!(text.contains("cf4 say you"), "{text}");

        // The person reading their own board is still "you".
        asked.from = "chief".to_owned();
        asked.to = PERSON.to_owned();
        let own = reply(&BoardReply::Inbox {
            messages: vec![asked],
            brief: None,
            standing: None,
            more: 0,
            again: false,
        });
        assert!(own.starts_with("m-4 · note from chief\n"), "{own}");
        assert!(!own.contains("The person you work for"), "{own}");
    }

    #[test]
    fn what_became_of_a_stop_a_start_and_a_copy_is_said_as_it_was() {
        let seat = |running: bool| SeatView {
            stopped: false,
            note: None,
            started_on: None,
            name: "w1".to_owned(),
            role: SeatRole::Worker,
            harness: "pi".to_owned(),
            model: None,
            args: Vec::new(),
            pane_id: None,
            running,
            status: None,
            unread: 0,
            held: None,
        };
        // A stop that could not end everything does not say the terminal is ended.
        let stopped = |all_ended| reply(&BoardReply::SeatStopped { seat: seat(false), all_ended });
        assert!(stopped(true).contains("its terminal is ended"));
        assert!(!stopped(false).contains("its terminal is ended"), "{}", stopped(false));
        assert!(stopped(false).contains("Not everything its terminal started is seen to be gone"));

        // A start that failed is not "started".
        let started = |running, failed: Option<&str>| {
            reply(&BoardReply::SeatStarted {
                seat: seat(running),
                failed: failed.map(str::to_owned),
            })
        };
        assert_eq!(started(true, None), "w1 is started.\n");
        assert_eq!(started(false, Some("no such folder")), "w1 could not be started: no such folder\n");
        assert!(started(false, None).contains("It holds no task: its terminal comes up when it is given one"));

        // A copy: removed, with its branch left; not there; kept, with the way on only where
        // the person's word would remove it.
        let task = TaskView {
            id: "T-1".to_owned(),
            title: "Say hi".to_owned(),
            brief: String::new(),
            state: TaskState::Finished,
            assignee: None,
            result: None,
            copy: None,
        };
        let removal = |outcome| reply(&BoardReply::CopyRemoved { outcome, task: task.clone() });
        assert_eq!(removal(RemoveOutcome::Removed { branch_left: None }), "T-1's copy is removed.\n");
        assert_eq!(
            removal(RemoveOutcome::Removed {
                branch_left: Some("cf4/T-1 holds commits".to_owned())
            }),
            "T-1's copy is removed. Its branch is left: cf4/T-1 holds commits.\n"
        );
        let gone = removal(RemoveOutcome::NotThere {
            branch_deleted: Some("cf4/T-1".to_owned()),
            branch_left: None,
        });
        assert!(gone.contains("no longer there") && !gone.contains("is removed"), "{gone}");
        // What was done is said: the branch that was still there is deleted.
        assert!(!gone.to_lowercase().contains("nothing was removed"), "{gone}");
        assert!(gone.contains("Its branch cf4/T-1, which holds nothing the project lacks, is deleted."), "{gone}");
        let kept = |anyway_removes| {
            removal(RemoveOutcome::Kept {
                explanation: "it holds a file".to_owned(),
                blocking_paths: vec!["a.tmp".to_owned()],
                anyway_removes,
            })
        };
        assert!(kept(true).contains("cf4 copy remove T-1 --anyway"));
        assert!(!kept(false).contains("--anyway"), "{}", kept(false));
        assert!(kept(false).contains("T-1's copy is kept: it holds a file (a.tmp)."));
    }

    #[test]
    fn the_board_shows_each_seats_status_what_it_holds_and_why_it_is_held() {
        let seat = |name: &str, role, held: Option<&str>| SeatView {
            stopped: false,
            note: None,
            started_on: None,
            name: name.to_owned(),
            role,
            harness: "pi".to_owned(),
            model: None,
            args: Vec::new(),
            pane_id: None,
            running: false,
            status: None,
            unread: u32::from(held.is_some()),
            held: held.map(str::to_owned),
        };
        let text = board(&BoardView {
            project: ProjectView {
                slug: "demo".to_owned(),
                name: "Demo".to_owned(),
                dir: "/work/demo".to_owned(),
                description: None,
                paused: false,
            },
            seats: vec![
                seat("chief", SeatRole::Chief, None),
                seat("w1", SeatRole::Worker, Some("you have unsent text in its terminal")),
            ],
            tasks: vec![TaskView {
                id: "T-1".to_owned(),
                title: "Say hi".to_owned(),
                brief: String::new(),
                state: TaskState::Queued,
                assignee: Some("w1".to_owned()),
                result: None,
                copy: None,
            }],
            unread_for_you: 2,
            change: 0,
        });
        assert!(text.contains("  chief  chief  pi  not running\n"), "{text}");
        assert!(
            text.contains("  w1  worker  pi  not running  holds T-1  1 unread  held: you have unsent text in its terminal\n"),
            "{text}"
        );
        assert!(text.contains("  T-1  queued  w1  Say hi\n"), "{text}");
        assert!(text.contains("For you: 2 unread"), "{text}");
    }
}
