//! The demos' verdict: whether the feature landed, as the board and the project's folder show
//! it. It only reads: nothing on the board is changed, and nothing written to the person is
//! marked read (`cf4 messages`).

use cf_proto::{BoardView, MemberRole, MessageKind, MessageView, TaskState, TaskView};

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
        None => {
            Verdict::Waiting(format!("{task} is finished, but the Chief has not written to you since it was accepted"))
        }
    }
}

fn state_of(task: &TaskView) -> String {
    serde_json::to_string(&task.state).unwrap_or_default().trim_matches('"').to_owned()
}

/// The first half of the Lead demo, while the Chief is away (stopped): `lead` has finished a
/// feature and has its next in hand, and the one message for the Chief is the finished
/// feature's result. Passed names the two features: `T-<a> T-<b>`.
pub fn lead_away(board: &BoardView, log: &[MessageView], lead: &str) -> Verdict {
    let Some(chief) = board.members.iter().find(|m| m.role == MemberRole::Chief) else {
        return Verdict::Failed("the project has no Chief".to_owned());
    };
    if !chief.stopped {
        return Verdict::Failed("the Chief is not stopped: the lead was to finish while the Chief was away".to_owned());
    }
    let held: Vec<&TaskView> = board.tasks.iter().filter(|t| t.assignee.as_deref() == Some(lead)).collect();
    let finished: Vec<&TaskView> = held.iter().copied().filter(|t| t.state == TaskState::Finished).collect();
    let in_hand =
        held.iter().copied().find(|t| matches!(t.state, TaskState::Queued | TaskState::Working | TaskState::Waiting));
    let (a, b) = match (finished.as_slice(), in_hand) {
        ([], Some(t)) => return Verdict::Waiting(format!("{lead} holds {}, which is {}", t.id, state_of(t))),
        ([], None) => return Verdict::Waiting(format!("{lead} has opened no feature yet")),
        ([a], None) => {
            return Verdict::Waiting(format!("{lead} finished {} and has not started its next feature yet", a.id))
        }
        ([a], Some(b)) => (*a, b),
        (more, _) => {
            let names: Vec<&str> = more.iter().map(|t| t.id.as_str()).collect();
            return Verdict::Failed(format!(
                "{lead} finished {} before the Chief was back: the defect could not reach it while the next was under way",
                names.join(" and ")
            ));
        }
    };
    let for_chief: Vec<&MessageView> = log.iter().filter(|m| m.to == chief.name).collect();
    match for_chief.as_slice() {
        [one] if one.kind == MessageKind::Result && one.task_id.as_deref() == Some(a.id.as_str()) => {
            Verdict::Passed(format!("{} {}", a.id, b.id))
        }
        [] => Verdict::Failed(format!("{} is finished, and nothing was brought for the Chief", a.id)),
        more => Verdict::Failed(format!(
            "{} is finished, and {} messages wait for the Chief, where its one result was to: {}",
            a.id,
            more.len(),
            more.iter()
                .map(|m| format!("{} {:?} about {}", m.id, m.kind, m.task_id.as_deref().unwrap_or("nothing")))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

/// The Lead demo as a whole, after the Chief was brought back: `a` was finished while the
/// Chief was away and is brought to it once; the Chief sends a defect of `a` back to `lead`
/// while `b` is under way (before `b`'s result); `lead` finishes `a` again, which brings one
/// new result; the Chief checks both, and each file holds exactly its word. Nothing was
/// relayed: the person wrote at most the lead's brief.
pub fn lead_demo(
    lead: &str,
    a: Asked<'_>,
    b: Asked<'_>,
    board: &BoardView,
    log: &[MessageView],
    files: (Option<&[u8]>, Option<&[u8]>),
) -> Verdict {
    let Some(chief) = board.members.iter().find(|m| m.role == MemberRole::Chief) else {
        return Verdict::Failed("the project has no Chief".to_owned());
    };
    let from_you: Vec<&MessageView> = log.iter().filter(|m| m.from == cf_proto::board::PERSON).collect();
    if from_you.len() > 2 || from_you.iter().any(|m| m.to != lead) {
        return Verdict::Failed(format!(
            "you wrote {} message(s) on the board ({}); the demo has you write at most the two feature briefs",
            from_you.len(),
            from_you.iter().map(|m| format!("{} to {}", m.id, m.to)).collect::<Vec<_>>().join(", ")
        ));
    }
    let (Some(task_a), Some(task_b)) =
        (board.tasks.iter().find(|t| t.id == a.task), board.tasks.iter().find(|t| t.id == b.task))
    else {
        return Verdict::Failed(format!("{} or {} is not on the board", a.task, b.task));
    };
    // A check is of what is in the folder: one of the wrong bytes can never come right.
    for (asked, task, file) in [(a, task_a, files.0), (b, task_b, files.1)] {
        if task.state == TaskState::Checked && !file.is_some_and(|bytes| holds_exactly(bytes, asked.word)) {
            return Verdict::Failed(format!(
                "the Chief recorded {} as checked, but {} {}",
                asked.task,
                asked.file,
                match file {
                    Some(bytes) => format!("holds \"{}\" and not \"{}\"", shown(bytes), asked.word),
                    None => "is not in the project's folder".to_owned(),
                }
            ));
        }
    }
    let results = |task: &str| -> Vec<&MessageView> {
        log.iter()
            .filter(|m| m.to == chief.name && m.kind == MessageKind::Result && m.task_id.as_deref() == Some(task))
            .collect()
    };
    let defects = |task: &str| -> Vec<&MessageView> {
        log.iter()
            .filter(|m| {
                m.from == chief.name
                    && m.to == lead
                    && m.kind == MessageKind::Task
                    && m.task_id.as_deref() == Some(task)
            })
            .collect()
    };
    let (a_results, a_defects, b_results, b_defects) =
        (results(a.task), defects(a.task), results(b.task), defects(b.task));
    // One result for each finish: each defect after a result, and one result after each.
    for (task, results, defects) in [(a.task, &a_results, &a_defects), (b.task, &b_results, &b_defects)] {
        if results.len() > defects.len() + 1 {
            return Verdict::Failed(format!(
                "{} results of {task} reached the Chief for {} finishes",
                results.len(),
                defects.len() + 1
            ));
        }
    }
    let Some(defect) = a_defects.first() else {
        return match task_a.state {
            TaskState::Checked => Verdict::Failed(format!(
                "the Chief checked {} and sent no defect back, with {} changed since {lead} finished it",
                a.task, a.file
            )),
            _ => Verdict::Waiting(format!("the Chief has not sent a defect of {} back to {lead}", a.task)),
        };
    };
    if a_results.iter().filter(|m| m.created_at_ms <= defect.created_at_ms).count() != 1 {
        return Verdict::Failed(format!("{} was not brought to the Chief exactly once before its defect", a.task));
    }
    if let Some(early) = b_results.first().filter(|m| m.created_at_ms <= defect.created_at_ms) {
        return Verdict::Failed(format!(
            "{lead} finished {} ({}) before the defect of {} reached it ({}): it was not under way",
            b.task, early.id, a.task, defect.id
        ));
    }
    for (asked, task, results, defects) in [(a, task_a, &a_results, &a_defects), (b, task_b, &b_results, &b_defects)] {
        if results.len() != defects.len() + 1 {
            return Verdict::Waiting(format!("{lead} has not finished {} again since its defect", asked.task));
        }
        if task.state != TaskState::Checked {
            return Verdict::Waiting(format!("{} is {}; the Chief has not checked it", asked.task, state_of(task)));
        }
    }
    let what = |task: &TaskView| task.checked.as_ref().map_or_else(String::new, |c| c.what.clone());
    Verdict::Passed(format!(
        "{lead} finished {a} while the Chief was away, and it was brought to the Chief once ({first}). The Chief sent its defect back ({defect}) \
         while {b} was under way. {lead} finished {a} again ({again}), and the Chief checked it: \"{a_what}\". {b} was finished ({b_first}) \
         and checked: \"{b_what}\". {} holds {}; {} holds {}. You wrote {} message(s), and clicked nothing.",
        a.file,
        a.word,
        b.file,
        b.word,
        from_you.len(),
        a = a.task,
        b = b.task,
        first = a_results[0].id,
        defect = defect.id,
        again = a_results.last().map_or("", |m| m.id.as_str()),
        a_what = what(task_a),
        b_first = b_results[0].id,
        b_what = what(task_b),
    ))
}

/// The one-lead project with no Chief, as the person makes it in the window: `lead` has
/// finished a feature whose file holds exactly the word; its one result came to the person
/// (and no other result about it); with its own hands on it gave no worker a task, and with
/// it off it gave at least one. Passed names the feature.
pub fn lead_alone(
    lead: &str,
    asked: Asked<'_>,
    own_hands: bool,
    board: &BoardView,
    log: &[MessageView],
    file: Option<&[u8]>,
) -> Verdict {
    if board.members.iter().any(|m| m.role == MemberRole::Chief) {
        return Verdict::Failed("the project has a Chief: this is the one with a lead and no Chief".to_owned());
    }
    let Some(feature) = board
        .tasks
        .iter()
        .find(|t| t.assignee.as_deref() == Some(lead) && matches!(t.state, TaskState::Finished | TaskState::Checked))
    else {
        let held = board.tasks.iter().find(|t| t.assignee.as_deref() == Some(lead));
        return Verdict::Waiting(match held {
            Some(t) => format!("{lead} holds {}, which is {}", t.id, state_of(t)),
            None => format!("{lead} has opened no feature yet"),
        });
    };
    let Some(bytes) = file else {
        return Verdict::Failed(format!(
            "{} is finished, but there is no {} in the project's folder",
            feature.id, asked.file
        ));
    };
    if !holds_exactly(bytes, asked.word) {
        return Verdict::Failed(format!(
            "{} is finished, but {} holds \"{}\" and not \"{}\"",
            feature.id,
            asked.file,
            shown(bytes),
            asked.word
        ));
    }
    let results: Vec<&MessageView> = log
        .iter()
        .filter(|m| m.kind == MessageKind::Result && m.task_id.as_deref() == Some(feature.id.as_str()))
        .collect();
    let Some(result) = results.iter().find(|m| m.to == cf_proto::board::PERSON) else {
        return Verdict::Failed(format!("{} is finished, and its result did not come to you", feature.id));
    };
    if results.len() != 1 {
        return Verdict::Failed(format!(
            "{} results of {} were written, where one was to come to you",
            results.len(),
            feature.id
        ));
    }
    let given: Vec<&MessageView> =
        log.iter().filter(|m| m.kind == MessageKind::Task && m.from == lead && m.to != lead).collect();
    match (own_hands, given.as_slice()) {
        (true, []) | (false, [_, ..]) => Verdict::Passed(format!(
            "{lead} finished {} with no Chief, {}; its one result came to you ({}): {}; {} holds {}",
            feature.id,
            if own_hands {
                "with its own hands: no task given to a worker".to_owned()
            } else {
                format!("having given {} task(s) to workers", given.len())
            },
            result.id,
            result.body.lines().next().unwrap_or_default(),
            asked.file,
            asked.word
        )),
        (true, [first, ..]) => Verdict::Failed(format!(
            "{lead}'s own hands is on, and it gave a worker a task ({} to {})",
            first.id, first.to
        )),
        (false, []) => Verdict::Failed(format!("{lead}'s own hands is off, and it gave no worker a task")),
    }
}

/// Leads sharing workers, with no Chief: each lead (`leads`: its name and what it was asked)
/// gave work to a worker, a worker asked it a question about that work and the question came
/// to it (and no question to a lead other than the one that gave the task), it finished its
/// feature with the file's bytes right, and its one result came to the person.
pub fn leads_sharing(
    leads: &[(&str, Asked<'_>)],
    board: &BoardView,
    log: &[MessageView],
    files: &[Option<Vec<u8>>],
) -> Verdict {
    // Who gave each task: the writer of the message that gave it.
    let giver = |task: &str| {
        log.iter().find(|m| m.kind == MessageKind::Task && m.task_id.as_deref() == Some(task)).map(|m| m.from.as_str())
    };
    for question in log.iter().filter(|m| m.kind == MessageKind::Question) {
        let Some(task) = question.task_id.as_deref() else { continue };
        if let Some(gave) = giver(task).filter(|gave| leads.iter().any(|(lead, _)| lead == gave)) {
            if question.to != gave {
                return Verdict::Failed(format!(
                    "{}'s question about {task} ({}) went to {}, and {task} was {gave}'s",
                    question.from, question.id, question.to
                ));
            }
        }
    }
    let mut said = Vec::new();
    for ((lead, asked), file) in leads.iter().zip(files) {
        let Some(feature) = board.tasks.iter().find(|t| {
            t.assignee.as_deref() == Some(*lead) && matches!(t.state, TaskState::Finished | TaskState::Checked)
        }) else {
            return Verdict::Waiting(format!("{lead} has not finished a feature"));
        };
        match file.as_deref() {
            Some(bytes) if holds_exactly(bytes, asked.word) => {}
            Some(bytes) => {
                return Verdict::Failed(format!(
                    "{lead} finished {}, and {} holds \"{}\"",
                    feature.id,
                    asked.file,
                    shown(bytes)
                ))
            }
            None => return Verdict::Failed(format!("{lead} finished {}, and there is no {}", feature.id, asked.file)),
        }
        let results = log
            .iter()
            .filter(|m| m.kind == MessageKind::Result && m.task_id.as_deref() == Some(feature.id.as_str()))
            .count();
        let to_you = log.iter().any(|m| {
            m.kind == MessageKind::Result
                && m.task_id.as_deref() == Some(feature.id.as_str())
                && m.to == cf_proto::board::PERSON
        });
        if results != 1 || !to_you {
            return Verdict::Failed(format!(
                "{} result(s) of {lead}'s {} were written, and one was to come to you",
                results, feature.id
            ));
        }
        let gave: Vec<&str> = log
            .iter()
            .filter(|m| m.kind == MessageKind::Task && m.from == *lead && m.to != *lead)
            .filter_map(|m| m.task_id.as_deref())
            .collect();
        let workers: Vec<&str> = log
            .iter()
            .filter(|m| m.kind == MessageKind::Task && m.from == *lead && m.to != *lead)
            .map(|m| m.to.as_str())
            .collect();
        if gave.is_empty() {
            return Verdict::Failed(format!("{lead} finished {} and gave no worker a task", feature.id));
        }
        let asked_it = log
            .iter()
            .filter(|m| {
                m.kind == MessageKind::Question
                    && m.to == *lead
                    && m.task_id.as_deref().is_some_and(|t| gave.contains(&t))
            })
            .count();
        if asked_it == 0 {
            return Verdict::Failed(format!(
                "{lead} finished {}, and no worker asked it a question about its work",
                feature.id
            ));
        }
        said.push(format!("{lead}: {} by {} ({} question(s) to it)", feature.id, workers.join("+"), asked_it));
    }
    Verdict::Passed(format!(
        "each lead finished its feature with a worker it shared, each worker's question came to the lead that gave its task, and each result came to you once: {}",
        said.join("; ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use cf_proto::{CheckView, MemberView, ProjectView};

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
            own_hands: false,
            tier: None,
            backup_of: None,
            name: name.to_owned(),
            role,
            harness: "scripted".to_owned(),
            model: None,
            effort: None,
            model_name: None,
            args: Vec::new(),
            pane_id: None,
            running: false,
            off: None,
            status: None,
            unread: 0,
            held: None,
            stopped: false,
            started_on: None,
            restarts_at_rest: false,
            switching_to: None,
            note: None,
            terminals: Vec::new(),
            cooldown_reason: None,
            cooldown_until_ms: None,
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
                specs: None,
            },
            members: vec![member("boss", MemberRole::Chief), member("w1", MemberRole::Worker)],
            tasks: vec![TaskView {
                routed: None,
                id: "T-1".to_owned(),
                title: "Say hi".to_owned(),
                brief: String::new(),
                state,
                assignee: Some("w1".to_owned()),
                assignee_role: Some(MemberRole::Worker),
                parent_feature_id: None,
                needs: None,
                continue_from: None,
                slot_wait: None,
                result: Some("hello.txt holds hi".to_owned()),
                changed_at_ms,
                checked: None,
            }],
            unread_for_you: 1,
            change: 1,
            pending_approvals: None,
        }
    }

    fn said(id: &str, from: &str, kind: MessageKind, task: Option<&str>, at: u64) -> MessageView {
        MessageView {
            id: id.to_owned(),
            from: from.to_owned(),
            from_role: None,
            to: "you".to_owned(),
            task_id: task.map(str::to_owned),
            kind,
            body: "T-1 is in; I read hello.txt myself.".to_owned(),
            reply_to: None,
            created_at_ms: at,
            withheld: None,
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
        assert!(
            matches!(look(ASKED, &finished, &[after], None), Verdict::Failed(why) if why.contains("there is no hello.txt"))
        );
        // A task not finished yet is waited for, whatever the file holds.
        assert!(
            matches!(look(ASKED, &board(TaskState::Done, 900), &[], Some(b"x")), Verdict::Waiting(why) if why == "T-1 is done")
        );
    }

    fn lead_board(chief_stopped: bool, tasks: &[(&str, TaskState, bool)]) -> BoardView {
        let mut view = board(TaskState::Backlog, 0);
        let mut chief = member("chief", MemberRole::Chief);
        chief.stopped = chief_stopped;
        view.members = vec![chief, member("lead1", MemberRole::Lead), member("w1", MemberRole::Worker)];
        view.tasks = tasks
            .iter()
            .map(|(id, state, checked)| TaskView {
                routed: None,
                id: (*id).to_owned(),
                title: (*id).to_owned(),
                brief: String::new(),
                state: *state,
                assignee: Some("lead1".to_owned()),
                assignee_role: Some(MemberRole::Lead),
                parent_feature_id: None,
                needs: None,
                continue_from: None,
                slot_wait: None,
                result: None,
                changed_at_ms: 0,
                checked: checked.then(|| CheckView { by: "chief".to_owned(), what: format!("read {id}") }),
            })
            .collect();
        view
    }

    fn sent(id: &str, from: &str, to: &str, kind: MessageKind, task: &str, at: u64) -> MessageView {
        MessageView {
            id: id.to_owned(),
            from: from.to_owned(),
            from_role: None,
            to: to.to_owned(),
            task_id: Some(task.to_owned()),
            kind,
            body: String::new(),
            reply_to: None,
            created_at_ms: at,
            withheld: None,
        }
    }

    #[test]
    fn the_lead_is_away_with_one_feature_finished_its_next_in_hand_and_one_result_for_the_chief() {
        use TaskState::*;
        let result = sent("m-4", "lead1", "chief", MessageKind::Result, "T-1", 10);
        let away = lead_board(true, &[("T-1", Finished, false), ("T-3", Working, false)]);
        assert_eq!(lead_away(&away, std::slice::from_ref(&result), "lead1"), Verdict::Passed("T-1 T-3".to_owned()));
        // Not yet: A at work, or finished with no next in hand.
        assert!(matches!(lead_away(&lead_board(true, &[("T-1", Working, false)]), &[], "lead1"), Verdict::Waiting(_)));
        assert!(matches!(
            lead_away(&lead_board(true, &[("T-1", Finished, false)]), std::slice::from_ref(&result), "lead1"),
            Verdict::Waiting(_)
        ));
        // Both finished before the Chief is back; a second message for the Chief; the Chief not away.
        assert!(matches!(
            lead_away(&lead_board(true, &[("T-1", Finished, false), ("T-3", Finished, false)]), &[], "lead1"),
            Verdict::Failed(_)
        ));
        let note = sent("m-5", "board", "chief", MessageKind::Note, "T-2", 11);
        assert!(
            matches!(lead_away(&away, &[result.clone(), note], "lead1"), Verdict::Failed(why) if why.contains("2 messages"))
        );
        assert!(matches!(
            lead_away(&lead_board(false, &[("T-1", Finished, false), ("T-3", Working, false)]), &[result], "lead1"),
            Verdict::Failed(_)
        ));
    }

    #[test]
    fn the_lead_demo_passes_only_with_the_defect_sent_while_the_next_feature_is_under_way() {
        use TaskState::*;
        let a = Asked { task: "T-1", file: "hello.txt", word: "hi" };
        let b = Asked { task: "T-3", file: "bye.txt", word: "bye" };
        let brief = sent("m-1", "you", "lead1", MessageKind::Note, "T-0", 1);
        let a1 = sent("m-4", "lead1", "chief", MessageKind::Result, "T-1", 10);
        let defect = sent("m-7", "chief", "lead1", MessageKind::Task, "T-1", 20);
        let a2 = sent("m-9", "lead1", "chief", MessageKind::Result, "T-1", 30);
        let b1 = sent("m-11", "lead1", "chief", MessageKind::Result, "T-3", 40);
        let good = (Some(&b"hi"[..]), Some(&b"bye\n"[..]));
        let done = lead_board(false, &[("T-1", Checked, true), ("T-3", Checked, true)]);
        let log = [brief.clone(), a1.clone(), defect.clone(), a2.clone(), b1.clone()];
        let verdict = lead_demo("lead1", a, b, &done, &log, good);
        assert!(
            matches!(&verdict, Verdict::Passed(why) if why.contains("(m-7)") && why.contains("read T-1")),
            "{verdict:?}"
        );

        // The next feature finished before the defect: not under way.
        let early_b = sent("m-6", "lead1", "chief", MessageKind::Result, "T-3", 15);
        let verdict =
            lead_demo("lead1", a, b, &done, &[brief.clone(), a1.clone(), early_b, defect.clone(), a2.clone()], good);
        assert!(matches!(&verdict, Verdict::Failed(why) if why.contains("not under way")), "{verdict:?}");
        // Two results of one finish.
        let twice = sent("m-5", "lead1", "chief", MessageKind::Result, "T-1", 11);
        assert!(matches!(
            lead_demo("lead1", a, b, &done, &[a1.clone(), twice, defect.clone()], good),
            Verdict::Failed(_)
        ));
        // Checked with the wrong bytes: never comes right.
        let wrong = (Some(&b"hi!"[..]), good.1);
        assert!(matches!(lead_demo("lead1", a, b, &done, &log, wrong), Verdict::Failed(why) if why.contains("hi!")));
        // Checked with no defect sent, the file having been changed: the Chief did not look.
        let no_defect = lead_board(false, &[("T-1", Checked, true), ("T-3", Working, false)]);
        assert!(matches!(lead_demo("lead1", a, b, &no_defect, std::slice::from_ref(&a1), good), Verdict::Failed(_)));
        // A relayed message from you.
        let relayed = sent("m-8", "you", "chief", MessageKind::Note, "T-1", 21);
        assert!(matches!(
            lead_demo("lead1", a, b, &done, &[brief, a1.clone(), defect.clone(), relayed], good),
            Verdict::Failed(_)
        ));
        // Still going: A not finished again, or B not checked.
        let fixing = lead_board(false, &[("T-1", Reopened, false), ("T-3", Working, false)]);
        assert!(matches!(lead_demo("lead1", a, b, &fixing, &[a1.clone(), defect.clone()], good), Verdict::Waiting(_)));
        let b_open = lead_board(false, &[("T-1", Checked, true), ("T-3", Finished, false)]);
        assert!(
            matches!(lead_demo("lead1", a, b, &b_open, &[a1, defect, a2, b1], good), Verdict::Waiting(why) if why.contains("T-3"))
        );
    }

    #[test]
    fn a_lead_alone_passes_with_one_result_to_you_and_its_hands_as_set() {
        use TaskState::*;
        let asked = Asked { task: "T-1", file: "hello.txt", word: "hi" };
        let mut view = lead_board(false, &[("T-1", Finished, false)]);
        view.members.retain(|m| m.role != MemberRole::Chief);
        let to_you = sent("m-4", "lead1", "you", MessageKind::Result, "T-1", 10);
        let gave = sent("m-2", "lead1", "w1", MessageKind::Task, "T-2", 5);
        let good = Some(&b"hi"[..]);
        assert!(matches!(
            lead_alone("lead1", asked, true, &view, std::slice::from_ref(&to_you), good),
            Verdict::Passed(_)
        ));
        assert!(matches!(
            lead_alone("lead1", asked, false, &view, &[gave.clone(), to_you.clone()], good),
            Verdict::Passed(_)
        ));
        // Hands on and a task given; hands off and none; the result elsewhere; the wrong bytes.
        assert!(matches!(lead_alone("lead1", asked, true, &view, &[gave, to_you.clone()], good), Verdict::Failed(_)));
        assert!(matches!(
            lead_alone("lead1", asked, false, &view, std::slice::from_ref(&to_you), good),
            Verdict::Failed(_)
        ));
        let elsewhere = sent("m-4", "lead1", "lead2", MessageKind::Result, "T-1", 10);
        assert!(matches!(lead_alone("lead1", asked, true, &view, &[elsewhere], good), Verdict::Failed(_)));
        assert!(matches!(lead_alone("lead1", asked, true, &view, &[to_you], Some(b"hi!")), Verdict::Failed(_)));
        // Not finished yet: waited for.
        let mut working = lead_board(false, &[("T-1", Working, false)]);
        working.members.retain(|m| m.role != MemberRole::Chief);
        assert!(matches!(lead_alone("lead1", asked, true, &working, &[], None), Verdict::Waiting(_)));
    }

    #[test]
    fn leads_sharing_fail_when_a_question_reaches_another_lead() {
        use TaskState::*;
        let one = Asked { task: "", file: "one.txt", word: "one" };
        let two = Asked { task: "", file: "two.txt", word: "two" };
        let mut view = lead_board(false, &[("T-1", Finished, false)]);
        view.members.retain(|m| m.role != MemberRole::Chief);
        view.tasks.push(TaskView { assignee: Some("lead2".to_owned()), id: "T-2".to_owned(), ..view.tasks[0].clone() });
        let log = vec![
            sent("m-1", "lead1", "w1", MessageKind::Task, "T-3", 1),
            sent("m-2", "lead2", "w1", MessageKind::Task, "T-4", 2),
            sent("m-3", "w1", "lead1", MessageKind::Question, "T-3", 3),
            sent("m-4", "w1", "lead2", MessageKind::Question, "T-4", 4),
            sent("m-5", "lead1", "you", MessageKind::Result, "T-1", 5),
            sent("m-6", "lead2", "you", MessageKind::Result, "T-2", 6),
        ];
        let files = [Some(b"one".to_vec()), Some(b"two\n".to_vec())];
        let leads = [("lead1", one), ("lead2", two)];
        assert!(matches!(leads_sharing(&leads, &view, &log, &files), Verdict::Passed(_)));
        // w1's question about lead2's task, to lead1.
        let mut wrong = log.clone();
        wrong[3] = sent("m-4", "w1", "lead1", MessageKind::Question, "T-4", 4);
        assert!(
            matches!(leads_sharing(&leads, &view, &wrong, &files), Verdict::Failed(why) if why.contains("was lead2's"))
        );
        // No question to lead2.
        let mut quiet = log.clone();
        quiet.remove(3);
        assert!(
            matches!(leads_sharing(&leads, &view, &quiet, &files), Verdict::Failed(why) if why.contains("no worker asked it"))
        );
    }
}
