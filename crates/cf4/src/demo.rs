//! The demos' verdict: whether the feature landed, as the board and the project's folder show
//! it. It only reads: nothing on the board is changed, and nothing written to the person is
//! marked read (`cf4 messages`).

use cf_proto::{BoardView, MemberRole, MessageKind, MessageView, TaskState};

/// Whether a file's bytes are the word, with one line end after it or none. Nothing else
/// passes: not a byte more, not a byte other. "h", a NUL and "i" is not "hi".
pub fn holds_exactly(bytes: &[u8], word: &str) -> bool {
    let word = word.as_bytes();
    bytes == word || bytes.strip_suffix(b"\n") == Some(word)
}

/// Bytes as a person can read them: printable ASCII as it is, a line end as `\n`, and
/// everything else as `\xNN`. At most 80 bytes are shown.
pub fn shown(bytes: &[u8]) -> String {
    let mut out = String::new();
    for &byte in bytes.iter().take(80) {
        match byte {
            b'\n' => out.push_str("\\n"),
            b'\\' => out.push_str("\\\\"),
            0x20..=0x7e => out.push(char::from(byte)),
            other => out.push_str(&format!("\\x{other:02x}")),
        }
    }
    if bytes.len() > 80 {
        out.push('…');
    }
    out
}

/// What one look found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Everything holds: what to say.
    Passed(String),
    /// Something can no longer come right: why.
    Failed(String),
    /// Not yet: what is still awaited.
    Waiting(String),
}

/// What the demo asked for: `task` finished, `file` in the project's folder holding exactly
/// `word`, and the Chief writing to the person after the task was accepted.
#[derive(Debug, Clone, Copy)]
pub struct Asked<'a> {
    pub task: &'a str,
    pub file: &'a str,
    pub word: &'a str,
}

/// One look at the board, at what was written to the person, and at the file's bytes
/// (`None` when there is no such file).
///
/// The Chief's result is a message to the person **from the project's Chief**, about this
/// task or about none, that is not a question, and that was written **at or after the moment
/// the task was accepted**. A line the Chief wrote earlier ("the worker is starting") is not
/// its result, read or not.
pub fn look(asked: Asked<'_>, board: &BoardView, for_you: &[MessageView], file: Option<&[u8]>) -> Verdict {
    let Asked { task, file: name, word } = asked;
    let Some(the_task) = board.tasks.iter().find(|t| t.id == task) else {
        return Verdict::Waiting(format!("{task} is not on the board"));
    };
    if the_task.state != TaskState::Finished {
        let state = serde_json::to_string(&the_task.state).unwrap_or_default();
        return Verdict::Waiting(format!("{task} is {}", state.trim_matches('"')));
    }
    let Some(bytes) = file else {
        return Verdict::Failed(format!("{task} was accepted, but there is no {name} in the project's folder."));
    };
    if !holds_exactly(bytes, word) {
        return Verdict::Failed(format!(
            "{task} was accepted, but {name} holds \"{}\" and not \"{word}\".",
            shown(bytes)
        ));
    }
    let Some(chief) = board.members.iter().find(|m| m.role == MemberRole::Chief) else {
        return Verdict::Failed("the project has no Chief to write to you".to_owned());
    };
    let result = for_you.iter().find(|m| {
        m.from == chief.name
            && m.kind != MessageKind::Question
            && m.task_id.as_deref().is_none_or(|about| about == task)
            && m.created_at_ms >= the_task.changed_at_ms
    });
    match result {
        Some(said) => Verdict::Passed(format!(
            "{task} is finished, {name} holds {word}, and the Chief wrote to you after accepting it ({}): {}",
            said.id,
            said.body.lines().next().unwrap_or_default()
        )),
        None => Verdict::Waiting(format!(
            "{task} is finished, but the Chief has not written to you since it was accepted"
        )),
    }
}

/// The lead's half of the one-lead demo: the feature `lead` holds is reported finished
/// while the project's Chief is stopped, and exactly one message waits for the Chief, which
/// can only be the feature's result (the board queues it in the same change as the finish).
/// Passed names the feature (`T-<n>`).
pub fn lead_finished(board: &BoardView, lead: &str) -> Verdict {
    let Some(chief) = board.members.iter().find(|m| m.role == MemberRole::Chief) else {
        return Verdict::Failed("the project has no Chief".to_owned());
    };
    if !chief.stopped {
        return Verdict::Failed("the Chief is not stopped: the lead was to finish while the Chief was away".to_owned());
    }
    let feature = board.tasks.iter().find(|t| {
        t.assignee.as_deref() == Some(lead) && matches!(t.state, TaskState::Done | TaskState::Finished)
    });
    let Some(feature) = feature else {
        let held = board.tasks.iter().find(|t| t.assignee.as_deref() == Some(lead));
        return Verdict::Waiting(match held {
            Some(t) => format!("{lead} holds {}, which is {}", t.id, serde_json::to_string(&t.state).unwrap_or_default().trim_matches('"')),
            None => format!("{lead} has opened no feature yet"),
        });
    };
    match chief.unread {
        1 => Verdict::Passed(feature.id.clone()),
        0 => Verdict::Failed(format!("{} is finished, and nothing waits for the Chief", feature.id)),
        more => Verdict::Failed(format!(
            "{} is finished, and {more} messages wait for the Chief, where its one result was to",
            feature.id
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cf_proto::{MemberView, ProjectView, TaskView};

    #[test]
    fn a_file_holds_the_word_with_one_line_end_or_none_and_nothing_else() {
        assert!(holds_exactly(b"hi", "hi"));
        assert!(holds_exactly(b"hi\n", "hi"));
        for wrong in [&b"h\0i"[..], b"hi\n\n", b"hi\r\n", b" hi", b"hello", b"", b"h\0i\n"] {
            assert!(!holds_exactly(wrong, "hi"), "{}", shown(wrong));
        }
        assert_eq!(shown(b"h\0i\n"), "h\\x00i\\n");
    }

    fn member(name: &str, role: MemberRole) -> MemberView {
        MemberView {
            name: name.to_owned(),
            role,
            harness: "scripted".to_owned(),
            model: None,
            args: Vec::new(),
            pane_id: None,
            running: false,
            status: None,
            unread: 0,
            held: None,
            stopped: false,
            started_on: None,
            note: None,
        }
    }

    fn board(state: TaskState, changed_at_ms: u64) -> BoardView {
        BoardView {
            project: ProjectView {
                slug: "demo".to_owned(),
                name: "demo".to_owned(),
                dir: "/demo".to_owned(),
                description: None,
                paused: false,
            },
            members: vec![member("boss", MemberRole::Chief), member("w1", MemberRole::Worker)],
            tasks: vec![TaskView {
                id: "T-1".to_owned(),
                title: "Say hi".to_owned(),
                brief: String::new(),
                state,
                assignee: Some("w1".to_owned()),
                result: Some("hello.txt holds hi".to_owned()),
                changed_at_ms,
            }],
            unread_for_you: 1,
            change: 1,
        }
    }

    fn said(id: &str, from: &str, kind: MessageKind, task: Option<&str>, at: u64) -> MessageView {
        MessageView {
            id: id.to_owned(),
            from: from.to_owned(),
            to: "you".to_owned(),
            task_id: task.map(str::to_owned),
            kind,
            body: "T-1 is in; I read hello.txt myself.".to_owned(),
            reply_to: None,
            created_at_ms: at,
        }
    }

    const ASKED: Asked<'static> = Asked { task: "T-1", file: "hello.txt", word: "hi" };

    #[test]
    fn only_the_chiefs_own_line_after_the_accept_is_its_result() {
        let finished = board(TaskState::Finished, 1_000);
        // Before the accept: "the worker is starting". Not the result, read or not.
        let early = said("m-2", "boss", MessageKind::Note, None, 999);
        assert!(matches!(look(ASKED, &finished, std::slice::from_ref(&early), Some(b"hi\n")), Verdict::Waiting(_)));
        // From somebody else, about another task, or a question: not the Chief's result.
        for other in [
            said("m-5", "w1", MessageKind::Note, None, 1_200),
            said("m-6", "boss", MessageKind::Note, Some("T-2"), 1_200),
            said("m-7", "boss", MessageKind::Question, None, 1_200),
        ] {
            assert!(matches!(look(ASKED, &finished, &[early.clone(), other], Some(b"hi")), Verdict::Waiting(_)));
        }
        // The Chief's line at or after the accept is.
        let after = said("m-8", "boss", MessageKind::Note, None, 1_000);
        let verdict = look(ASKED, &finished, &[early, after], Some(b"hi"));
        assert!(matches!(&verdict, Verdict::Passed(why) if why.contains("(m-8)")), "{verdict:?}");
    }

    #[test]
    fn an_accepted_task_with_the_wrong_bytes_or_no_file_fails_at_once() {
        let finished = board(TaskState::Finished, 1_000);
        let after = said("m-8", "boss", MessageKind::Note, None, 1_100);
        assert_eq!(
            look(ASKED, &finished, std::slice::from_ref(&after), Some(b"h\0i")),
            Verdict::Failed("T-1 was accepted, but hello.txt holds \"h\\x00i\" and not \"hi\".".to_owned())
        );
        assert!(matches!(look(ASKED, &finished, &[after], None), Verdict::Failed(why) if why.contains("there is no hello.txt")));
        // A task not finished yet is waited for, whatever the file holds.
        assert!(matches!(look(ASKED, &board(TaskState::Done, 900), &[], Some(b"x")), Verdict::Waiting(why) if why == "T-1 is done"));
    }
}
