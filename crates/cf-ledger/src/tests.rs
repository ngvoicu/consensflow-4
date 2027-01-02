use super::*;
use cf_proto::{
    ConsensusEntryKind, ConsensusParticipantRole, ConsensusParticipantStatus, ConsensusRoundState, RoutineRunState,
    RoutineSchedule, RoutineWeekday,
};
use rusqlite::Connection;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::time::Duration;

fn member<'a>(project_id: i64, name: &'a str, role: MemberRole, pass: &'a str) -> NewMember<'a> {
    NewMember {
        project_id,
        name,
        role,
        harness: "pi",
        model: None,
        effort: None,
        model_name: None,
        args: &[],
        pass,
        tier: None,
        roles: &[],
    }
}

#[test]
fn what_is_written_is_read_back_after_the_store_is_closed_and_opened() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("deep").join("board.sqlite3");
    {
        let ledger = Ledger::open(&path).unwrap();
        let project = ledger.project_add("demo", "Demo", "/work/demo", 10).unwrap();
        let args = vec!["--no-session".to_owned()];
        let mut worker = member(project.id, "w1", MemberRole::Worker, "pass-w1");
        worker.model = Some("small");
        worker.args = &args;
        let worker = ledger.member_add(&worker, 11).unwrap();
        let task = ledger.task_add(project.id, "Say hi", "Write hi.", 12).unwrap();
        ledger.task_set_assignee(task.id, Some(worker.id), 13).unwrap();
        ledger.task_set_state(task.id, TaskState::Queued, 13).unwrap();
    }
    let ledger = Ledger::open(&path).unwrap();
    let project = ledger.project_by_slug("demo").unwrap().unwrap();
    assert_eq!(project.dir, "/work/demo");
    let worker = ledger.member_by_pass("pass-w1").unwrap().unwrap();
    assert_eq!(worker.role, MemberRole::Worker);
    assert_eq!(worker.model.as_deref(), Some("small"));
    assert_eq!(worker.args, vec!["--no-session".to_owned()]);
    let task = ledger.open_task_of(worker.id).unwrap().unwrap();
    assert_eq!(task.state, TaskState::Queued);
}

#[test]
fn a_member_holds_as_many_open_tasks_as_it_is_given_oldest_first() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
    let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1).unwrap();
    let mut given = Vec::new();
    for (title, state) in [
        ("One", TaskState::Working),
        ("Two", TaskState::Queued),
        ("Three", TaskState::Done),
        ("Four", TaskState::Finished),
    ] {
        let task = ledger.task_add(project.id, title, "", 2).unwrap();
        ledger.task_set_assignee(task.id, Some(worker.id), 3).unwrap();
        ledger.task_set_state(task.id, state, 3).unwrap();
        given.push(task.id);
    }
    // Three open at once, each in a terminal of its own; the accepted one is not in hand.
    let open: Vec<i64> = ledger.open_tasks_of(worker.id).unwrap().iter().map(|task| task.id).collect();
    assert_eq!(open, given[..3]);
    assert_eq!(ledger.open_task_of(worker.id).unwrap().map(|task| task.id), Some(given[0]));
    // A member read from the store is no task's terminal: that is the call's to say.
    assert_eq!(ledger.member(worker.id).unwrap().unwrap().scope, None);
}

#[test]
fn members_unread_messages_on_a_task_are_read_at_once() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
    let chief = ledger.member_add(&member(project.id, "chief", MemberRole::Chief, "pass-c"), 1).unwrap();
    let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1).unwrap();
    let first = ledger.task_add(project.id, "First", "", 2).unwrap();
    let loose = ledger.task_add(project.id, "Loose", "", 2).unwrap();

    let to = |to: Party, task_id: Option<i64>| {
        ledger
            .message_add(
                &NewMessage {
                    project_id: project.id,
                    to,
                    from: Party::Board,
                    task_id,
                    kind: MessageKind::Note,
                    body: "about it",
                    reply_to: None,
                    subject_member_id: None,
                },
                4,
            )
            .unwrap()
            .id
    };
    let to_worker = to(Party::Member(worker.id), Some(first.id));
    let to_chief = to(Party::Member(chief.id), Some(first.id));
    let to_person = to(Party::Person, Some(first.id));
    let other_task = to(Party::Member(worker.id), Some(loose.id));
    ledger.mark_task_messages_read_by_members(first.id, 9).unwrap();
    let read_at = |id: i64| ledger.message(id).unwrap().unwrap().read_at_ms;
    assert_eq!((read_at(to_worker), read_at(to_chief)), (Some(9), Some(9)));
    assert_eq!((read_at(to_person), read_at(other_task)), (None, None), "the person's, and another task's, wait");
}

#[test]
fn a_message_is_unread_until_its_member_reads_it() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
    let chief = ledger.member_add(&member(project.id, "chief", MemberRole::Chief, "pass-c"), 1).unwrap();
    let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1).unwrap();
    let sent = ledger
        .message_add(
            &NewMessage {
                project_id: project.id,
                to: Party::Member(worker.id),
                from: Party::Member(chief.id),
                task_id: None,
                kind: MessageKind::Note,
                body: "hello",
                reply_to: None,
                subject_member_id: None,
            },
            5,
        )
        .unwrap();
    assert_eq!(ledger.members_with_unread().unwrap(), vec![worker.id]);
    assert_eq!(ledger.newest_unread(worker.id).unwrap(), Some(sent.id));
    assert_eq!(ledger.newest_unread(chief.id).unwrap(), None);
    assert_eq!(ledger.unread_for_member(worker.id).unwrap().len(), 1);

    ledger.mark_read(&[sent.id], 7).unwrap();
    assert!(ledger.unread_for_member(worker.id).unwrap().is_empty());
    assert!(ledger.members_with_unread().unwrap().is_empty());
    assert_eq!(ledger.newest_unread(worker.id).unwrap(), None);
    let read = ledger.message(sent.id).unwrap().unwrap();
    assert_eq!(read.read_at_ms, Some(7));
    assert_eq!(read.from, Party::Member(chief.id));

    // A message for the person is the person's to read, and owes no pane a pointer.
    ledger
        .message_add(
            &NewMessage {
                project_id: project.id,
                to: Party::Person,
                from: Party::Board,
                task_id: None,
                kind: MessageKind::Note,
                body: "for you",
                reply_to: None,
                subject_member_id: None,
            },
            8,
        )
        .unwrap();
    let mine = ledger.unread_for_person(project.id).unwrap();
    assert_eq!(mine.len(), 1);
    assert_eq!(mine[0].from, Party::Board);
    assert!(ledger.members_with_unread().unwrap().is_empty());
}

/// A task's brief and its unread `task` message are rewritten in place, read and kept as written
/// (`BFR-07`); neither moves the task's state or its message's read mark.
#[test]
fn a_tasks_brief_and_a_messages_body_are_rewritten_in_place() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
    let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1).unwrap();
    let task = ledger.task_add(project.id, "Say hi", "Write hi.", 2).unwrap();
    ledger.task_set_brief(task.id, "Write hi.\n\nAnd bye.").unwrap();
    let task = ledger.task(task.id).unwrap().unwrap();
    assert_eq!((task.brief.as_str(), task.state), ("Write hi.\n\nAnd bye.", TaskState::Backlog));

    let given = NewMessage {
        project_id: project.id,
        to: Party::Member(worker.id),
        from: Party::Person,
        task_id: Some(task.id),
        kind: MessageKind::Task,
        body: "T-1: Say hi",
        reply_to: None,
        subject_member_id: None,
    };
    let sent = ledger.message_add(&given, 3).unwrap();
    ledger.message_set_body(sent.id, "T-1: Say hi, and bye").unwrap();
    let read = ledger.message(sent.id).unwrap().unwrap();
    assert_eq!(
        (read.body.as_str(), read.read_at_ms, read.to),
        ("T-1: Say hi, and bye", None, Party::Member(worker.id))
    );
}

#[test]
fn a_change_of_several_writes_is_kept_whole_or_not_at_all() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();

    // The second write is made, and then the change fails: neither is kept.
    let failed: Result<(), LedgerError> = ledger.atomic(|| {
        let task = ledger.task_add(project.id, "One", "", 2)?;
        ledger.task_set_result(task.id, "half done", 3)?;
        assert_eq!(ledger.tasks(project.id)?.len(), 1, "seen from inside the change");
        Err(LedgerError::Unknown("it went wrong".to_owned()))
    });
    assert!(failed.is_err());
    assert!(ledger.tasks(project.id).unwrap().is_empty());

    // A change that ends well is kept, and so is one made inside it.
    let made: Result<Task, LedgerError> = ledger.atomic(|| {
        let task = ledger.task_add(project.id, "Two", "", 4)?;
        ledger.atomic(|| ledger.task_set_result(task.id, "done", 5))?;
        Ok(task)
    });
    let made = made.unwrap();
    let kept = ledger.task(made.id).unwrap().unwrap();
    assert_eq!(kept.result.as_deref(), Some("done"));

    // An inner change that fails takes the whole change with it.
    let failed: Result<(), LedgerError> = ledger.atomic(|| {
        ledger.task_add(project.id, "Three", "", 6)?;
        ledger.atomic(|| Err(LedgerError::Unknown("inside".to_owned())))
    });
    assert!(failed.is_err());
    assert_eq!(ledger.tasks(project.id).unwrap().len(), 1);
}

#[test]
fn a_members_effort_and_its_models_listed_name_are_kept_and_changed_with_its_model() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
    // Devin's launch id holds the effort; the name its list gives the model does not.
    let added = ledger
        .member_add(
            &NewMember {
                model: Some("swe-2-low"),
                effort: Some("low"),
                model_name: Some("swe-2"),
                harness: "devin",
                ..member(project.id, "w1", MemberRole::Worker, "pass-w1")
            },
            1,
        )
        .unwrap();
    assert_eq!((added.effort.as_deref(), added.model_name.as_deref()), (Some("low"), Some("swe-2")));
    let read = ledger.member(added.id).unwrap().unwrap();
    assert_eq!(read, added);
    ledger.member_change(added.id, "codex", Some("gpt-5.6-luna"), Some("high"), Some("gpt-5.6-luna"), &[]).unwrap();
    let changed = ledger.member(added.id).unwrap().unwrap();
    assert_eq!(
        (changed.harness.as_str(), changed.model.as_deref(), changed.effort.as_deref(), changed.model_name.as_deref()),
        ("codex", Some("gpt-5.6-luna"), Some("high"), Some("gpt-5.6-luna"))
    );
    // A member of the harness's own model and effort keeps none.
    ledger.member_change(added.id, "pi", None, None, None, &[]).unwrap();
    let plain = ledger.member(added.id).unwrap().unwrap();
    assert_eq!((plain.model, plain.effort, plain.model_name), (None, None, None));
}

#[test]
fn the_store_itself_takes_a_second_open_task_of_a_worker_beside_the_first() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
    let worker = ledger
        .member_add(
            &NewMember {
                project_id: project.id,
                name: "w1",
                role: MemberRole::Worker,
                harness: "pi",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: "pass-w1",
                tier: None,
                roles: &[],
            },
            1,
        )
        .unwrap();
    let first = ledger.task_add(project.id, "One", "", 2).unwrap();
    let second = ledger.task_add(project.id, "Two", "", 2).unwrap();
    ledger.task_set_assignee(first.id, Some(worker.id), 3).unwrap();
    ledger.task_set_state(first.id, TaskState::Queued, 3).unwrap();

    ledger.task_set_assignee(second.id, Some(worker.id), 4).unwrap();
    ledger.task_set_state(second.id, TaskState::Queued, 4).unwrap();
    let open: Vec<i64> = ledger.open_tasks_of(worker.id).unwrap().iter().map(|task| task.id).collect();
    assert_eq!(open, [first.id, second.id]);

    // The first accepted, the second is still in hand.
    ledger.task_set_state(first.id, TaskState::Finished, 5).unwrap();
    assert_eq!(ledger.open_task_of(worker.id).unwrap().map(|task| task.id), Some(second.id));
}

#[test]
fn a_project_keeps_its_short_name_and_folder_when_it_is_renamed_and_described() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
    let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
    assert_eq!(project.description, None);

    ledger.project_rename(project.id, "The demo").unwrap();
    ledger.project_describe(project.id, Some("what it is for")).unwrap();
    let now = ledger.project(project.id).unwrap().unwrap();
    // Renaming the thread leaves its workspace's name ("demo") unchanged.
    assert_eq!(
        now,
        Project { name: "The demo".to_owned(), description: Some("what it is for".to_owned()), ..project.clone() }
    );
    // Found by its short name as before, and listed with what it has now.
    assert_eq!(ledger.project_by_slug("demo").unwrap(), Some(now.clone()));
    assert_eq!(ledger.projects().unwrap(), vec![now]);

    // No description takes it away.
    ledger.project_describe(project.id, None).unwrap();
    assert_eq!(ledger.project(project.id).unwrap().unwrap().description, None);
}

#[test]
fn a_member_that_is_changed_keeps_its_name_its_role_and_its_pass() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
    let project = ledger.project_add("demo", "demo", "/work/demo", 1).unwrap();
    let member = ledger
        .member_add(
            &NewMember {
                project_id: project.id,
                name: "w1",
                role: MemberRole::Worker,
                harness: "codex",
                model: Some("small"),
                effort: None,
                model_name: None,
                args: &["-a".to_owned(), "never".to_owned()],
                pass: "s-1",
                tier: None,
                roles: &[],
            },
            1,
        )
        .unwrap();
    ledger
        .member_change(member.id, "claude", None, None, None, &["--permission-mode".to_owned(), "x y".to_owned()])
        .unwrap();
    assert_eq!(
        ledger.member(member.id).unwrap(),
        Some(Member {
            harness: "claude".to_owned(),
            model: None,
            args: vec!["--permission-mode".to_owned(), "x y".to_owned()],
            ..member
        })
    );
}

#[test]
fn a_row_written_after_its_terminal_was_marked_ended_by_a_host_is_marked_too() {
    // From the look at the rule (T-80, its owner's list): a write that was under way
    // while a stop marked the terminal left one row of it unmarked, and the next start
    // ended that process as left by a terminal no host had dealt with.
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("demo", "Demo", "/demo", 1).unwrap();
    let w1 = store.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w1"), 1).unwrap().id;
    let row = |unique: u64, terminal: u64| SeenProcess {
        boot: "boot".to_owned(),
        pid: 100 + u32::try_from(unique).unwrap(),
        unique,
        version: 1,
        closed: Closed::No,
        terminal,
        task_id: None,
        left_alone_said: false,
    };
    store.member_process_seen(w1, &row(1, 7)).unwrap();
    store.member_processes_closed(w1, 7).unwrap();
    // Written after the mark, for the same terminal: marked; for another: not.
    store.member_process_seen(w1, &row(2, 7)).unwrap();
    store.member_process_seen(w1, &row(3, 8)).unwrap();
    let closed =
        |unique: u64| store.member_processes(w1).unwrap().into_iter().find(|r| r.unique == unique).unwrap().closed;
    assert_eq!(closed(1), Closed::ByAHost);
    assert_eq!(closed(2), Closed::ByAHost);
    assert_eq!(closed(3), Closed::No);
}

#[test]
fn fresh_database_uses_the_current_schema_and_reopens_without_rewriting_rows() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    assert_eq!(SCHEMA_VERSION, 55);
    assert!(inspect_readonly(&path).is_err());
    assert!(!path.exists());
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.host_open(), 1);
    let initial = (layout_of(&store.conn()), rows_of(&store.conn()));
    drop(store);
    for generation in 2..=3 {
        let health = inspect_readonly(&path).unwrap();
        assert_eq!((health.schema_version, health.expected_schema_version), (SCHEMA_VERSION, SCHEMA_VERSION));
        assert!(health.integrity_ok, "{}", health.integrity_detail);
        let store = Ledger::open(&path).unwrap();
        assert_eq!(store.host_open(), generation);
        let conn = store.conn();
        assert_eq!(conn.query_row("PRAGMA foreign_keys", [], |row| row.get::<_, i64>(0)).unwrap(), 1);
        assert!(!conn.prepare("PRAGMA foreign_key_check").unwrap().exists([]).unwrap());
        assert_eq!((layout_of(&conn), rows_of(&conn)), initial);
    }
}

#[test]
fn incompatible_database_versions_are_rejected_without_changing_the_file_or_its_wal() {
    let tmp = tempfile::tempdir().unwrap();
    for version in [0, 21].into_iter().chain(46..SCHEMA_VERSION).chain([SCHEMA_VERSION + 1, 99]) {
        for wal in [false, true] {
            let path = tmp.path().join(format!("board-{version}-{wal}.sqlite3"));
            let conn = Connection::open(&path).unwrap();
            if wal {
                conn.pragma_update(None, "journal_mode", "WAL").unwrap();
                // Simulate a host that exited with committed data still in the WAL.
                conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true).unwrap();
            }
            conn.execute_batch("CREATE TABLE notes(body TEXT); INSERT INTO notes VALUES('keep me');").unwrap();
            conn.pragma_update(None, "user_version", version).unwrap();
            drop(conn);

            let wal_path = path.with_extension("sqlite3-wal");
            let contents = || (std::fs::read(&path).unwrap(), std::fs::read(&wal_path).ok());
            let before = contents();
            assert_eq!(before.1.is_some(), wal);
            assert_eq!(inspect_readonly(&path).unwrap().schema_version, version);
            for open in [Ledger::open, Ledger::open_beside_its_host] {
                let error = open(&path).err().expect("opened an incompatible database");
                if version < SCHEMA_VERSION {
                    assert!(matches!(error, LedgerError::Older { found, known: SCHEMA_VERSION } if found == version));
                    assert!(error.to_string().contains("board.sqlite3"), "{error}");
                } else {
                    assert!(matches!(error, LedgerError::Newer { found, known: SCHEMA_VERSION } if found == version));
                }
                assert!(contents() == before, "changed schema {version} database or WAL (wal={wal})");
            }
        }
    }
}

#[test]
fn every_layout_from_46_upgrades_once_and_keeps_every_row() {
    // What each layout was the first to hold.
    let added_in = [
        (49, "INSERT INTO external_sessions (member_id, harness, session_id, created_at) VALUES (2, 'pi', 'theirs', 1);"),
        (
            50,
            "INSERT INTO consensus_rounds (id, project_id, number, title, question, state, created_at_ms, updated_at_ms)
                VALUES (7, 1, 1, 'Store', 'Which?', 'active', 1, 1);
             INSERT INTO consensus_participants (round_id, member_id, role, status, updated_at_ms)
                VALUES (7, 2, 'targeted', 'answered', 1);
             INSERT INTO consensus_entries (round_id, version, member_id, kind, body, created_at_ms)
                VALUES (7, 1, 2, 'position', 'SQLite.', 1);",
        ),
        (
            51,
            "INSERT INTO project_routines
                (id, project_id, name, prompt, weekdays, times, timezone, timeout_min, next_run_at_ms, created_at_ms,
                 updated_at_ms) VALUES (3, 1, 'Morning', 'What?', 1, '[\"08:00\"]', 'UTC', 45, 900, 5, 6);
             INSERT INTO project_routine_members VALUES (3, 2);
             INSERT INTO project_routine_runs (id, routine_id, slot_at_ms, state, coordinated, started_at_ms, ended_at_ms)
                VALUES (1, 3, 50, 'missed', 0, 60, 60);",
        ),
        (
            52,
            "INSERT INTO project_routines
                (id, project_id, name, prompt, weekdays, times, timezone, timeout_min, enabled, created_at_ms,
                 updated_at_ms) VALUES (4, 1, 'By hand', 'And?', 0, '[]', '', 45, 0, 7, 8);
             INSERT INTO project_routine_members VALUES (4, 2);",
        ),
        (53, A_WORKSPACE_EACH),
    ];
    for from in 46..SCHEMA_VERSION {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(layout_sql(from)).unwrap();
        // The ids of the projects leave a gap, and two share a folder and a name.
        conn.execute_batch(
            "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES
                (1, 'one', 'One', '/one', 1), (5, 'one-2', 'One', '/one', 2);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, roles, tier) VALUES
                (1, 1, 'chief', 'chief', 'pi', '[]', 'p-1', 1, '[\"chief\"]', NULL),
                (2, 1, 'c1', 'counsel', 'pi', '[]', 'p-2', 1, '[\"counsel\"]', NULL),
                (3, 1, 'w1', 'worker', 'pi', '[]', 'p-3', 1, '[\"worker\"]', 'standard'),
                (4, 5, 'chief', 'chief', 'pi', '[]', 'p-4', 1, '[\"chief\"]', NULL);
             INSERT INTO conversations (member_id, task_id, harness, name) VALUES (1, 0, 'pi', 'kept');
             INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms, given_by)
                VALUES (1, 1, 'Done', 'b', 'finished', 3, 1, 1, 1), (2, 1, 'Dropped', 'b', 'cancelled', NULL, 1, 1, 0);
             INSERT INTO messages (id, project_id, to_member, from_member, task_id, kind, body, created_at_ms) VALUES
                (1, 1, 3, 1, 1, 'task', 'T-1: Done', 1), (2, 5, 4, NULL, NULL, 'note', 'For the other', 2);
             INSERT INTO project_memory (id, project_id, seq, author_id, author_name, author_role, created_at_ms, origin,
                scope, source_task_id, kind, topic, summary, supersedes_id) VALUES
                (1, 1, 1, 3, 'w1', 'worker', 1, 'finish', 'task', 1, 'finding', 'change', 'Old', NULL),
                (2, 1, 2, 1, 'chief', 'chief', 2, 'save', 'project', NULL, 'decision', 'choice', 'New', 1),
                (3, 5, 1, 4, 'chief', 'chief', 3, 'save', 'project', NULL, 'decision', 'choice', 'Theirs', NULL);
             INSERT INTO project_specs (id, project_id, slug, title, created_at_ms, updated_at_ms)
                VALUES (1, 1, 'store', 'Store', 1, 1);
             INSERT INTO spec_criteria (spec_id, seq, text, updated_at_ms) VALUES (1, 1, 'It holds', 1);
             INSERT INTO spec_task_links (spec_id, task_id) VALUES (1, 1);
             INSERT INTO spec_memory_links (spec_id, memory_id) VALUES (1, 2);
             INSERT INTO projects (id, slug, name, dir, created_at_ms, archived_at_ms)
                VALUES (6, 'two', 'Two', '/two', 1, 9);",
        )
        .unwrap();
        for (_, rows) in added_in.iter().filter(|(layout, _)| *layout <= from) {
            conn.execute_batch(rows).unwrap();
        }
        conn.pragma_update(None, "user_version", from).unwrap();
        let before = rows_of(&conn);
        drop(conn);
        assert!(matches!(Ledger::open_beside_its_host(&path), Err(LedgerError::Older { found, .. }) if found == from));
        for _ in 0..2 {
            let ledger = Ledger::open(&path).unwrap();
            if from < 51 {
                // An archived project was closed as it was archived; of an open one nothing is known.
                let closed: Vec<_> = ledger.projects().unwrap().iter().map(|project| project.closed_at_ms).collect();
                assert_eq!(closed, [None, None, Some(9)], "{from}");
            }
            // Projects of one folder and name stay apart: each has a workspace of its own.
            let said: Vec<_> = ledger.projects().unwrap().iter().map(|p| (p.workspace_id, p.said())).collect();
            assert_eq!(said, [(1, "One".to_owned()), (5, "One".to_owned()), (6, "Two".to_owned())], "{from}");
            // Every round there was is the Coordinator's.
            let active = ledger.consensus_round_active_of(1, ConsensusOrigin::Manual).unwrap();
            assert_eq!(active.map(|round| round.id), (from >= 50).then_some(7));
            assert_upgraded_whole(&ledger.conn(), &before, from);
            for member in ledger.members(1).unwrap() {
                assert!(!member.is_consensus_coordinator && !member.in_consensus, "{member:?}");
            }
            // The marks are held to Counsels here as in a new store.
            for (id, mark) in [
                (1, "in_consensus"),
                (1, "is_consensus_coordinator"),
                (2, "in_consensus = 1, is_consensus_coordinator"),
            ] {
                let marked = ledger.exec(&format!("UPDATE members SET {mark} = 1 WHERE id = ?1"), [id]);
                assert!(marked.is_err(), "{from}: {id} {mark}");
            }
        }
        let backups = backups_in(tmp.path());
        assert_eq!(backups.len(), 1);
        assert_eq!(inspect_readonly(&backups[0]).unwrap().schema_version, from);
        assert_eq!(rows_of(&Connection::open(&backups[0]).unwrap()), before);
    }
}

/// The person's rules go to every thread there is, open, closed or archived, as they are stored: with
/// the fields and roles this build does not know, and the backup of the old Architect and Advisor
/// rules. The host has none of its own from then on, and each thread's are changed alone.
#[test]
fn every_layout_from_46_gives_each_thread_a_copy_of_the_hosts_rules() {
    let kept = r#"{"v":2,"all":"Be brief.","later":{"x":[1,2]},"roles":{"worker":"Test it.","wizard":"Cast."},"architect_merge_archive":{"v":1,"resolved_at_ms":7,"architect":"Old arch.","advisor":"Old adv."}}"#;
    let legacy =
        r#"{"v":1,"all":"Be brief.","roles":{"advisor":"Old adv.","architect":"Old arch.","worker":"Test it."}}"#;
    let raw =
        |store: &Ledger, sql: &str| -> Vec<Option<String>> { store.many(sql, [], |row| Ok(Ok(row.get(0)?))).unwrap() };
    for from in 46..54 {
        for rules in [None, Some(kept), Some(legacy), Some("not json")] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("board.sqlite3");
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(layout_sql(from)).unwrap();
            conn.execute_batch(
                "INSERT INTO projects (id, slug, name, dir, created_at_ms, archived_at_ms) VALUES
                    (1, 'open', 'Open', '/one', 1, NULL), (3, 'closed', 'Closed', '/one', 2, NULL),
                    (4, 'archived', 'Archived', '/two', 3, 9);",
            )
            .unwrap();
            if from >= 51 {
                conn.execute_batch("UPDATE projects SET closed_at_ms = 8 WHERE id IN (3, 4);").unwrap();
            }
            if from >= 53 {
                conn.execute_batch(A_WORKSPACE_EACH).unwrap();
            }
            if let Some(rules) = rules {
                conn.execute("INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)", [rules]).unwrap();
            }
            conn.pragma_update(None, "user_version", from).unwrap();
            drop(conn);

            let store = Ledger::open(&path).unwrap();
            let hosts = raw(&store, "SELECT value FROM app_settings WHERE key IN ('global_rules', 'rule_sets')");
            assert_eq!(hosts, [], "{from}: {rules:?}");
            let threads = raw(&store, "SELECT rules FROM projects ORDER BY id");
            assert_eq!(threads, vec![threads[0].clone(); 3], "{from}: {rules:?}");
            if rules != Some(legacy) {
                assert_eq!(threads[0].as_deref(), rules, "{from}: stored as it was");
            }
            if rules == Some("not json") {
                assert!(store.project_rules(1).is_err(), "{from}");
                continue;
            }
            let state = store.project_rules_state(1).unwrap();
            for id in [3, 4] {
                assert_eq!(store.project_rules_state(id).unwrap(), state, "{from}: {id}");
            }
            assert_eq!(state.rules.is_empty(), rules.is_none(), "{from}");
            // The old pair is out of the way in every copy, and kept in each.
            assert_eq!(state.rules.for_role(MemberRole::Architect).1, "", "{from}");
            let archive = state.architect_archive.as_ref();
            assert_eq!(archive.map(|old| old.advisor.as_str()), rules.map(|_| "Old adv."), "{from}");

            // Each is changed alone from here on, whatever else is stored beside its blocks.
            let own = cf_proto::GlobalRules { all: "Mine.".to_owned(), ..state.rules.clone() };
            let saved = store.project_rules_set(3, &own).unwrap();
            assert_eq!((&saved.rules, &saved.architect_archive), (&own, &state.architect_archive), "{from}");
            drop(store);
            let store = Ledger::open(&path).unwrap();
            assert_eq!(store.project_rules_state(1).unwrap(), state, "{from}");
            assert_eq!(store.project_rules_state(4).unwrap(), state, "{from}");
            assert_eq!(store.project_rules(3).unwrap(), own, "{from}");
            if rules == Some(kept) {
                let edited = raw(&store, "SELECT rules FROM projects WHERE id = 3").pop().flatten().unwrap();
                let mut expected: serde_json::Value = serde_json::from_str(kept).unwrap();
                expected["all"] = "Mine.".into();
                assert_eq!(serde_json::from_str::<serde_json::Value>(&edited).unwrap(), expected, "{from}");
            }
        }
    }
}

/// The rules a host of this layout has for all its threads, which an earlier build of it saved, are
/// nobody's: they go when the store is opened, readable or not. No thread's rules change with them, and
/// they become no rule set.
#[test]
fn the_hosts_own_rules_go_when_the_store_is_opened_and_no_threads_do() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let own = r#"{"v":1,"all":"Mine.","later":[1]}"#;
    {
        let store = Ledger::open(&path).unwrap();
        for (id, slug) in [(1, "own"), (2, "none")] {
            assert_eq!(store.project_add(slug, slug, "/work", 1).unwrap().id, id);
        }
        store.exec("UPDATE projects SET rules = ?1 WHERE id = 1", [own]).unwrap();
    }
    for hosts in [r#"'{"v":1,"all":"By default."}'"#, "'not json'", "CAST(x'FF' AS TEXT)", "x'7B7D'"] {
        let sql = format!("INSERT INTO app_settings (key, value) VALUES ('global_rules', {hosts})");
        Connection::open(&path).unwrap().execute(&sql, []).unwrap();
        let store = Ledger::open(&path).unwrap();
        let left: i64 = store
            .conn()
            .query_row("SELECT count(*) FROM app_settings WHERE key = 'global_rules'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(left, 0, "{hosts}");
        let rules: Vec<Option<String>> =
            store.many("SELECT rules FROM projects ORDER BY id", [], |row| Ok(Ok(row.get(0)?))).unwrap();
        assert_eq!(rules, [Some(own.to_owned()), None], "{hosts}");
        assert_eq!(store.rule_sets().unwrap(), [], "{hosts}");
    }
}

/// Only the two newest sound copies stay beside a store upgraded again and again; nothing else in its
/// folder is touched, however like a copy it is named.
#[test]
fn upgrades_keep_the_two_newest_sound_backups_and_touch_no_other_file() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let names = || -> BTreeSet<String> {
        let files = std::fs::read_dir(tmp.path()).unwrap().map(|entry| entry.unwrap().file_name());
        files.map(|name| name.into_string().unwrap()).filter(|name| !name.starts_with("board.sqlite3-")).collect()
    };
    // A copy is named after the millisecond, by SQLite's clock, it is made in: the next one waits that out.
    let clock = Connection::open_in_memory().unwrap();
    let wait_out = |copy: &str| {
        let stamp: i64 = copy.rsplit_once('-').unwrap().1.parse().unwrap();
        let now = "SELECT CAST(unixepoch('subsec') * 1000 AS INTEGER)";
        while clock.query_row(now, [], |row| row.get::<_, i64>(0)).unwrap() <= stamp {
            std::thread::sleep(Duration::from_millis(1));
        }
    };
    let unrelated = [
        "board.sqlite3.bak",
        "board.sqlite3.pre-notes",
        "board.sqlite3.pre-48-mine",
        "board.sqlite3.pre-48-5-wal",
        "board.sqlite3.pre-48-0001",
        "board.sqlite3.pre-0-1",
        "other.sqlite3.pre-48-5",
    ];
    for name in unrelated {
        std::fs::write(tmp.path().join(name), name).unwrap();
    }
    std::fs::create_dir(tmp.path().join("board.sqlite3.pre-48-6")).unwrap();
    // The copy an older build made for its own layout is one of them.
    store_at(&tmp.path().join("board.sqlite3.pre-48-1000"), 47);
    let mut others: BTreeSet<String> = names();
    assert!(others.remove("board.sqlite3.pre-48-1000"));

    let mut made: Vec<String> = vec!["board.sqlite3.pre-48-1000".to_owned()];
    for layout in [46, 50, 52, 51] {
        let _ = std::fs::remove_file(&path);
        store_at(&path, layout);
        let before = names();
        wait_out(&made[made.len() - 1]);
        drop(Ledger::open(&path).unwrap());
        made.extend(names().difference(&before).cloned());
        let kept = &made[made.len() - 2..];
        let copies: BTreeSet<String> =
            names().difference(&others).filter(|name| *name != "board.sqlite3").cloned().collect();
        assert_eq!(copies, kept.iter().cloned().collect(), "from {layout}");
        assert_eq!(inspect_readonly(&tmp.path().join(&kept[1])).unwrap().schema_version, layout);
    }
    assert_eq!(made.len(), 5);

    // One that does not read back counts for nothing: the second newest sound one stays with it.
    let broken = &made[4];
    std::fs::write(tmp.path().join(broken), "not a store").unwrap();
    std::fs::remove_file(&path).unwrap();
    store_at(&path, 49);
    wait_out(broken);
    drop(Ledger::open(&path).unwrap());
    assert!(names().contains(broken) && names().contains(&made[3]), "{:?}", names());
    assert!(names().is_superset(&others));
    for name in unrelated {
        assert_eq!(std::fs::read_to_string(tmp.path().join(name)).unwrap(), name);
    }
}

/// A file named just as a copy of the store is, but that is none, or one no upgrade would take: older
/// or newer than the copies kept, it is not counted as one of them, and stays as it was.
#[test]
fn upgrades_neither_count_nor_delete_what_is_no_sound_board_though_named_as_a_backup() {
    let board = layout_sql(47);
    let databases = [
        (
            "a member of no project",
            board,
            "PRAGMA foreign_keys = OFF;
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, roles)
                VALUES (1, 99, 'w1', 'worker', 'pi', '[]', 'p-1', 1, '[\"worker\"]');",
        ),
        ("no host generation", board, "DELETE FROM host_generation;"),
        ("a table gone", board, "DROP TABLE task_checks;"),
        ("a layout too old to upgrade", board, "PRAGMA user_version = 45;"),
        ("another program's", "", "CREATE TABLE projects (id INTEGER PRIMARY KEY, title TEXT);"),
        (
            "another program's with tables named as a board's",
            "",
            "CREATE TABLE host_generation (id INTEGER); CREATE TABLE projects (title TEXT);
             CREATE TABLE members (email TEXT); CREATE TABLE tasks (due TEXT); CREATE TABLE messages (subject TEXT);",
        ),
    ];
    let databases = databases.map(|(what, schema, change)| (what, Some((schema, change))));
    for (what, database) in databases.into_iter().chain([("no database", None)]) {
        let make = |path: &std::path::Path| {
            let Some((schema, change)) = database else { return std::fs::write(path, "not a store").unwrap() };
            let conn = Connection::open(path).unwrap();
            conn.execute_batch(schema).unwrap();
            conn.pragma_update(None, "user_version", 47).unwrap();
            conn.execute_batch(change).unwrap();
            assert!(inspect_readonly(path).unwrap().integrity_ok, "{what}");
        };
        let tmp = tempfile::tempdir().unwrap();
        let file = |name: &str| tmp.path().join(name);
        let [oldest, older, newest] = [1_000, 2_000, 3_000].map(|at| file(&format!("board.sqlite3.pre-48-{at}")));
        for copy in [&oldest, &older, &newest] {
            store_at(copy, 47);
        }
        let named_alike = [500, 2_500, 4_000].map(|at| file(&format!("board.sqlite3.pre-48-{at}")));
        named_alike.iter().for_each(|path| make(path));
        let before = named_alike.each_ref().map(|path| std::fs::read(path).unwrap());

        let path = file("board.sqlite3");
        store_at(&path, 47);
        drop(Ledger::open(&path).unwrap());
        assert_eq!(backups_in(tmp.path()).len(), 1, "{what}");
        assert_eq!([&oldest, &older, &newest].map(|copy| copy.exists()), [false, false, true], "{what}");
        assert_eq!(named_alike.each_ref().map(|path| std::fs::read(path).unwrap()), before, "{what}");
    }
}

/// A board with routines keeps all of them, on and off, with whom they ask and what came of each run,
/// though their table is made anew; and no id of a deleted one is given again. From then on it takes
/// one that runs on demand.
#[test]
fn layout_51_upgrades_with_its_routines_and_takes_one_on_demand() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(layout_sql(51)).unwrap();
    conn.execute_batch(
        "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'one', 'One', '/one', 1);
         INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, roles) VALUES
            (1, 1, 'c1', 'counsel', 'pi', '[]', 'p-1', 1, '[\"counsel\"]'),
            (2, 1, 'c2', 'counsel', 'pi', '[]', 'p-2', 1, '[\"counsel\"]');
         INSERT INTO consensus_rounds
            (id, project_id, number, title, question, state, origin, created_at_ms, updated_at_ms)
            VALUES (7, 1, 1, 'Morning', 'What?', 'active', 'routine', 100, 100);
         INSERT INTO consensus_participants (round_id, member_id, role, status, updated_at_ms)
            VALUES (7, 1, 'targeted', 'pending', 100);
         INSERT INTO project_routines
            (id, project_id, name, prompt, coordinated, weekdays, times, timezone, timeout_min, enabled,
             paused_reason, next_run_at_ms, created_at_ms, updated_at_ms) VALUES
            (3, 1, 'Morning', 'What?', 1, 65, '[\"08:00\",\"17:30\"]', 'Europe/Bucharest', 45, 1, NULL, 900, 5, 6),
            (4, 1, 'Evening', 'And?', 0, 1, '[\"18:00\"]', 'UTC', 5, 0, 'c2 was stopped', NULL, 7, 8),
            (9, 1, 'Deleted', 'Gone?', 0, 1, '[\"18:00\"]', 'UTC', 5, 0, NULL, NULL, 7, 8);
         INSERT INTO project_routine_members VALUES (3, 1), (3, 2), (4, 2);
         INSERT INTO project_routine_runs
            (id, routine_id, slot_at_ms, state, coordinated, round_id, deadline_at_ms, note, started_at_ms, ended_at_ms)
            VALUES (1, 3, 50, 'missed', 1, NULL, NULL, 'Too late.', 60, 60),
                   (2, 3, 100, 'running', 1, 7, 200, NULL, 100, NULL),
                   (8, 9, NULL, 'done', 0, NULL, NULL, NULL, 10, 20);
         DELETE FROM project_routine_runs WHERE id = 8;
         DELETE FROM project_routines WHERE id = 9;",
    )
    .unwrap();
    conn.pragma_update(None, "user_version", 51).unwrap();
    let before = rows_of(&conn);
    drop(conn);

    let store = Ledger::open(&path).unwrap();
    assert_upgraded_whole(&store.conn(), &before, 51);
    let [morning, evening]: [Routine; 2] = store.routines(1).unwrap().try_into().unwrap();
    assert_eq!((morning.id, &morning.settings.members, morning.next_run_at_ms), (3, &vec![1, 2], Some(900)));
    assert_eq!(morning.settings.schedule.days, [RoutineWeekday::Monday, RoutineWeekday::Sunday]);
    assert_eq!((evening.settings.enabled, evening.paused_reason.as_deref()), (false, Some("c2 was stopped")));
    let run = store.routine_last_run(3).unwrap().unwrap();
    assert_eq!((run.id, run.state, run.round), (2, RoutineRunState::Running, Some(1)));

    let settings =
        RoutineSettings { schedule: RoutineSchedule::on_demand(), enabled: false, ..morning.settings.clone() };
    let on_demand = store.routine_add(1, &settings, None, 10).unwrap();
    assert_eq!((on_demand.id, &on_demand.settings), (10, &settings), "9 was given out before");
    let by_hand = store.routine_run_add(&a_run(on_demand.id, None, None), 11).unwrap();
    assert_eq!(by_hand.id, 9, "8 was given out before");
    assert_eq!(store.routines_scheduled().unwrap(), [morning]);
    // The members and runs are still their routine's, and go with it.
    store.routine_remove(3).unwrap();
    let left = |table: &str| {
        let count = format!("SELECT count(*) FROM {table} WHERE routine_id = 3");
        store.conn().query_row(&count, [], |row| row.get::<_, i64>(0)).unwrap()
    };
    assert_eq!((left("project_routine_members"), left("project_routine_runs")), (0, 0));
    drop(store);
    assert_eq!(Ledger::open(&path).unwrap().routine(on_demand.id).unwrap(), Some(on_demand));
}

#[test]
fn external_session_claim_survives_stop_archive_and_restart_until_released() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    let project = store.project_add("one", "One", "/shared", 1).unwrap();
    let other = store.project_add("two", "Two", "/shared", 2).unwrap();
    let chief = store.member_add(&member(project.id, "chief", MemberRole::Chief, "one"), 3).unwrap().id;
    let peer = store.member_add(&member(other.id, "peer", MemberRole::Counsel, "two"), 3).unwrap().id;
    let session = ExternalSession {
        harness: "pi".into(),
        session_id: "abc".into(),
        locator: Some("/sessions/one abc.jsonl".into()),
        history_boundary: Some(r#"{"offset":100}"#.into()),
        created_at_ms: 4,
    };
    assert!(store.external_session_set(999, &session).is_err());
    store.external_session_set(chief, &session).unwrap();
    assert_eq!(store.external_session_find_claim("pi", "abc").unwrap(), Some(chief));
    store.conversation_set(chief, None, "pi", "abc", 4).unwrap();
    for task in [Some(18), None] {
        assert!(matches!(store.conversation_set(peer, task, "pi", "abc", 5), Err(LedgerError::SessionClaimed)));
        assert!(store.conversation_of(peer, task).unwrap().is_none());
    }
    assert!(matches!(store.conversation_set(chief, None, "pi", "other", 5), Err(LedgerError::SessionClaimed)));
    store.member_set_stopped(chief, true).unwrap();
    store.project_set_archived(project.id, Some(5)).unwrap();
    drop(store);

    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.external_session_get(chief).unwrap().as_ref(), Some(&session));
    assert_eq!(store.external_session_find_claim("pi", "abc").unwrap(), Some(chief));
    assert_eq!(store.external_session_find_claim("devin", "abc").unwrap(), None);
    assert!(matches!(store.external_session_set(peer, &session), Err(LedgerError::SessionClaimed)));
    assert_eq!(store.external_session_get(peer).unwrap(), None);
    store.project_set_archived(project.id, None).unwrap();
    store.member_set_stopped(chief, false).unwrap();
    store.switch_clear(chief).unwrap();
    assert!(store.external_session_get(chief).unwrap().is_some());
    store.conversations_forget_for_member(chief).unwrap();
    assert_eq!(store.external_session_get(chief).unwrap(), None);
    assert_eq!(store.session_boundary(chief, "pi", "abc").unwrap().as_ref(), Some(&session));
    assert_eq!(store.external_session_find_claim("pi", "abc").unwrap(), None);

    let task = store.task_add(other.id, "Work", "", 5).unwrap();
    store.conversation_set(peer, Some(task.id), "pi", "task-record", 5).unwrap();
    store.conversation_archive_for_task(task.id, 6, false).unwrap();
    let task_record = ExternalSession { session_id: "task-record".into(), ..session.clone() };
    assert_eq!(store.external_session_find_claim("pi", "task-record").unwrap(), Some(peer));
    assert!(matches!(store.external_session_set(chief, &task_record), Err(LedgerError::SessionClaimed)));
    store.conversation_set(chief, None, "pi", "abc", 6).unwrap();
    assert!(matches!(store.external_session_set(peer, &session), Err(LedgerError::SessionClaimed)));
    store.conversation_forget(chief, None).unwrap();
    store.external_session_set(peer, &session).unwrap();
    // A copy in flight from before the release cannot follow the new owner.
    let lines = [said(Sayer::Agent, "peer only", None)];
    let late = SaidCopy { conversation: "abc", ..copy(chief, Some(&lines), true, None) };
    assert_eq!(store.said_copy(&late, 7).unwrap(), 0);
    assert!(store.said_of(chief).unwrap().is_empty());
    let updated = ExternalSession { locator: None, history_boundary: None, ..session.clone() };
    assert!(matches!(store.external_session_set(peer, &updated), Err(LedgerError::SessionClaimed)));
    assert_eq!(store.external_session_get(peer).unwrap().as_ref(), Some(&session));
    store.member_leave(peer, 6).unwrap();
    assert_eq!(store.external_session_get(peer).unwrap(), None);
    let updated = ExternalSession { session_id: "new-id".into(), ..updated };
    store.conversation_set(chief, None, "pi", "new-id", 7).unwrap();
    assert!(matches!(store.external_session_set(chief, &updated), Err(LedgerError::SessionClaimed)));
    store.conversation_forget(chief, None).unwrap();
    store.external_session_set(chief, &updated).unwrap();
    store.project_remove(project.id).unwrap();
    assert_eq!(store.external_session_find_claim("pi", "abc").unwrap(), None);
}

#[test]
fn imported_summaries_never_reach_the_database_on_full_or_partial_copies() {
    let (store, chief) = a_chief();
    let session = ExternalSession {
        harness: "pi".into(),
        session_id: "c1".into(),
        locator: None,
        history_boundary: Some("boundary".into()),
        created_at_ms: 1,
    };
    store.external_session_set(chief, &session).unwrap();
    let lines = [said(Sayer::Summary, "private", None), said(Sayer::Agent, "public", None)];
    for from_start in [true, false] {
        store.said_copy(&copy(chief, Some(&lines), from_start, None), 2).unwrap();
        assert_eq!(words(&store, chief), ["public"]);
        assert!(!store.conn().prepare("SELECT 1 FROM said WHERE text = 'private'").unwrap().exists([]).unwrap());
        store.external_session_clear(chief).unwrap();
    }
}

#[test]
fn a_layout_47_board_is_upgraded_with_its_leads_and_their_messages_deleted() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    {
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(layout_sql(47)).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'one', 'One', '/one', 1);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, tier, roles) VALUES
                (1, 1, 'chief', 'chief', 'pi', '[]', 'p-1', 1, NULL, '[\"chief\"]'),
                (2, 1, 'lead', 'lead', 'pi', '[]', 'p-2', 1, NULL, '[\"lead\"]'),
                (3, 1, 'w1', 'worker', 'pi', '[]', 'p-3', 1, 'standard', '[\"worker\"]'),
                (4, 1, 'img', 'designer', 'pi', '[]', 'p-4', 1, NULL, '[\"designer\"]');
             INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms,
                                given_by, first_given_to, checked, checked_by, parent_feature_id) VALUES
                (1, 1, 'Feature', '', 'checked', 2, 1, 1, 1, 2, 'verified', 1, NULL),
                (2, 1, 'Subtask', '', 'finished', 3, 1, 1, 2, 3, NULL, 0, 1),
                (3, 1, 'Held by lead', '', 'working', 2, 1, 1, 0, 2, NULL, 0, NULL);
             INSERT INTO messages (id, project_id, to_member, from_member, task_id, kind, body, created_at_ms) VALUES
                (1, 1, 2, 1, 1, 'task', 'to the lead', 1),
                (2, 1, 1, 2, 1, 'result', 'from the lead', 2),
                (3, 1, 3, 1, 2, 'task', 'to the worker', 3);
             UPDATE messages SET reply_to = 2 WHERE id = 3;
             INSERT INTO conversations (member_id, task_id, harness, name) VALUES (2, 0, 'pi', 'lead-chat');
             INSERT INTO said (member_id, harness, conversation, who, text, copied_at_ms) VALUES (2, 'pi', 'lead-chat', 'agent', 'hi', 1);
             INSERT INTO project_memory (project_id, seq, author_id, author_name, author_role, created_at_ms, origin, scope, kind, topic)
                VALUES (1, 1, 2, 'lead', 'lead', 1, 'save', 'project', 'decision', 'choice');",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 47).unwrap();
    }

    let store = Ledger::open(&path).unwrap();
    let conn = store.conn();
    assert_eq!(conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
    assert!(!conn.prepare("PRAGMA foreign_key_check").unwrap().exists([]).unwrap());
    let fresh = Ledger::in_memory().unwrap();
    assert_eq!(layout_of(&conn), layout_of(&fresh.conn()), "upgraded 47 DDL must match a fresh store's");
    let count = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM members WHERE role = 'lead'"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM messages"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM messages WHERE reply_to IS NOT NULL"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM conversations"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM said"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM project_memory WHERE author_id IS NULL AND author_name = 'lead'"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM pragma_table_info('tasks') WHERE name IN ('checked', 'checked_by', 'parent_feature_id')"), 0);
    drop(conn);

    let members = store.members(1).unwrap();
    assert_eq!(members.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["chief", "w1", "img"]);
    let tasks = store.tasks(1).unwrap();
    assert_eq!(tasks.len(), 3);
    let feature = store.task(1).unwrap().unwrap();
    assert_eq!((feature.state, feature.assignee, feature.first_given_to), (TaskState::Finished, None, None));
    let subtask = store.task(2).unwrap().unwrap();
    assert_eq!((subtask.state, subtask.assignee, subtask.given_by), (TaskState::Finished, Some(3), None));
    let held = store.task(3).unwrap().unwrap();
    assert_eq!((held.state, held.assignee), (TaskState::Backlog, None));
    assert_eq!(store.messages_of(1).unwrap().len(), 1);

    let backups = backups_in(tmp.path());
    assert_eq!(backups.len(), 1, "{backups:?}");
    let backup = Connection::open(&backups[0]).unwrap();
    assert_eq!(backup.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), 47);
    assert_eq!(backup.query_row("SELECT COUNT(*) FROM members", [], |row| row.get::<_, i64>(0)).unwrap(), 4);
    drop(store);
    assert!(Ledger::open(&path).is_ok(), "a second open of the upgraded board");
}

#[test]
fn a_layout_46_board_upgrades_through_every_layout_with_backup_blocks_and_exact_schema_objects() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    {
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(layout_sql(46)).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'one', 'One', '/one', 1);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, tier, roles, backup_of) VALUES
                (1, 1, 'chief', 'chief', 'pi', '[]', 'p-1', 1, NULL, '[\"chief\"]', NULL),
                (2, 1, 'lead', 'lead', 'pi', '[]', 'p-2', 1, NULL, '[\"lead\"]', NULL),
                (3, 1, 'lead-b', 'lead', 'pi', '[]', 'p-3', 1, NULL, '[]', 2),
                (4, 1, 'w1', 'worker', 'pi', '[]', 'p-4', 1, 'standard', '[\"worker\"]', NULL),
                (5, 1, 'w1-b', 'worker', 'pi', '[]', 'p-5', 1, 'standard', '[]', 4),
                (6, 1, 'ad1', 'advisor', 'pi', '[]', 'p-6', 1, 'complex', '[\"advisor\"]', NULL),
                (7, 1, 'ad1-b', 'advisor', 'pi', '[]', 'p-7', 1, 'complex', '[]', 6),
                (8, 1, 'img', 'designer', 'pi', '[]', 'p-8', 1, NULL, '[\"designer\"]', NULL);
             INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms,
                                given_by, first_given_to, checked, checked_by, parent_feature_id) VALUES
                (1, 1, 'Feature', '', 'checked', 2, 1, 1, 1, 2, 'verified', 1, NULL),
                (2, 1, 'Subtask', '', 'finished', 4, 1, 1, 2, 4, NULL, 0, 1),
                (3, 1, 'Held by lead', '', 'working', 2, 1, 1, 0, 2, NULL, 0, NULL),
                (4, 1, 'Blocked worker task', '', 'working', 4, 1, 1, 1, 4, NULL, 0, NULL),
                (5, 1, 'Backup held task', '', 'working', 5, 1, 1, 1, 5, NULL, 0, NULL);
             INSERT INTO refusals (member_id, task_id, kind, heading, at_ms, provider_reset_ms, coverage, held_why, told)
                VALUES
                (4, 4, 'usage', 'Usage limit reached', 100, 9000, 'held', 'no_backup', 0),
                (1, NULL, 'credit', 'Out of credit', 120, NULL, 'held', 'no_backup', 1);
             INSERT INTO refusals (member_id, task_id, kind, heading, at_ms, provider_reset_ms, coverage, to_member_id, moved_by, told)
                VALUES (4, 2, 'usage', 'Moved usage', 90, 8000, 'moved', 5, 2, 0);
             INSERT INTO member_cooldowns (member_id, reason, until_ms)
                VALUES (4, 'its quota ran out', 5000);
             INSERT INTO switches (member_id, harness, asked_at_ms, swap)
                VALUES (4, 'pi', 100, 1);
             INSERT INTO pending_handoffs (task_id, from_member, to_member, why, created_at_ms, asked_by, guarded)
                VALUES (4, 4, 6, 'lead move', 100, 2, 1);
             INSERT INTO messages (id, project_id, to_member, from_member, task_id, kind, body, created_at_ms) VALUES
                (1, 1, 2, 1, 1, 'task', 'to the lead', 1),
                (2, 1, 1, 2, 1, 'result', 'from the lead', 2),
                (3, 1, 4, 1, 2, 'task', 'to the worker', 3);
             UPDATE messages SET reply_to = 2 WHERE id = 3;
             INSERT INTO conversations (member_id, task_id, harness, name) VALUES
                (2, 0, 'pi', 'lead-chat'),
                (5, 5, 'pi', 'backup-chat');
             INSERT INTO said (member_id, harness, conversation, who, text, copied_at_ms) VALUES (2, 'pi', 'lead-chat', 'agent', 'hi', 1);
             INSERT INTO project_memory (id, project_id, seq, author_id, author_name, author_role, created_at_ms, origin, scope, kind, topic, summary)
                VALUES (1, 1, 1, 2, 'lead', 'lead', 1, 'save', 'project', 'decision', 'choice', 'keep this note');
             INSERT INTO project_specs (id, project_id, slug, title, created_at_ms, updated_at_ms)
                VALUES (1, 1, 'keep-spec', 'Keep Spec', 1, 1);
             INSERT INTO spec_criteria (spec_id, seq, text, updated_at_ms) VALUES (1, 1, 'Criterion 1', 1);
             INSERT INTO spec_task_links (spec_id, task_id) VALUES (1, 2);
             INSERT INTO spec_memory_links (spec_id, memory_id) VALUES (1, 1);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 46).unwrap();
    }

    let store = Ledger::open(&path).unwrap();
    let conn = store.conn();
    assert_eq!(conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
    assert!(!conn.prepare("PRAGMA foreign_key_check").unwrap().exists([]).unwrap());
    assert_eq!(conn.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0)).unwrap(), "ok");
    let fresh = Ledger::in_memory().unwrap();
    assert_eq!(layout_of(&conn), layout_of(&fresh.conn()), "upgraded 46 DDL must match a fresh store's");
    let count = |sql: &str| conn.query_row(sql, [], |row| row.get::<_, i64>(0)).unwrap();
    assert_eq!(count("SELECT COUNT(*) FROM members WHERE role = 'lead'"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM members WHERE name IN ('w1-b', 'ad1-b') AND left_at_ms IS NOT NULL"), 2);
    assert_eq!(count("SELECT COUNT(*) FROM member_cooldowns"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM switches"), 0);
    assert_eq!(count("SELECT COUNT(*) FROM refusal_provenance WHERE member_id = 4 AND moved_by IS NULL"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM pending_handoffs WHERE task_id = 4 AND asked_by = 0"), 1);
    assert_eq!(count("SELECT COUNT(*) FROM project_memory WHERE author_id IS NULL AND author_name = 'lead'"), 1);
    drop(conn);

    // Active members: chief, w1, ad1, img (leads deleted, worker/advisor backups retired).
    let active: Vec<_> = store.members(1).unwrap().into_iter().map(|m| (m.name, m.tier)).collect();
    assert_eq!(
        active,
        vec![
            ("chief".into(), None),
            ("w1".into(), Some(Tier::Standard)),
            ("ad1".into(), Some(Tier::Complex)),
            ("img".into(), Some(Tier::Standard)),
        ]
    );
    // Worker refusal and Chief standing refusal became active member_blocks incidents; backup's task was cancelled cleanly.
    let block = store.member_block(4).unwrap().expect("worker block preserved across the upgrade");
    assert_eq!((block.task_id, block.provider_reset_ms), (Some(4), Some(9000)));
    let chief_block = store.member_block(1).unwrap().expect("chief standing block preserved across the upgrade");
    assert_eq!((chief_block.task_id, chief_block.told), (None, true));
    assert_eq!(store.task(1).unwrap().unwrap().state, TaskState::Finished);
    assert_eq!(store.task(2).unwrap().unwrap().state, TaskState::Finished);
    assert_eq!(store.task(3).unwrap().unwrap().state, TaskState::Backlog);
    assert_eq!(store.task(5).unwrap().unwrap().state, TaskState::Cancelled);
    assert_eq!(store.specs_list(1, None).unwrap().len(), 1);
    assert_eq!(store.memory_current_for_project(1, 10).unwrap().len(), 1);

    // The copy made before the upgrade holds layout 46 intact.
    let backups = backups_in(tmp.path());
    assert_eq!(backups.len(), 1, "{backups:?}");
    let backup = Connection::open(&backups[0]).unwrap();
    assert_eq!(backup.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), 46);
    assert_eq!(backup.query_row("SELECT COUNT(*) FROM members", [], |row| row.get::<_, i64>(0)).unwrap(), 8);
    drop(store);
    assert!(Ledger::open(&path).is_ok(), "a second open of the upgraded 46 board");
}

#[test]
fn a_layout_46_board_with_backup_of_chief_fails_without_modifying_the_database_or_leaving_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    {
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.execute_batch(layout_sql(46)).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'one', 'One', '/one', 1);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, tier, roles, backup_of) VALUES
                (1, 1, 'chief', 'chief', 'pi', '[]', 'p-1', 1, NULL, '[\"chief\"]', NULL),
                (2, 1, 'chief-b', 'chief', 'pi', '[]', 'p-2', 1, NULL, '[]', 1);",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 46).unwrap();
    }
    let before = std::fs::read(&path).unwrap();
    let err = Ledger::open(&path).err().expect("backup of chief must fail upgrade");
    assert!(err.to_string().contains("chief"), "{err}");
    assert_eq!(std::fs::read(&path).unwrap(), before, "failed upgrade must leave database file untouched");
    let leftovers = backups_in(tmp.path());
    assert!(leftovers.is_empty(), "failed upgrade must not leave backup behind: {leftovers:?}");
}

#[test]
fn departed_backup_keeps_its_own_role_when_primary_is_rehired_as_lead_counsel_or_reviewer() {
    for (rehired_role, rehired_tier) in [("lead", None), ("counsel", None), ("reviewer", Some("complex"))] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.execute_batch(layout_sql(46)).unwrap();
            conn.execute_batch(
                "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'one', 'One', '/one', 1);
                 INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, tier, roles, backup_of, left_at_ms) VALUES
                    (1, 1, 'chief', 'chief', 'pi', '[]', 'p-1', 1, NULL, '[\"chief\"]', NULL, NULL),
                    (2, 1, 'w1', 'worker', 'pi', '[]', 'p-2', 1, 'standard', '[\"worker\"]', NULL, NULL),
                    (3, 1, 'w1-b', 'worker', 'pi', '[]', 'p-3', 1, 'standard', '[]', 2, 50);
                 INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms, given_by, first_given_to)
                    VALUES (1, 1, 'Done by backup', 'brief', 'finished', 3, 1, 2, 1, 3);
                 INSERT INTO messages (id, project_id, to_member, from_member, task_id, kind, body, created_at_ms) VALUES
                    (1, 1, 3, 1, 1, 'task', 'please finish', 1),
                    (2, 1, 1, 3, 1, 'result', 'all done', 2);",
            )
            .unwrap();
            let rehired_roles = format!("[\"{rehired_role}\"]");
            conn.execute(
                "UPDATE members SET role = ?1, roles = ?2, tier = ?3 WHERE id = 2",
                rusqlite::params![rehired_role, rehired_roles, rehired_tier],
            )
            .unwrap();
            conn.pragma_update(None, "user_version", 46).unwrap();
        }
        let store = Ledger::open(&path).unwrap_or_else(|e| panic!("rehire={rehired_role} failed: {e}"));
        let backup = store.member(3).unwrap().expect("departed worker backup must survive");
        assert_eq!(backup.role, MemberRole::Worker, "rehire={rehired_role}");
        assert_eq!(backup.tier, Some(Tier::Standard), "rehire={rehired_role}");
        assert!(backup.left, "rehire={rehired_role}");
        assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(3), "rehire={rehired_role}");
        assert_eq!(store.messages_of(1).unwrap().len(), 2, "rehire={rehired_role}");
        if rehired_role == "lead" {
            assert!(store.member(2).unwrap().is_none(), "rehired lead primary is deleted");
        } else {
            assert!(store.member(2).unwrap().is_some(), "non-lead primary survives");
        }
    }
}

#[test]
fn upgrade_to_48_repairs_stranded_queued_and_waiting_worker_tasks_and_finalizes_lead_handoff_receipts() {
    for from_version in [46_i64, 47_i64] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        {
            let conn = Connection::open(&path).unwrap();
            conn.pragma_update(None, "journal_mode", "WAL").unwrap();
            conn.execute_batch(layout_sql(from_version)).unwrap();
            conn.execute_batch(
                "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'one', 'One', '/one', 1);
                 INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, tier, roles) VALUES
                    (1, 1, 'chief', 'chief', 'pi', '[]', 'p-1', 1, NULL, '[\"chief\"]'),
                    (2, 1, 'lead', 'lead', 'pi', '[]', 'p-2', 1, NULL, '[\"lead\"]'),
                    (3, 1, 'w1', 'worker', 'pi', '[]', 'p-3', 1, 'standard', '[\"worker\"]'),
                    (4, 1, 'w2', 'worker', 'pi', '[]', 'p-4', 1, 'standard', '[\"worker\"]'),
                    (5, 1, 'w3', 'worker', 'pi', '[]', 'p-5', 1, 'standard', '[\"worker\"]');
                 INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms, given_by, first_given_to) VALUES
                    (1, 1, 'Queued from lead', 'Do X carefully', 'queued', 3, 1, 1, 2, 3),
                    (2, 1, 'Waiting unanswered', 'Build Y', 'waiting', 4, 1, 1, 2, 4),
                    (3, 1, 'Waiting unread answer', 'Build Z', 'waiting', 5, 1, 1, 2, 5),
                    (4, 1, 'Lead handoff task', '', 'working', 2, 1, 1, 1, 2);
                 INSERT INTO messages (id, project_id, to_member, from_member, task_id, kind, body, reply_to, created_at_ms, read_at_ms) VALUES
                    (1, 1, 3, 2, 1, 'task', 'T-1: Queued from lead', NULL, 10, NULL),
                    (2, 1, 4, 2, 2, 'task', 'T-2: Waiting unanswered', NULL, 10, 11),
                    (3, 1, 2, 4, 2, 'question', 'Which format for Y?', NULL, 12, 13),
                    (4, 1, 5, 2, 3, 'task', 'T-3: Waiting unread answer', NULL, 10, 11),
                    (5, 1, 2, 5, 3, 'question', 'Which port for Z?', NULL, 12, 13),
                    (6, 1, 5, 2, 3, 'answer', 'Use 8080', 5, 14, NULL);
                 INSERT INTO pending_handoffs (stage_id, task_id, from_member, to_member, why, created_at_ms, asked_by)
                    VALUES (1, 4, 2, 3, 'person move', 20, 0);
                 INSERT INTO operation_receipts (caller_scope, op_id, request_digest, interrupted_json, created_at_ms, state, stage_id)
                    VALUES ('person', 'op-lead-move', 'd1', '{\"interrupted\":true}', 20, 'pending', 1);",
            )
            .unwrap();
            if from_version == 46 {
                conn.execute("UPDATE pending_handoffs SET guarded = 1 WHERE stage_id = 1", []).unwrap();
            }
            conn.pragma_update(None, "user_version", from_version).unwrap();
        }
        let store = Ledger::open(&path).unwrap();
        // 1) Queued task T-1 got a regenerated unread board task dispatch for w1.
        let w1_unread = store.unread_for_member(3).unwrap();
        assert_eq!(w1_unread.len(), 1, "from={from_version}");
        assert_eq!(
            (w1_unread[0].kind, w1_unread[0].task_id, w1_unread[0].from),
            (MessageKind::Task, Some(1), Party::Board)
        );
        assert!(w1_unread[0].body.contains("Do X carefully"), "from={from_version}: {}", w1_unread[0].body);
        // 2) Waiting task T-2's unanswered question was re-homed unread to the person.
        let person_msgs = store.messages_for_person(1).unwrap();
        assert_eq!(person_msgs.len(), 1, "from={from_version}");
        assert_eq!(
            (person_msgs[0].kind, person_msgs[0].task_id, person_msgs[0].from, person_msgs[0].read_at_ms),
            (MessageKind::Question, Some(2), Party::Member(4), None)
        );
        assert_eq!(person_msgs[0].body, "Which format for Y?");
        // 3) Waiting task T-3 (whose unread Lead answer was deleted) got a board answer so w3 unblocks.
        let w3_unread = store.unread_for_member(5).unwrap();
        assert_eq!(w3_unread.len(), 1, "from={from_version}");
        assert_eq!(
            (w3_unread[0].kind, w3_unread[0].task_id, w3_unread[0].from),
            (MessageKind::Answer, Some(3), Party::Board)
        );
        // 4) Pending operation receipt on a Lead-endpoint handoff was finalized rather than cascade-deleted.
        let receipt = store.operation_receipt_get("person", "op-lead-move").unwrap().expect("receipt preserved");
        assert_eq!(receipt.reply_json, "{\"interrupted\":true}");
        assert_eq!(receipt.pending_stage, None);
    }
}

#[test]
fn corrupt_or_incomplete_layouts_and_vacuum_failure_leave_db_and_wal_untouched() {
    let wal_seed = |path: &std::path::Path, from: i64, extra_sql: &str| {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "journal_mode", "WAL").unwrap();
        conn.set_db_config(rusqlite::config::DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true).unwrap();
        conn.execute_batch(layout_sql(from)).unwrap();
        conn.execute_batch(extra_sql).unwrap();
        conn.pragma_update(None, "user_version", from).unwrap();
    };
    let snap = |path: &std::path::Path| {
        let wal = path.with_file_name(format!("{}-wal", path.file_name().unwrap().to_string_lossy()));
        (std::fs::read(path).unwrap(), std::fs::read(&wal).ok())
    };

    for from in 46..SCHEMA_VERSION {
        // 1) Missing required table (`task_checks`)
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        wal_seed(&path, from, "DROP TABLE task_checks;");
        let before = snap(&path);
        assert!(matches!(Ledger::open(&path), Err(LedgerError::Older { found, .. }) if found == from));
        assert_eq!(snap(&path), before, "missing table must not alter db or WAL (from={from})");

        // 2) Missing `host_generation` singleton
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        wal_seed(&path, from, "DELETE FROM host_generation;");
        let before = snap(&path);
        assert!(Ledger::open(&path).is_err());
        assert_eq!(snap(&path), before, "missing host_generation must not alter db or WAL (from={from})");

        // 3) Pre-existing FK violation (orphaned member)
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        wal_seed(
            &path,
            from,
            "PRAGMA foreign_keys = OFF;
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, roles)
                VALUES (1, 999, 'orphan', 'worker', 'pi', '[]', 'p-1', 1, '[\"worker\"]');",
        );
        let before = snap(&path);
        assert!(Ledger::open(&path).is_err());
        assert_eq!(snap(&path), before, "pre-existing FK violation must not alter db or WAL (from={from})");

        // 4) Dropped/renamed columns and non-incrementable host_open counter
        for (label, mutate_sql) in [
            ("drop host_open", "ALTER TABLE host_generation DROP COLUMN host_open;"),
            ("host_open max", "UPDATE host_generation SET host_open = 9223372036854775807 WHERE singleton = 1;"),
            ("drop tasks.result", "ALTER TABLE tasks DROP COLUMN result;"),
            ("drop tasks.brief", "ALTER TABLE tasks DROP COLUMN brief;"),
            ("rename task_checks.target_id", "ALTER TABLE task_checks RENAME COLUMN target_id TO missing;"),
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let path = tmp.path().join("board.sqlite3");
            wal_seed(&path, from, mutate_sql);
            let before = snap(&path);
            assert!(Ledger::open(&path).is_err(), "{label} (from={from}) must fail");
            assert_eq!(snap(&path), before, "{label} (from={from}) must not alter db or WAL");
        }
    }

    // 5) Missing trigger on 47 rejected cleanly without altering DB or WAL
    {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        wal_seed(&path, 47, "DROP TRIGGER member_block_work_changed;");
        let before = snap(&path);
        assert!(matches!(Ledger::open(&path), Err(LedgerError::Older { found: 47, .. })));
        assert_eq!(snap(&path), before, "missing trigger on 47 must not alter db or WAL");
    }

    // 6) Large 46 board with valid backups followed by a late unsupported chief backup:
    //    preflight rejects before any SQL writes, leaving DB and WAL byte-for-byte identical.
    {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let mut seed = String::from(
            "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'one', 'One', '/one', 1);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, tier, roles, backup_of) VALUES
                (1, 1, 'chief', 'chief', 'pi', '[]', 'p-1', 1, NULL, '[\"chief\"]', NULL),
                (2, 1, 'w1', 'worker', 'pi', '[]', 'p-2', 1, 'standard', '[\"worker\"]', NULL);",
        );
        for i in 3..=40 {
            seed.push_str(&format!(
                "INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, tier, roles, backup_of) \
                 VALUES ({i}, 1, 'b{i}', 'worker', 'pi', '[]', 'p-{i}', 1, 'standard', '[]', 2);"
            ));
        }
        seed.push_str(
            "INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, tier, roles, backup_of) \
             VALUES (99, 1, 'bad-chief-b', 'chief', 'pi', '[]', 'p-99', 1, NULL, '[]', 1);",
        );
        wal_seed(&path, 46, &seed);
        let before = snap(&path);
        assert!(Ledger::open(&path).is_err());
        assert_eq!(snap(&path), before, "late unsupported backup must not spill WAL frames");
    }

    // 7) VACUUM INTO failure on overly long filename leaves original DB, WAL, and staging dir clean
    #[cfg(unix)]
    {
        let tmp = tempfile::tempdir().unwrap();
        let long_name = format!("{}.sqlite3", "b".repeat(234));
        let path = tmp.path().join(long_name);
        wal_seed(&path, 46, "");
        let before = snap(&path);
        assert!(Ledger::open(&path).is_err());
        assert_eq!(snap(&path), before, "VACUUM INTO failure must not checkpoint WAL or alter DB");
        let stage_leftovers: Vec<_> = std::fs::read_dir(tmp.path())
            .unwrap()
            .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
            .filter(|name| name.contains("-stage-"))
            .collect();
        assert!(stage_leftovers.is_empty(), "no staging leftovers: {stage_leftovers:?}");
    }
}

fn seed_work(store: &Ledger) {
    store.project_add("one", "One", "/one", 1).unwrap();
    let worker = NewMember { tier: Some(Tier::Standard), ..member(1, "w1", MemberRole::Worker, "p-1") };
    store.member_add(&worker, 1).unwrap();
    for title in ["In hand", "Written first", "Written second"] {
        let task = store.task_add(1, title, "", 1).unwrap();
        store.task_set_assignee(task.id, Some(1), 1).unwrap();
    }
    store.task_set_state(1, TaskState::Working, 1).unwrap();
    store.task_line_up(3, 2).unwrap();
    store.task_line_up(2, 3).unwrap();
    store
        .message_add(
            &NewMessage {
                project_id: 1,
                to: Party::Member(1),
                from: Party::Board,
                task_id: Some(1),
                kind: MessageKind::Task,
                body: "T-1: In hand",
                reply_to: None,
                subject_member_id: None,
            },
            1,
        )
        .unwrap();
}

#[test]
fn cooldowns_and_queued_work_survive_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    seed_work(&store);
    store.member_set_stopped(1, true).unwrap();
    let fixture: std::collections::BTreeMap<String, Vec<String>> =
        serde_json::from_str(include_str!("../tests/fixtures/quota-holds.json")).unwrap();
    let active = &fixture["keep_active"];
    assert_eq!(active.len(), 62);
    for (i, reason) in active.iter().enumerate() {
        let id = (i + 1) as i64;
        if id > 1 {
            let name = format!("w{id}");
            store.member_add(&member(1, &name, MemberRole::Worker, &name), 1).unwrap();
        }
        store.member_cooldown_set(id, 4_000_000_000_000 + id as u64, reason).unwrap();
    }
    store.operation_receipt_put("scope", "op", "digest", "old reply", 13).unwrap();
    drop(store);
    let permissions = std::fs::metadata(&path).unwrap().permissions();
    for open in 2..=3 {
        let store = Ledger::open(&path).unwrap();
        assert_eq!(store.host_open(), open);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions(), permissions);
        for (i, reason) in active.iter().enumerate() {
            let id = (i + 1) as i64;
            let rest = store.member_cooldown_active(id, 0).unwrap().unwrap();
            assert_eq!((&rest.reason, rest.until_ms), (reason, 4_000_000_000_000 + id as u64));
        }
        let worker = store.member_by_pass("p-1").unwrap().unwrap();
        assert!(worker.stopped);
        assert_eq!(store.open_task_of(1).unwrap().unwrap().title, "In hand");
        assert_eq!(store.lined_for(1).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), [3, 2]);
        assert_eq!(store.unread_for_member(1).unwrap()[0].body, "T-1: In hand");
        assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
        let receipt = store.operation_receipt_get("scope", "op").unwrap().unwrap();
        assert_eq!(receipt.request_digest, "digest");
        assert_eq!(receipt.reply_json, "old reply");
        assert_eq!((receipt.created_at_ms, receipt.pending_stage), (13, None));
    }
}

#[test]
fn quota_holds_mixed_wakes_expiry_and_exact_durations() {
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("one", "One", "/one", 0).unwrap();
    let other = store.project_add("two", "Two", "/two", 0).unwrap();
    let task = store.task_add(project.id, "lined", "", 0).unwrap();
    store.task_set_state(task.id, TaskState::Lined, 0).unwrap();
    for (id, reason) in [(5, "model unavailable or moved"), (6, "repeated harness errors"), (7, "unknown")] {
        let name = format!("w{id}");
        let m = store.member_add(&member(project.id, &name, MemberRole::Worker, &name), 0).unwrap();
        store.member_cooldown_set(m.id, 100 + id, reason).unwrap();
    }
    let idle = store.member_add(&member(other.id, "idle", MemberRole::Worker, "idle"), 0).unwrap();
    store.member_cooldown_set(idle.id, 103, "unknown").unwrap();
    // The project with no lined work wakes nothing.
    for (now, next) in [(0, Some(105)), (105, Some(106)), (106, Some(107)), (107, None)] {
        assert_eq!(store.cooldown_holding_work_until(now).unwrap(), next);
    }
    assert!(store.member_cooldown_active(1, 104).unwrap().is_some());
    assert!(store.member_cooldown_active(1, 105).unwrap().is_none());
}

/// Compare the complete schema, including constraints, across reopens.
fn layout_of(conn: &Connection) -> Vec<String> {
    let said = |sql: String| {
        let line = sql.split_whitespace().collect::<Vec<_>>().join(" ");
        line.replace(" ,", ",").replace(" )", ")").replace("( ", "(")
    };
    conn.prepare("SELECT sql FROM sqlite_schema WHERE sql IS NOT NULL ORDER BY type, name")
        .unwrap()
        .query_map([], |row| row.get(0).map(said))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// The rows of each table, each by the names of its columns.
type Rows = BTreeMap<String, Vec<BTreeMap<String, rusqlite::types::Value>>>;

/// Every row of every table, the store's counters (`sqlite_sequence`) with them, in rowid order:
/// all but `host_generation`, which each open moves on.
fn rows_of(conn: &Connection) -> Rows {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name != 'host_generation'")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    tables
        .into_iter()
        .map(|table| {
            let mut rows = conn.prepare(&format!("SELECT * FROM {table} ORDER BY rowid")).unwrap();
            let columns: Vec<String> = rows.column_names().into_iter().map(str::to_owned).collect();
            let rows = rows
                .query_map([], |row| columns.iter().map(|name| Ok((name.clone(), row.get(name.as_str())?))).collect())
                .unwrap()
                .map(Result::unwrap)
                .collect();
            (table, rows)
        })
        .collect()
}

/// The schema of a store as the build of that layout made it.
fn layout_sql(layout: i64) -> &'static str {
    match layout {
        46 => include_str!("../tests/fixtures/layout-46.sql"),
        47 => include_str!("../tests/fixtures/layout-47.sql"),
        48 => include_str!("../tests/fixtures/layout-48.sql"),
        49 => include_str!("../tests/fixtures/layout-49.sql"),
        50 => include_str!("../tests/fixtures/layout-50.sql"),
        51 => include_str!("../tests/fixtures/layout-51.sql"),
        52 => include_str!("../tests/fixtures/layout-52.sql"),
        53 => include_str!("../tests/fixtures/layout-53.sql"),
        54 => include_str!("../tests/fixtures/layout-54.sql"),
        _ => unreachable!("no fixture of layout {layout}"),
    }
}

/// An empty store at `path`, as the build of `layout` made it.
fn store_at(path: &std::path::Path, layout: i64) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(layout_sql(layout)).unwrap();
    conn.pragma_update(None, "user_version", layout).unwrap();
}

/// The copies an upgrade to the current layout made beside `board.sqlite3` in `dir`.
fn backups_in(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let named = format!("board.sqlite3.pre-{SCHEMA_VERSION}-");
    let files = std::fs::read_dir(dir).unwrap().map(|entry| entry.unwrap().path());
    files.filter(|path| path.file_name().unwrap().to_string_lossy().starts_with(&named)).collect()
}

/// What makes each project of a layout 53 store, written down without one, a workspace's only thread.
const A_WORKSPACE_EACH: &str =
    "INSERT INTO workspaces (id, name) SELECT id, name FROM projects; UPDATE projects SET workspace_id = id;";

/// Holds an upgraded store to a new one's schema and to the rows it had: every one is there with its
/// values, and beside them is only a workspace for each project, of its id and name. The host's rules
/// alone are not there: each project has them, and of no conversation is it known what it was given.
fn assert_upgraded_whole(conn: &Connection, before: &Rows, from: i64) {
    assert_eq!(conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
    assert_eq!(layout_of(conn), layout_of(&Ledger::in_memory().unwrap().conn()), "from {from}");
    assert!(!conn.prepare("PRAGMA foreign_key_check").unwrap().exists([]).unwrap(), "from {from}");
    let mut after = rows_of(conn);
    let saved = |key: &str| rusqlite::types::Value::Text(key.to_owned());
    let mut before = before.clone();
    let (mut host_rules, settings) =
        before["app_settings"].iter().cloned().partition::<Vec<_>, _>(|row| row["key"] == saved("global_rules"));
    before.insert("app_settings".to_owned(), settings);
    let host_rules = host_rules.pop().map_or(rusqlite::types::Value::Null, |row| row["value"].clone());
    for project in &after["projects"] {
        assert_eq!(project["rules"], host_rules, "from {from}");
    }
    for conversation in &after["conversations"] {
        for column in ["acked_role_rev", "acked_rules_rev"] {
            assert_eq!(conversation[column], rusqlite::types::Value::Null, "from {from}: {column}");
        }
    }
    let workspaces = after["workspaces"].clone();
    if !before.contains_key("workspaces") {
        after.remove("workspaces");
    }
    assert_eq!(workspaces.len(), after["projects"].len(), "from {from}");
    for (workspace, project) in workspaces.iter().zip(&after["projects"]) {
        assert_eq!((&workspace["id"], &workspace["name"]), (&project["id"], &project["name"]), "from {from}");
        assert_eq!(project["workspace_id"], project["id"], "from {from}");
        assert_eq!(project["forked_from_id"], rusqlite::types::Value::Null, "from {from}");
    }
    // Each project has a store of its own, with its memory and its specs; no id of one is a project's gone.
    let stores = after.remove("project_stores").unwrap();
    assert_eq!(stores.len(), after["projects"].len(), "from {from}");
    for (store, project) in stores.iter().zip(&after["projects"]) {
        assert_eq!((&store["id"], &project["store_id"]), (&project["id"], &project["id"]), "from {from}");
    }
    for entry in &after["project_memory"] {
        assert_eq!(
            (&entry["store_id"], &entry["origin_thread"]),
            (&entry["project_id"], &rusqlite::types::Value::Null)
        );
    }
    for spec in after.get_mut("project_specs").unwrap() {
        let store = spec.remove("store_id").unwrap();
        assert_eq!(spec.insert("project_id".to_owned(), store), None, "from {from}");
        assert_eq!(spec["revision"], rusqlite::types::Value::Integer(1), "from {from}");
    }
    for one in &after["earlier_conversations"] {
        assert_eq!(
            (&one["frozen"], &one["origin_thread"]),
            (&rusqlite::types::Value::Integer(0), &rusqlite::types::Value::Null)
        );
    }
    // Copying nothing into a new table gives it a counter at 0: no id was given out.
    let counters = after.get_mut("sqlite_sequence").unwrap();
    counters.retain(|counter| counter["name"] != saved("project_stores"));
    let by_name = |rows: &mut Vec<BTreeMap<String, _>>| rows.sort_by_key(|row| format!("{:?}", row["name"]));
    by_name(counters);
    by_name(before.get_mut("sqlite_sequence").unwrap());
    counters.retain(|counter| counter["seq"] != rusqlite::types::Value::Integer(0));
    for (table, rows) in &mut after {
        let were = before.get(table).map(Vec::as_slice).unwrap_or_default();
        assert_eq!(rows.len(), were.len(), "from {from}: {table}");
        for (row, was) in rows.iter_mut().zip(were) {
            row.retain(|column, _| was.contains_key(column));
            let kept: BTreeMap<_, _> = was.clone().into_iter().filter(|(column, _)| row.contains_key(column)).collect();
            assert_eq!(*row, kept, "from {from}: {table}");
        }
    }
    for (table, were) in &before {
        assert!(after.contains_key(table) || were.is_empty(), "from {from}: {table} went with its rows");
    }
}

/// The specs settings an earlier build saved are still read, each field the project's own before the
/// host's, and the variant they carry is passed over.
#[test]
fn saved_specs_settings_are_read_the_projects_own_before_the_hosts() {
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("alpha", "Alpha", "/work/alpha", 1).unwrap();
    let specs = || {
        let project = store.project(project.id).unwrap().unwrap();
        let effective = store.effective_specs(&project).unwrap();
        (effective.on, effective.folder)
    };
    assert_eq!(specs(), (false, ".specs".to_owned()), "none saved");

    let host = r#"{"on":true,"folder":"docs/specs","variant":"tdd-html"}"#;
    store.conn().execute("INSERT INTO app_settings (key, value) VALUES ('specs', ?1)", [host]).unwrap();
    assert_eq!(specs(), (true, "docs/specs".to_owned()), "the host's");

    store.conn().execute("UPDATE projects SET specs_on = 0, specs_variant = 'core-html'", []).unwrap();
    assert_eq!(specs(), (false, "docs/specs".to_owned()));
    store.project_specs_set(project.id, None, Some("notes")).unwrap();
    assert_eq!(specs(), (true, "notes".to_owned()));
}

#[test]
fn removing_one_project_preserves_the_other_board_in_the_same_folder() {
    let store = Ledger::in_memory().unwrap();
    let first = store.project_add("alpha", "Alpha", "/work/shared", 1).unwrap();
    let chief = store.member_add(&member(first.id, "chief", MemberRole::Chief, "p-chief"), 1).unwrap();
    store.task_add(first.id, "Original task", "", 1).unwrap();
    store.conversation_set(chief.id, None, "pi", "original", 1).unwrap();
    store.run_grant_issue("original", chief.id, None, 1, 1).unwrap();
    let (_, counsel) = a_consensus_round(&store, first.id, "p-first-c1");
    let (routine, _) = a_routine_run(&store, first.id, counsel.id);
    assert!(store.conn().execute("UPDATE projects SET specs_variant = 'bogus'", []).is_err());
    // The folder of a project now holds another, with its own short name and a Chief of the
    // same name; a short name is still its project's alone.
    let twin = store.project_add("alpha-2", "Alpha again", "/work/shared", 100).unwrap();
    assert_eq!((twin.id, twin.dir.as_str()), (2, "/work/shared"));
    assert!(store.project_add("alpha", "Not again", "/work/elsewhere", 101).is_err());
    let twin_chief = store.member_add(&member(twin.id, "chief", MemberRole::Chief, "p-twin-chief"), 102).unwrap();
    let twin_task = store.task_add(twin.id, "Twin task", "Beside the first", 103).unwrap();
    let twin_note = NewMessage {
        project_id: twin.id,
        to: Party::Member(twin_chief.id),
        from: Party::Person,
        task_id: Some(twin_task.id),
        kind: MessageKind::Note,
        body: "For the twin's Chief.",
        reply_to: None,
        subject_member_id: None,
    };
    let twin_note = store.message_add(&twin_note, 104).unwrap();
    store.conversation_set(twin_chief.id, None, "pi", "twin", 1).unwrap();
    store.run_grant_issue("twin", twin_chief.id, None, 1, 1).unwrap();
    let (twin_round, twin_counsel) = a_consensus_round(&store, twin.id, "p-twin-c1");
    let (twin_routine, twin_run) = a_routine_run(&store, twin.id, twin_counsel.id);
    store.project_remove(first.id).unwrap();
    assert_eq!(store.projects().unwrap(), std::slice::from_ref(&twin));
    assert_eq!(store.members(twin.id).unwrap(), [twin_chief.clone(), twin_counsel]);
    assert_eq!(store.consensus_rounds(twin.id).unwrap().last(), Some(&twin_round));
    assert_eq!(store.consensus_entries(twin_round.id).unwrap().len(), 1);
    assert_eq!(store.routines(twin.id).unwrap(), [twin_routine]);
    assert_eq!(store.routine_runs_open().unwrap(), [twin_run]);
    assert_eq!(store.routine(routine.id).unwrap(), None);
    assert_eq!(
        store.tasks(twin.id).unwrap().iter().map(|t| (t.id, t.title.as_str())).collect::<Vec<_>>(),
        [(twin_task.id, "Twin task")]
    );
    assert_eq!(store.messages_of(twin.id).unwrap(), std::slice::from_ref(&twin_note));
    assert_eq!(store.unread_for_member(twin_chief.id).unwrap(), [twin_note]);
    let conn = store.conn();
    let column = |sql: &str| -> Vec<String> {
        conn.prepare(sql).unwrap().query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
    };
    for table in ["members", "tasks", "messages", "consensus_rounds", "project_routines"] {
        assert!(column(&format!("SELECT id FROM {table} WHERE project_id = 1")).is_empty(), "{table}");
    }
    // What hung off its members and tasks went with them.
    assert_eq!(column("SELECT token FROM run_grants"), ["twin"]);
    assert_eq!(column("SELECT name FROM conversations"), ["twin"]);
    assert_eq!(conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
}

/// A deleted task is named by its history alone (`archived_task_id`): its messages and its
/// earlier conversation read as about it there, as before it was deleted, and a page by its id
/// finds them, a page at a time, in its own project only. What is still to deliver, read or
/// answer names no task, and finds none of them by its id.
#[test]
fn a_deleted_task_is_named_by_its_history_alone() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("p", "P", "/work/p", 1).unwrap();
    let other = ledger.project_add("q", "Q", "/work/q", 1).unwrap();
    let chief = ledger.member_add(&member(project.id, "chief", MemberRole::Chief, "p-chief"), 2).unwrap();
    let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "p-w1"), 2).unwrap();
    let task = ledger.task_add(project.id, "Review", "Ask first", 3).unwrap();
    let kept = ledger.task_add(project.id, "Kept", "Stays", 3).unwrap();
    let (chief_, worker_) = (Party::Member(chief.id), Party::Member(worker.id));
    let say = |to, from, task_id, kind, body: &str, reply_to| {
        let new =
            NewMessage { project_id: project.id, to, from, task_id, kind, body, reply_to, subject_member_id: None };
        ledger.message_add(&new, 4).unwrap()
    };
    let given = say(worker_, chief_, Some(task.id), MessageKind::Task, "Review", None);
    let question = say(chief_, worker_, Some(task.id), MessageKind::Question, "May I proceed?", None);
    // The approval: its text names no task.
    let answer = say(worker_, chief_, Some(task.id), MessageKind::Answer, "Approved.", Some(question.id));
    let result = say(chief_, worker_, Some(task.id), MessageKind::Result, "Review complete", None);
    let elsewhere = say(Party::Person, chief_, Some(kept.id), MessageKind::Note, "About the kept task", None);
    let ids: Vec<i64> = [&given, &question, &answer, &result, &elsewhere].iter().map(|m| m.id).collect();
    ledger.mark_read(&ids, 5).unwrap();
    let conversation = EarlierConversation {
        harness: "pi".to_owned(),
        name: Some("conv-review".to_owned()),
        model: None,
        effort: None,
        began_at_ms: Some(4),
        ended_at_ms: 6,
        cut: false,
        task_id: Some(task.id),
        origin_thread: None,
    };
    ledger.earlier_conversation_add(worker.id, &conversation).unwrap();
    let history = ledger.history_of(project.id).unwrap();
    assert_eq!(history, ledger.messages_of(project.id).unwrap(), "the same while the task is on the board");

    ledger.task_delete(task.id, 7).unwrap();
    assert_eq!(ledger.history_of(project.id).unwrap(), history, "read as before the task was deleted");
    let page = |project: i64, before, limit| -> Vec<i64> {
        ledger.history_page(project, Some(task.id), before, limit).unwrap().iter().map(|m| m.id).collect()
    };
    assert_eq!(page(project.id, None, 10), [result.id, answer.id, question.id, given.id]);
    assert_eq!(page(project.id, None, 2), [result.id, answer.id]);
    assert_eq!(page(project.id, Some(answer.id), 2), [question.id, given.id]);
    assert!(page(other.id, None, 10).is_empty(), "another project's history by the same id");
    let approval = ledger.history_message(answer.id).unwrap().unwrap();
    assert_eq!((approval.task_id, approval.reply_to), (Some(task.id), Some(question.id)));
    assert_eq!(ledger.history_earlier_conversations(worker.id).unwrap(), std::slice::from_ref(&conversation));
    // Unfiltered, both tasks' messages, each about its own.
    let unfiltered = ledger.history_page(project.id, None, None, 10).unwrap();
    assert_eq!(unfiltered.iter().map(|m| m.task_id).collect::<Vec<_>>()[..2], [Some(kept.id), Some(task.id)]);

    // What is still to deliver, read or answer: about no task, and nothing found by its id.
    assert_eq!(ledger.message(answer.id).unwrap().unwrap().task_id, None);
    let live: Vec<Option<i64>> = ledger.messages_of(project.id).unwrap().iter().map(|m| m.task_id).collect();
    assert_eq!(live, [None, None, None, None, Some(kept.id)]);
    assert!(ledger.task_messages(task.id).unwrap().is_empty());
    assert!(ledger.unanswered_questions_on_task(task.id).unwrap().is_empty());
    assert!(ledger.question_closed(question.id).unwrap());
    assert_eq!(
        ledger.earlier_conversations(worker.id).unwrap(),
        [EarlierConversation { task_id: None, ..conversation }]
    );
    assert_eq!(ledger.earlier_conversation_for_task(worker.id, task.id, "pi").unwrap(), None);
    let conn = ledger.conn();
    assert_eq!(conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
    // A page by task is read by its index.
    let plan: String = conn
        .query_row(
            "EXPLAIN QUERY PLAN SELECT id FROM messages \
             WHERE project_id = ?1 AND coalesce(task_id, archived_task_id) = ?2 ORDER BY id DESC LIMIT 2",
            [project.id, task.id],
            |row| row.get(3),
        )
        .unwrap();
    assert!(plan.contains("messages_of_project_task"), "{plan}");
}

fn said(who: Sayer, text: &str, at_ms: Option<u64>) -> SaidLine {
    SaidLine { id: 0, who, text: text.to_owned(), at_ms }
}

/// A store with a chief, and a copy of its conversation `c1` on pi.
fn a_chief() -> (Ledger, i64) {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
    let chief = ledger.member_add(&member(project.id, "chief", MemberRole::Chief, "pass-c"), 1).unwrap();
    (ledger, chief.id)
}

fn copy<'a>(member_id: i64, lines: Option<&'a [SaidLine]>, from_start: bool, missing: Option<&'a str>) -> SaidCopy<'a> {
    SaidCopy { member_id, harness: "pi", conversation: "c1", lines, from_start, missing }
}

fn words(ledger: &Ledger, member_id: i64) -> Vec<String> {
    ledger.said_of(member_id).unwrap().iter().flat_map(|one| one.lines.iter().map(|line| line.text.clone())).collect()
}

#[test]
fn a_conversation_copied_again_keeps_each_line_once_a_line_said_twice_twice_and_a_reply_that_grew_grown() {
    let (ledger, chief) = a_chief();
    let first = [
        said(Sayer::Person, "Shall we call it quill?", None),
        said(Sayer::Agent, "Yes", None),
        said(Sayer::Person, "yes", None),
        said(Sayer::Person, "yes", None),
        said(Sayer::Agent, "Quill it is, with", Some(5)),
    ];
    assert_eq!(ledger.said_copy(&copy(chief, Some(&first), true, None), 10).unwrap(), 5);
    assert_eq!(
        ledger.said_copy(&copy(chief, Some(&first), true, None), 11).unwrap(),
        0,
        "nothing new, nothing doubled"
    );
    let mut grown = first.to_vec();
    grown[4].text = "Quill it is, with tests first.".to_owned();
    grown.push(said(Sayer::Person, "Good.", Some(6)));
    assert_eq!(ledger.said_copy(&copy(chief, Some(&grown), true, None), 12).unwrap(), 2);
    assert_eq!(
        words(&ledger, chief),
        ["Shall we call it quill?", "Yes", "yes", "yes", "Quill it is, with tests first.", "Good."]
    );
    let kept = ledger.said_of(chief).unwrap();
    assert_eq!((kept.len(), kept[0].copied_at_ms, kept[0].missing.as_deref()), (1, Some(12), None));
    assert_eq!(kept[0].lines[5].who, Sayer::Person);
}

#[test]
fn a_record_rewritten_or_shortened_keeps_what_was_copied_of_it_and_adds_what_it_says_now_after() {
    let (ledger, chief) = a_chief();
    let first = [said(Sayer::Person, "We decided: Postgres.", Some(1)), said(Sayer::Agent, "Noted.", Some(2))];
    ledger.said_copy(&copy(chief, Some(&first), true, None), 10).unwrap();
    // The harness rewrote its record (a conversation taken up again): a different second line.
    let rewritten = [
        said(Sayer::Person, "We decided: Postgres.", Some(1)),
        said(Sayer::Summary, "The person chose Postgres.", Some(3)),
    ];
    assert_eq!(ledger.said_copy(&copy(chief, Some(&rewritten), true, None), 11).unwrap(), 1);
    assert_eq!(words(&ledger, chief), ["We decided: Postgres.", "Noted.", "The person chose Postgres."]);
    // Shortened to its first line: nothing is lost, and a line at a freed place is new.
    ledger.said_copy(&copy(chief, Some(&rewritten[..1]), true, None), 12).unwrap();
    let after = [said(Sayer::Person, "We decided: Postgres.", Some(1)), said(Sayer::Agent, "Again.", Some(4))];
    assert_eq!(ledger.said_copy(&copy(chief, Some(&after), true, None), 13).unwrap(), 1);
    assert_eq!(words(&ledger, chief), ["We decided: Postgres.", "Noted.", "The person chose Postgres.", "Again."]);
}

/// The agent's tool calls and its reasoning are kept as such, an unreadable reasoning with
/// no words; a line whose kind a later build added is read past by this one.
#[test]
fn a_tool_call_and_reasoning_are_kept_as_such_and_a_kind_unknown_here_is_read_past() {
    let (ledger, chief) = a_chief();
    let lines = [
        said(Sayer::Person, "Read the notes.", Some(1)),
        said(Sayer::Reasoning, "", Some(2)),
        said(Sayer::Reasoning, "Read them first.", Some(3)),
        said(Sayer::Tool, "Read file_path: notes.txt", Some(4)),
        said(Sayer::Agent, "Read.", Some(5)),
    ];
    assert_eq!(ledger.said_copy(&copy(chief, Some(&lines), true, None), 10).unwrap(), 5);
    let stored = ledger.said_of(chief).unwrap();
    assert!(stored[0].lines.iter().all(|l| l.id > 0), "durable SQLite row ids populated");
    let stripped: Vec<SaidLine> = stored[0].lines.iter().map(|l| SaidLine { id: 0, ..l.clone() }).collect();
    assert_eq!(stripped, lines);
    assert_eq!(ledger.said_copy(&copy(chief, Some(&lines), true, None), 11).unwrap(), 0);
    ledger
        .conn()
        .execute(
            "INSERT INTO said (member_id, harness, conversation, place, who, text, at_ms, copied_at_ms)
             VALUES (?1, 'pi', 'c1', 5, 'a-later-kind', 'x', 6, 12)",
            [chief],
        )
        .unwrap();
    let after: Vec<SaidLine> =
        ledger.said_of(chief).unwrap()[0].lines.iter().map(|l| SaidLine { id: 0, ..l.clone() }).collect();
    assert_eq!(after, lines);
}

/// A harness that rewrites one reply in place (Muse Code keeps a message's latest words at
/// its first place), or puts a line in before others: the old words are kept once, and the
/// lines after it, the same, are not kept twice.
#[test]
fn a_reply_rewritten_in_the_middle_keeps_its_old_words_once_and_the_lines_after_it_once() {
    let (ledger, chief) = a_chief();
    let first = [
        said(Sayer::Person, "Pick a name.", Some(1)),
        said(Sayer::Agent, "Quill, I think.", Some(2)),
        said(Sayer::Person, "Agreed.", Some(3)),
        said(Sayer::Agent, "Done.", Some(4)),
    ];
    ledger.said_copy(&copy(chief, Some(&first), true, None), 10).unwrap();
    let mut rewritten = first.clone();
    rewritten[1] = said(Sayer::Agent, "Plume.", Some(5));
    assert_eq!(ledger.said_copy(&copy(chief, Some(&rewritten), true, None), 11).unwrap(), 1);
    assert_eq!(words(&ledger, chief), ["Pick a name.", "Quill, I think.", "Agreed.", "Done.", "Plume."]);
    // Copied again, nothing changes; a line put in before the others moves them, and they
    // are still kept once.
    assert_eq!(ledger.said_copy(&copy(chief, Some(&rewritten), true, None), 12).unwrap(), 0);
    let mut put_in = rewritten.to_vec();
    put_in.insert(1, said(Sayer::Summary, "The person wants a name.", Some(6)));
    assert_eq!(ledger.said_copy(&copy(chief, Some(&put_in), true, None), 13).unwrap(), 1);
    assert_eq!(
        words(&ledger, chief),
        ["Pick a name.", "Quill, I think.", "Agreed.", "Done.", "Plume.", "The person wants a name."]
    );
    assert_eq!(ledger.said_copy(&copy(chief, Some(&put_in), true, None), 14).unwrap(), 0);
}

/// A line an earlier build kept with a value masked (`BFR-09`), that the record still says, is
/// healed in place, its id and order kept; one that says something else, or is another's, or of
/// another time, is not, and is kept as it was beside the new one.
#[test]
fn a_line_kept_masked_by_an_earlier_build_is_healed_in_place_where_the_record_still_says_it() {
    let (ledger, chief) = a_chief();
    let first = [
        said(Sayer::Person, "Keep commit [masked], not 749471d.", Some(1)),
        said(Sayer::Agent, "Its id is [masked]; key [masked] gone.", Some(2)),
        said(Sayer::Agent, "Done.", Some(3)),
    ];
    ledger.said_copy(&copy(chief, Some(&first), true, None), 10).unwrap();
    let ids = |ledger: &Ledger| ledger.said_of(chief).unwrap()[0].lines.iter().map(|l| l.id).collect::<Vec<_>>();
    let before = ids(&ledger);
    let now = [
        said(Sayer::Person, "Keep commit 749471d0c3d2e1f4a5b6c7d8e9f0a1b2c3d4e5f6, not 749471d.", Some(1)),
        said(Sayer::Agent, "Its id is 019a7c2e-4b1d-7f3a; key sk-live-abc gone.", Some(2)),
        said(Sayer::Agent, "Done.", Some(3)),
    ];
    assert_eq!(ledger.said_copy(&copy(chief, Some(&now), true, None), 11).unwrap(), 2);
    assert_eq!(ids(&ledger), before, "healed in place: same rows, same order");
    let texts: Vec<String> = now.iter().map(|line| line.text.clone()).collect();
    assert_eq!(words(&ledger, chief), texts);
    assert_eq!(ledger.said_copy(&copy(chief, Some(&now), true, None), 12).unwrap(), 0);

    // Not healed: other words around the mask, another sayer, another time.
    for (kept, read) in [
        (
            said(Sayer::Person, "Keep [masked] now.", Some(1)),
            said(Sayer::Person, "Drop 749471d0c3d2e1f4a5b6c7d8e9f0a1b2c3d4e5f6 now.", Some(1)),
        ),
        (said(Sayer::Person, "Keep [masked] now.", Some(1)), said(Sayer::Agent, "Keep abc now.", Some(1))),
        (said(Sayer::Person, "Keep [masked] now.", Some(1)), said(Sayer::Person, "Keep abc now.", Some(9))),
    ] {
        let (ledger, chief) = a_chief();
        ledger.said_copy(&copy(chief, Some(std::slice::from_ref(&kept)), true, None), 10).unwrap();
        assert_eq!(ledger.said_copy(&copy(chief, Some(std::slice::from_ref(&read)), true, None), 11).unwrap(), 1);
        assert_eq!(words(&ledger, chief), [kept.text.clone(), read.text.clone()], "{read:?}");
    }
}

/// A line kept masked by an earlier build is healed in place, its id and order kept, though a
/// line before it changed its form and set the rest apart (`BFR-09`): a tool call's argument
/// kept cut short, then a person's line that names a commit. The tool call's old form is kept
/// beside its new one; the person's line is not added again at the end.
#[test]
fn a_line_kept_masked_after_a_line_that_changed_its_form_is_healed_in_place_and_not_added_again() {
    let (ledger, chief) = a_chief();
    let sha = "749471d0c3d2e1f4a5b6c7d8e9f0a1b2c3d4e5f6";
    let first = [
        said(Sayer::Tool, "Bash command: git show [masked] --stat…", Some(1)),
        said(Sayer::Person, "Ship [masked].", Some(2)),
        said(Sayer::Agent, "Done.", Some(3)),
    ];
    ledger.said_copy(&copy(chief, Some(&first), true, None), 10).unwrap();
    let ids = |ledger: &Ledger| ledger.said_of(chief).unwrap()[0].lines.iter().map(|l| l.id).collect::<Vec<_>>();
    let before = ids(&ledger);
    let now = [
        said(Sayer::Tool, &format!("Bash command: git show {sha} --stat --format=%H"), Some(1)),
        said(Sayer::Person, &format!("Ship {sha}."), Some(2)),
        said(Sayer::Agent, "Done.", Some(3)),
    ];
    // The tool call's new form added; the person's line healed.
    assert_eq!(ledger.said_copy(&copy(chief, Some(&now), true, None), 11).unwrap(), 2);
    let after = ids(&ledger);
    assert_eq!(after[..3], before[..], "the rows kept, in their order");
    assert_eq!(after.len(), 4);
    assert_eq!(
        words(&ledger, chief),
        [first[0].text.clone(), now[1].text.clone(), now[2].text.clone(), now[0].text.clone()]
    );
    assert_eq!(ledger.said_copy(&copy(chief, Some(&now), true, None), 12).unwrap(), 0);
    assert_eq!(ids(&ledger), after);
}

#[test]
fn a_record_read_only_at_its_end_adds_the_lines_not_kept_yet_and_says_what_is_missing() {
    let (ledger, chief) = a_chief();
    let start = [said(Sayer::Person, "First.", Some(1)), said(Sayer::Agent, "One.", Some(2))];
    ledger.said_copy(&copy(chief, Some(&start), true, None), 10).unwrap();
    let end = [said(Sayer::Agent, "One.", Some(2)), said(Sayer::Person, "Then.", Some(3))];
    let why = "its record is larger than 64 MiB: only its last 64 MiB was read";
    assert_eq!(ledger.said_copy(&copy(chief, Some(&end), false, Some(why)), 11).unwrap(), 1);
    assert_eq!(words(&ledger, chief), ["First.", "One.", "Then."]);
    assert_eq!(ledger.said_of(chief).unwrap()[0].missing.as_deref(), Some(why));
}

#[test]
fn a_record_that_cannot_be_read_leaves_what_was_copied_and_says_why() {
    let (ledger, chief) = a_chief();
    let lines = [said(Sayer::Person, "Keep this.", Some(1))];
    ledger.said_copy(&copy(chief, Some(&lines), true, None), 10).unwrap();
    let why = "its record was not found under /home/me/.pi/agent/sessions";
    assert_eq!(ledger.said_copy(&copy(chief, None, true, Some(why)), 11).unwrap(), 0);
    let kept = ledger.said_of(chief).unwrap();
    assert_eq!(
        (words(&ledger, chief), kept[0].missing.as_deref(), kept[0].copied_at_ms),
        (vec!["Keep this.".to_owned()], Some(why), Some(11))
    );
    // A conversation of which nothing could ever be read is there, with why.
    let never = SaidCopy {
        conversation: "c2",
        lines: None,
        missing: Some("no record of devin's is read"),
        ..copy(chief, None, true, None)
    };
    ledger.said_copy(&never, 12).unwrap();
    let both = ledger.said_of(chief).unwrap();
    assert_eq!(
        both.iter().map(|one| (one.conversation.as_str(), one.lines.len())).collect::<Vec<_>>(),
        [("c1", 1), ("c2", 0)]
    );
}

#[test]
fn nested_atomic_uses_savepoints_so_inner_errors_do_not_leak_writes() {
    let store = Ledger::in_memory().unwrap();
    let p = store.project_add("demo", "Demo", "/work/demo", 1).unwrap();
    store
        .atomic(|| -> Result<(), LedgerError> {
            store.project_rename(p.id, "Outer").unwrap();
            let inner: Result<(), LedgerError> = store.atomic(|| {
                store.project_rename(p.id, "InnerShouldRollback").unwrap();
                Err(LedgerError::Unknown("abort inner".into()))
            });
            assert!(inner.is_err());
            Ok(())
        })
        .unwrap();
    assert_eq!(store.project(p.id).unwrap().unwrap().name, "Outer");
}

#[test]
fn run_grants_receipts_cooldowns_dependencies_and_read_only_health() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    seed_work(&store);
    let timeout: i64 = store.conn().query_row("PRAGMA busy_timeout", [], |r| r.get(0)).unwrap();
    assert_eq!(timeout, 5000);

    // Run grants
    store.run_grant_issue("g-1", 1, Some(1), 1, 100).unwrap();
    let g = store.run_grant_lookup("g-1").unwrap().unwrap();
    assert_eq!((g.member_id, g.task_id, g.run_gen, g.revoked_at_ms), (1, Some(1), 1, None));
    store.run_grant_revoke_for(1, Some(1), 200).unwrap();
    assert_eq!(store.run_grant_lookup("g-1").unwrap().unwrap().revoked_at_ms, Some(200));

    // Operation receipts
    store.operation_receipt_put("person", "op-1", "sha256:abc", r#"{"ok":true}"#, 100).unwrap();
    let rec = store.operation_receipt_get("person", "op-1").unwrap().unwrap();
    assert_eq!(rec.request_digest, "sha256:abc");

    // Cooldowns
    store.member_cooldown_set(1, 500, "repeated harness errors").unwrap();
    assert!(store.member_cooldown_active(1, 400).unwrap().is_some());
    assert!(store.member_cooldown_active(1, 500).unwrap().is_none());
    store.member_cooldown_clear(1).unwrap();

    // Dependencies
    store.task_dependencies_add(3, &[1, 2]).unwrap();
    assert_eq!(store.task_dependencies_of(3).unwrap(), [1, 2]);
    assert_eq!(store.task_dependents_of(1).unwrap(), [3]);
    assert_eq!(store.task_dependencies_unfinished(3).unwrap(), [1, 2]);
    // Replaced whole (`BCC-03`): the old edges go, the new ones come, and none clears them.
    store.task_dependencies_replace(3, &[2]).unwrap();
    assert_eq!(store.task_dependencies_of(3).unwrap(), [2]);
    assert!(store.task_dependents_of(1).unwrap().is_empty());
    store.task_dependencies_replace(3, &[]).unwrap();
    assert!(store.task_dependencies_of(3).unwrap().is_empty());
    store.task_dependencies_replace(3, &[1, 2]).unwrap();
    assert_eq!(store.task_dependencies_of(3).unwrap(), [1, 2]);

    // Read-only health inspection
    let health = inspect_readonly(&path).unwrap();
    assert_eq!(health.schema_version, SCHEMA_VERSION);
    assert!(health.integrity_ok);
    assert_eq!(health.projects_count, 1);
    assert_eq!(health.open_tasks_count, 1);
    assert_eq!(health.active_run_grants, 0);
    assert_eq!(health.pending_handoffs, 0);
}

#[test]
fn task_conversation_archive_and_continuation_preserve_the_model_and_harness() {
    let store = Ledger::in_memory().unwrap();
    seed_work(&store);
    let w1 = store.member(1).unwrap().unwrap();
    assert_eq!(w1.slots(), vec![(MemberRole::Worker, Some(Tier::Standard))]);
    assert!(w1.holds(MemberRole::Worker, Some(Tier::Standard)));
    assert!(!w1.holds(MemberRole::Reviewer, Some(Tier::Standard)));

    // Task conversation archiving & lookup for `--after` and Worker History (`A2-04`).
    store.conversation_set(1, Some(1), "codex", "sess-t1", 100).unwrap();
    store.conversation_launched(1, Some(1), Some("gpt-5.4"), Some("high"), 100).unwrap();
    store.conversation_archive_for_task(1, 250, false).unwrap();
    assert_eq!(store.conversation_of(1, Some(1)).unwrap(), None);
    assert_eq!(store.earlier_conversation_for_task(1, 1, "codex").unwrap().as_deref(), Some("sess-t1"));
    assert_eq!(store.earlier_conversation_for_task(1, 1, "claude").unwrap(), None);
    let ran_on = |harness| store.earlier_conversation_ran_on(1, 1, harness).unwrap();
    assert_eq!(ran_on("codex"), Some((Some("gpt-5.4".to_owned()), Some("high".to_owned()))));
    assert_eq!(ran_on("claude"), None);
    let earlier = store.earlier_conversations(1).unwrap();
    assert_eq!(earlier.len(), 1);
    assert_eq!(earlier[0].task_id, Some(1));
    assert_eq!(earlier[0].model.as_deref(), Some("gpt-5.4"));
    assert_eq!(earlier[0].effort.as_deref(), Some("high"));

    // One a task left before is not the one it ended in.
    store.conversation_set(1, Some(1), "claude", "sess-t1-b", 300).unwrap();
    store.conversation_archive_for_task(1, 350, false).unwrap();
    assert_eq!(store.earlier_conversation_for_task(1, 1, "claude").unwrap().as_deref(), Some("sess-t1-b"));
    assert_eq!(store.earlier_conversation_for_task(1, 1, "codex").unwrap(), None);
    assert_eq!((ran_on("claude"), ran_on("codex")), (Some((None, None)), None));

    // Task `continue_from_task_id` round-trips cleanly.
    store.task_set_continue_from(2, Some(1)).unwrap();
    assert_eq!(store.task(2).unwrap().unwrap().continue_from_task_id, Some(1));
    assert_eq!(store.tasks_continuing_from(1, 1).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), vec![2]);
}

/// A conversation is kept with what it was last started on, its harness's own model included, and
/// never with what its member was given since for another harness. A member's own keeps no task.
#[test]
fn a_conversation_kept_for_its_history_says_what_it_ran_on() {
    let store = Ledger::in_memory().unwrap();
    seed_work(&store);
    store.member_change(1, "codex", Some("gpt-new"), Some("low"), Some("GPT New"), &[]).unwrap();
    for (task, name) in [(None, "own"), (Some(1), "on-default"), (Some(2), "unsaid")] {
        store.conversation_set(1, task, "codex", name, 100).unwrap();
    }
    store.conversation_launched(1, None, Some("gpt-old"), Some("high"), 100).unwrap();
    store.conversation_launched(1, Some(1), None, None, 100).unwrap();
    let launched = store.conversation_active(1, Some(1)).unwrap().unwrap().launched;
    assert_eq!(launched, Some(Launched { model: None, effort: None, at_ms: 100 }));
    let archive = |task| store.conversation_archive_one(1, task, 200, true).unwrap();
    archive(None);
    archive(Some(1));
    archive(Some(2));
    store.conversation_set(1, Some(2), "claude", "elsewhere", 300).unwrap();
    archive(Some(2));
    let mut kept: Vec<_> = store
        .earlier_conversations(1)
        .unwrap()
        .into_iter()
        .map(|one| (one.name.unwrap(), one.task_id, one.model, one.effort, one.cut))
        .collect();
    kept.sort();
    let said = |text: &str| Some(text.to_owned());
    assert_eq!(
        kept,
        [
            ("elsewhere".to_owned(), Some(2), None, None, true),
            ("on-default".to_owned(), Some(1), None, None, true),
            ("own".to_owned(), None, said("gpt-old"), said("high"), true),
            ("unsaid".to_owned(), Some(2), said("GPT New"), said("low"), true),
        ]
    );
    assert!(store.conversations_of_member(1).unwrap().is_empty());

    store.conversation_set(1, Some(1), "codex", "again", 400).unwrap();
    store.conversation_launched(1, Some(1), Some("gpt-old"), None, 400).unwrap();
    store.conversation_launch_forget(1, 1).unwrap();
    let again = store.conversation_active(1, Some(1)).unwrap().unwrap();
    assert_eq!((again.name.as_str(), again.launched), ("again", None));
}

#[test]
fn designer_route_keeps_the_assigned_and_requested_tiers() {
    let store = Ledger::in_memory().unwrap();
    store.project_add("demo", "Demo", "/demo", 1).unwrap();
    let task = store.task_add(1, "Image", "Illustrate", 50).unwrap();
    let route = Route { role: MemberRole::Designer, tier: Tier::Complex, asked: Some(Tier::Light) };
    store.task_set_route(task.id, Some(route)).unwrap();
    store.task_line_up(task.id, 50).unwrap();
    let waiting = store.waiting_for_a_slot(1).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].route, Some(route));
}

#[test]
fn operation_receipts_prune_deletes_only_what_is_older_than_the_cutoff() {
    let ledger = Ledger::in_memory().unwrap();
    ledger.operation_receipt_put("person", "op-old", "sha256:old", "{}", 100).unwrap();
    ledger.operation_receipt_put("person", "op-edge", "sha256:edge", "{}", 200).unwrap();
    ledger.operation_receipt_put("person", "op-new", "sha256:new", "{}", 300).unwrap();
    // Nothing is strictly older than the oldest row, and the row at the cutoff is kept.
    assert_eq!(ledger.operation_receipts_prune(100).unwrap(), 0);
    assert!(ledger.operation_receipt_get("person", "op-old").unwrap().is_some());
    assert_eq!(ledger.operation_receipts_prune(200).unwrap(), 1);
    assert!(ledger.operation_receipt_get("person", "op-old").unwrap().is_none());
    assert_eq!(
        ledger.operation_receipt_get("person", "op-edge").unwrap().map(|r| r.created_at_ms),
        Some(200),
        "the row at the cutoff is kept"
    );
    assert!(ledger.operation_receipt_get("person", "op-new").unwrap().is_some());
    // Nothing left older than the cutoff: nothing is deleted.
    assert_eq!(ledger.operation_receipts_prune(200).unwrap(), 0);
    assert_eq!(ledger.operation_receipts_prune(301).unwrap(), 2);
    assert!(ledger.operation_receipt_get("person", "op-edge").unwrap().is_none());
    assert!(ledger.operation_receipt_get("person", "op-new").unwrap().is_none());
}

#[test]
fn the_pagination_and_receipt_indexes_are_on_a_new_store() {
    let want = [
        "CREATE INDEX messages_of_project ON messages (project_id, id)",
        "CREATE INDEX messages_of_project_task ON messages \
         (project_id, coalesce(task_id, archived_task_id), id)",
        "CREATE INDEX operation_receipts_created_at ON operation_receipts (created_at_ms)",
    ];
    let fresh = Ledger::in_memory().unwrap();
    let fresh_layout = layout_of(&fresh.conn());
    for index in want {
        assert!(fresh_layout.iter().any(|line| line == index), "new store lacks {index}");
    }
}

#[test]
fn every_foreign_key_is_the_leading_part_of_a_non_partial_index_or_the_primary_key() {
    let ledger = Ledger::in_memory().unwrap();
    let conn = ledger.conn();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(!tables.is_empty(), "no tables found");
    for table in &tables {
        // The table's primary key columns, in key order.
        let mut pk_rows: Vec<(i64, String)> = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .unwrap()
            .query_map([], |row| Ok((row.get::<_, i64>(5)?, row.get::<_, String>(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .filter(|(pk, _)| *pk > 0)
            .collect();
        pk_rows.sort_by_key(|(pk, _)| *pk);
        let pk_cols: Vec<String> = pk_rows.into_iter().map(|(_, name)| name).collect();
        // The key columns of each non-partial index on the table, in index order.
        // A partial index (WHERE ...) cannot serve every foreign-key lookup, so it
        // never counts here.
        let indexes: Vec<(String, i64)> = conn
            .prepare(&format!("PRAGMA index_list({table})"))
            .unwrap()
            .query_map([], |row| Ok((row.get::<_, String>(1)?, row.get::<_, i64>(4)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let mut index_cols: Vec<Vec<Option<String>>> = Vec::new();
        for (index, partial) in &indexes {
            if *partial != 0 {
                continue;
            }
            let mut key_rows: Vec<(i64, Option<String>)> = conn
                .prepare(&format!("PRAGMA index_xinfo({index})"))
                .unwrap()
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                })
                .unwrap()
                .map(Result::unwrap)
                .filter(|(_, _, _, _, key)| *key == 1)
                .map(|(seqno, cid, name, coll, _)| {
                    let usable = if cid < 0 || !coll.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("BINARY")) {
                        None
                    } else {
                        name
                    };
                    (seqno, usable)
                })
                .collect();
            key_rows.sort_by_key(|(seqno, _)| *seqno);
            index_cols.push(key_rows.into_iter().map(|(_, name)| name).collect());
        }
        // Each foreign key's child columns, grouped by key and in key order.
        let fk_rows: Vec<(i64, i64, String)> = conn
            .prepare(&format!("PRAGMA foreign_key_list({table})"))
            .unwrap()
            .query_map([], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?, row.get::<_, String>(3)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let mut by_id: std::collections::BTreeMap<i64, Vec<(i64, String)>> = std::collections::BTreeMap::new();
        for (id, seq, column) in fk_rows {
            by_id.entry(id).or_default().push((seq, column));
        }
        for (fk_id, mut columns) in by_id {
            columns.sort_by_key(|(seq, _)| *seq);
            let fk_cols: Vec<String> = columns.into_iter().map(|(_, name)| name).collect();
            let is_prefix = |cols: &[String]| {
                fk_cols.len() <= cols.len()
                    && cols[..fk_cols.len()].iter().zip(&fk_cols).all(|(col, fk)| col.eq_ignore_ascii_case(fk))
            };
            let is_index_prefix = |cols: &[Option<String>]| {
                fk_cols.len() <= cols.len()
                    && cols[..fk_cols.len()]
                        .iter()
                        .zip(&fk_cols)
                        .all(|(col, fk)| col.as_deref().is_some_and(|col| col.eq_ignore_ascii_case(fk)))
            };
            let covered = is_prefix(&pk_cols) || index_cols.iter().any(|cols| is_index_prefix(cols));
            assert!(
                covered,
                "table {table} foreign key {fk_id} ({}) has no leading non-partial index or primary-key prefix",
                fk_cols.join(", ")
            );
        }
    }
}

#[test]
fn removing_a_project_and_deleting_a_task_scan_no_table_and_build_no_autoindex() {
    let ledger = Ledger::in_memory().unwrap();
    let conn = ledger.conn();
    let foreign_keys: i64 = conn.query_row("PRAGMA foreign_keys", [], |row| row.get(0)).unwrap();
    assert_eq!(foreign_keys, 1, "foreign keys must be on for this check");
    // Every statement `Ledger::project_remove` runs, verbatim, plus a single task delete.
    let statements = [
        "UPDATE project_memory SET source_cancelled = 1
                 WHERE source_task_id IN (SELECT id FROM tasks WHERE project_id = ?1 AND state = 'cancelled')",
        "INSERT OR IGNORE INTO spec_memory_links (spec_id, memory_id)
                 SELECT l.spec_id, m.id
                 FROM tasks AS t
                 JOIN spec_task_links AS l ON l.task_id = t.id
                 JOIN project_memory AS m ON m.source_task_id = t.id
                 WHERE t.project_id = ?1 AND m.source_cancelled = 0",
        "UPDATE project_memory SET origin_thread = (SELECT name FROM projects WHERE id = ?1)
                 WHERE project_id = ?1",
        "DELETE FROM project_stores WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM projects WHERE store_id = ?1)",
        "DELETE FROM project_routines WHERE project_id = ?1",
        "DELETE FROM consensus_rounds WHERE project_id = ?1",
        "UPDATE messages SET reply_to = NULL WHERE project_id = ?1",
        "DELETE FROM messages WHERE project_id = ?1",
        "DELETE FROM earlier_conversations WHERE member_id IN (SELECT id FROM members WHERE project_id = ?1)",
        "UPDATE tasks SET continue_from_task_id = NULL WHERE project_id = ?1",
        "DELETE FROM tasks WHERE project_id = ?1",
        "DELETE FROM members WHERE project_id = ?1",
        "DELETE FROM projects WHERE id = ?1",
        "DELETE FROM workspaces WHERE id = ?1 AND NOT EXISTS (SELECT 1 FROM projects WHERE workspace_id = ?1)",
        "DELETE FROM tasks WHERE id = ?1",
    ];
    for statement in statements {
        let rows: Vec<(i64, String, i64, i64, Option<String>)> = conn
            .prepare(&format!("EXPLAIN {statement}"))
            .unwrap()
            .query_map([1_i64], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, i64>(3)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let dump = || {
            rows.iter()
                .map(|(id, opcode, p1, p2, p4)| format!("{id} {opcode} {p1} {p2} {p4:?}"))
                .collect::<Vec<_>>()
                .join("\n")
        };
        // Walk the plan in order: each `ON DELETE CASCADE` trigger sub-program restarts
        // at address 0 and reuses cursor ids, so the set of real cursors must be reset
        // there and updated as cursors are opened and closed along the way.
        let mut real_cursors: std::collections::HashSet<i64> = std::collections::HashSet::new();
        let mut autoindexes: Vec<&(i64, String, i64, i64, Option<String>)> = Vec::new();
        let mut scans: Vec<&(i64, String, i64, i64, Option<String>)> = Vec::new();
        for row in &rows {
            let (addr, opcode, p1, _, _) = row;
            if *addr == 0 {
                real_cursors.clear();
            }
            match opcode.as_str() {
                "OpenRead" | "OpenWrite" | "OpenDup" => {
                    real_cursors.insert(*p1);
                }
                "OpenEphemeral" | "OpenPseudo" | "SorterOpen" | "Close" => {
                    real_cursors.remove(p1);
                }
                "OpenAutoindex" => {
                    autoindexes.push(row);
                    real_cursors.remove(p1);
                }
                "Rewind" | "Last" if real_cursors.contains(p1) => {
                    scans.push(row);
                }
                _ => {}
            }
        }
        assert!(
            autoindexes.is_empty(),
            "statement builds an autoindex: {statement}\n{}\nautoindex rows: {autoindexes:?}",
            dump()
        );
        assert!(
            scans.is_empty(),
            "statement scans a table or index in full: {statement}\n{}\nscanning rows: {scans:?}",
            dump()
        );
    }
}

#[test]
fn a_file_backed_store_uses_a_32_mib_page_cache() {
    let tmp = tempfile::tempdir().unwrap();
    let ledger = Ledger::open(&tmp.path().join("board.sqlite3")).unwrap();
    let cache_size: i64 = ledger.conn().query_row("PRAGMA cache_size", [], |row| row.get(0)).unwrap();
    assert_eq!(cache_size, -32768);
}

#[test]
fn waiting_switches_keep_their_history_setting_over_a_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    seed_work(&store);
    store.member_add(&member(1, "chief", MemberRole::Chief, "p-chief"), 2).unwrap();
    store.member_add(&member(1, "counsel", MemberRole::Counsel, "p-counsel"), 3).unwrap();
    let waiting = Switch {
        harness: "codex".into(),
        model: Some("gpt-5".into()),
        effort: Some("high".into()),
        model_name: Some("GPT-5".into()),
        asked_at_ms: 20,
        skip_history: false,
    };
    store.switch_set(2, &waiting).unwrap();
    drop(store);
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.switch_of(2).unwrap(), Some(waiting.clone()));
    let fresh = Switch {
        harness: "claude".into(),
        model: None,
        effort: None,
        model_name: None,
        asked_at_ms: 30,
        skip_history: true,
    };
    store.switch_set(3, &fresh).unwrap();
    assert_eq!(store.switch_of(3).unwrap(), Some(fresh.clone()));
    // Asked again in its place, without it: the later act stands.
    store.switch_set(3, &Switch { skip_history: false, asked_at_ms: 40, ..fresh }).unwrap();
    assert!(!store.switch_of(3).unwrap().unwrap().skip_history);
    store.switch_set(2, &Switch { skip_history: true, ..waiting }).unwrap();
    assert_eq!(
        store.switches().unwrap().iter().map(|(id, s)| (*id, s.skip_history)).collect::<Vec<_>>(),
        [(2, true), (3, false)]
    );
    // Nothing but 0 or 1 is kept.
    assert!(store.conn().execute("UPDATE switches SET skip_history = 2 WHERE member_id = 2", []).is_err());
}

/// `T-378`: a task deleted closes each question about it, answered or not: about no task now, it
/// is answered no more. It stays in the log as it was asked (read, about no task, no `withheld`
/// to show), and is put to nobody as one still to answer. One about another task, and one asked
/// about no task at all, are left as they were.
#[test]
fn a_deleted_task_closes_its_unanswered_questions_and_keeps_them_in_the_log() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
    let chief = ledger.member_add(&member(project.id, "chief", MemberRole::Chief, "pass-c"), 1).unwrap();
    let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1).unwrap();
    let gone = ledger.task_add(project.id, "Gone", "Do.", 2).unwrap();
    let other = ledger.task_add(project.id, "Other", "Do.", 2).unwrap();
    let put = |task_id: Option<i64>, kind: MessageKind, body: &str, reply_to: Option<i64>| {
        let (to, from) = match kind {
            MessageKind::Answer => (Party::Member(worker.id), Party::Member(chief.id)),
            _ => (Party::Member(chief.id), Party::Member(worker.id)),
        };
        ledger
            .message_add(
                &NewMessage {
                    project_id: project.id,
                    to,
                    from,
                    task_id,
                    kind,
                    body,
                    reply_to,
                    subject_member_id: None,
                },
                3,
            )
            .unwrap()
    };
    let open = put(Some(gone.id), MessageKind::Question, "Which file?", None);
    let answered = put(Some(gone.id), MessageKind::Question, "Which port?", None);
    put(Some(gone.id), MessageKind::Answer, "8080", Some(answered.id));
    let elsewhere = put(Some(other.id), MessageKind::Question, "Which colour?", None);
    let taskless = put(None, MessageKind::Question, "Anything for me?", None);

    ledger.task_delete(gone.id, 9).unwrap();

    let after = |id: i64| ledger.message(id).unwrap().unwrap();
    let kept = after(open.id);
    assert_eq!(
        (kept.task_id, kept.body.as_str(), kept.read_at_ms, kept.withheld, kept.to),
        (None, "Which file?", Some(9), None, Party::Member(chief.id))
    );
    for id in [open.id, answered.id] {
        assert!(ledger.question_closed(id).unwrap(), "m-{id}");
    }
    for id in [elsewhere.id, taskless.id] {
        assert!(!ledger.question_closed(id).unwrap(), "m-{id}");
    }
    assert_eq!((after(answered.id).task_id, after(answered.id).withheld), (None, None));
    assert!(ledger.question_answered(answered.id).unwrap() && !ledger.question_answered(open.id).unwrap());
    let still: Vec<i64> = ledger.unanswered_questions_to(chief.id).unwrap().iter().map(|m| m.id).collect();
    assert_eq!(still, [elsewhere.id, taskless.id]);
    assert!(ledger.messages_of(project.id).unwrap().iter().any(|m| m.id == open.id && m.body == "Which file?"));
    assert!(!ledger.question_closed(i64::MAX).unwrap(), "no such message");
}

/// `T-666`: a Counsel's draft about a task, waiting for the person's approval, is left unread
/// by what reads a cancelled or deleted task's unread traffic; everything else about the task is
/// read as before, a declined draft among it. The person's approval of the revision reviewed
/// releases a draft unread, one a store marked read before included; an approval of another
/// revision, or of a draft that no longer waits, leaves it as it was.
#[test]
fn a_draft_waiting_for_approval_is_left_unread_by_a_closed_tasks_cleanup_and_released_unread() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
    let chief = ledger.member_add(&member(project.id, "chief", MemberRole::Chief, "pass-c"), 1).unwrap();
    let counsel = ledger.member_add(&member(project.id, "counsel", MemberRole::Counsel, "pass-o"), 1).unwrap();
    let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1).unwrap();
    let cancelled = ledger.task_add(project.id, "Cancelled", "Do.", 2).unwrap();
    let gone = ledger.task_add(project.id, "Gone", "Do.", 2).unwrap();
    let put = |from: i64, task_id: i64, body: &str, withheld: Option<Withheld>| {
        let new = NewMessage {
            project_id: project.id,
            to: Party::Member(chief.id),
            from: Party::Member(from),
            task_id: Some(task_id),
            kind: MessageKind::Note,
            body,
            reply_to: None,
            subject_member_id: None,
        };
        let id = ledger.message_add(&new, 3).unwrap().id;
        ledger.message_set_withheld(id, withheld).unwrap();
        id
    };
    let after = |id: i64| ledger.message(id).unwrap().unwrap();
    for (task, delete) in [(cancelled.id, false), (gone.id, true)] {
        let note = put(worker.id, task, "Halfway.", None);
        let declined = put(counsel.id, task, "Declined.", Some(Withheld::Declined));
        let waiting = put(counsel.id, task, "Waiting.", Some(Withheld::Pending));
        let marked = put(counsel.id, task, "Marked read before.", Some(Withheld::Pending));
        ledger.mark_read(&[marked], 5).unwrap();
        if delete {
            ledger.task_delete(task, 9).unwrap();
        } else {
            ledger.mark_task_messages_read_by_members(task, 9).unwrap();
        }
        assert_eq!((after(note).read_at_ms, after(declined).read_at_ms), (Some(9), Some(9)), "T-{task}");
        let left = after(waiting);
        assert_eq!((left.read_at_ms, left.withheld), (None, Some(Withheld::Pending)), "T-{task}");
        assert_eq!(left.task_id, (!delete).then_some(task), "T-{task}");
        assert_eq!(after(marked).read_at_ms, Some(5), "T-{task}");

        // Another revision, or a draft no longer waiting: nothing released, nothing unread.
        assert!(!ledger.message_approve(marked, Some("Mine."), 1).unwrap());
        assert!(!ledger.message_approve(declined, None, 0).unwrap());
        assert_eq!((after(marked).read_at_ms, after(declined).read_at_ms), (Some(5), Some(9)), "T-{task}");
        // The revision reviewed: released unread, once.
        for id in [waiting, marked] {
            assert!(ledger.message_approve(id, None, 0).unwrap(), "m-{id}");
            assert_eq!((after(id).withheld, after(id).read_at_ms), (None, None), "m-{id}");
            ledger.mark_read(&[id], 11).unwrap();
            assert!(!ledger.message_approve(id, None, 0).unwrap(), "m-{id}");
            assert_eq!(after(id).read_at_ms, Some(11), "m-{id}: read, and not brought again");
        }
    }
}

/// The rules of the thread 1, just as they are stored.
fn raw_rules(ledger: &Ledger) -> String {
    ledger.one("SELECT rules FROM projects WHERE id = 1", [], |row| Ok(Ok(row.get(0)?))).unwrap().expect("its rules")
}

fn stored_rules(ledger: &Ledger) -> serde_json::Value {
    serde_json::from_str(&raw_rules(ledger)).unwrap()
}

fn store_rules(ledger: &Ledger, raw: &str) {
    ledger.exec("UPDATE projects SET rules = ?1 WHERE id = 1", [raw]).unwrap();
}

/// A store whose one thread is 1, with no rules.
fn with_a_thread() -> Ledger {
    let ledger = Ledger::in_memory().unwrap();
    assert_eq!(ledger.project_add("shop", "Shop", "/work/shop", 1).unwrap().id, 1);
    ledger
}

/// Changes the block for `role` of the thread 1 and no other.
fn set_role_rules(ledger: &Ledger, role: MemberRole, text: &str) -> Result<GlobalRulesState, LedgerError> {
    let mut rules = ledger.project_rules(1).unwrap();
    rules.roles.retain(|rules| rules.role != role);
    rules.roles.push(role_rules(role, text));
    ledger.project_rules_set(1, &rules)
}

fn role_rules(role: MemberRole, text: &str) -> cf_proto::RoleRules {
    cf_proto::RoleRules { role, text: text.to_owned() }
}

/// A thread's rules are empty until written, kept across the store being opened again, empty blocks
/// left out of what is stored, and read back in canonical form.
#[test]
fn a_threads_rules_read_empty_until_written_and_back_in_role_order() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let given = |roles: &[(MemberRole, &str)]| cf_proto::GlobalRules {
        all: "Answer in English.".to_owned(),
        roles: roles.iter().map(|(role, text)| role_rules(*role, text)).collect(),
        consensus_coordinator: String::new(),
    };
    {
        let ledger = Ledger::open(&path).unwrap();
        ledger.project_add("shop", "Shop", "/work/shop", 1).unwrap();
        assert_eq!(ledger.project_rules(1).unwrap(), cf_proto::GlobalRules::default());
        let roles =
            [(MemberRole::Designer, "Draw it flat."), (MemberRole::Worker, ""), (MemberRole::Chief, "Plan first.")];
        let saved = ledger.project_rules_set(1, &given(&roles)).unwrap();
        assert_eq!(saved, ledger.project_rules_state(1).unwrap());
        assert_eq!(
            stored_rules(&ledger),
            serde_json::json!({
                "v": 1,
                "all": "Answer in English.",
                "roles": { "chief": "Plan first.", "designer": "Draw it flat." }
            })
        );
    }
    let ledger = Ledger::open(&path).unwrap();
    let roles = [(MemberRole::Chief, "Plan first."), (MemberRole::Designer, "Draw it flat.")];
    assert_eq!(ledger.project_rules(1).unwrap(), given(&roles));
    // Cleared, they are their version alone and read empty.
    assert!(ledger.project_rules_set(1, &cf_proto::GlobalRules::default()).unwrap().rules.is_empty());
    assert_eq!(stored_rules(&ledger), serde_json::json!({ "v": 1 }));
    assert!(ledger.project_rules(1).unwrap().is_empty());
}

/// Rules a later build wrote (another version, a role this build does not know, a block that is
/// not text, a field it does not have) are read for what this build knows, in `MemberRole::ALL`
/// order, never refused. Only what is not JSON at all is.
#[test]
fn a_threads_rules_skip_what_this_build_does_not_know() {
    let ledger = with_a_thread();
    store_rules(
        &ledger,
        r#"{"v":2,"all":"Be brief.","later":true,"roles":{"worker":"Test it.","wizard":"Cast.","tester":"","chief":"Plan.","counsel":7,"designer":"Draw."}}"#,
    );
    assert_eq!(
        ledger.project_rules(1).unwrap(),
        cf_proto::GlobalRules {
            all: "Be brief.".to_owned(),
            roles: vec![
                role_rules(MemberRole::Chief, "Plan."),
                role_rules(MemberRole::Worker, "Test it."),
                role_rules(MemberRole::Designer, "Draw."),
            ],
            consensus_coordinator: String::new(),
        }
    );
    store_rules(&ledger, r#"{"v":1}"#);
    assert!(ledger.project_rules(1).unwrap().is_empty());
    store_rules(&ledger, "not json");
    assert!(ledger.project_rules(1).is_err());
}

/// A save changes only the blocks that differ: rules a later build wrote keep their `v`, their other
/// fields and the roles this build does not know (T-443 #3).
#[test]
fn a_save_of_a_threads_rules_keeps_what_this_build_does_not_know_of_them() {
    let ledger = with_a_thread();
    store_rules(
        &ledger,
        r#"{"v":2,"all":"Be brief.","later":{"x":[1,2]},"roles":{"worker":"Test it.","wizard":"Cast."}}"#,
    );
    let mut rules = ledger.project_rules(1).unwrap();
    rules.all = "Answer in English.".to_owned();
    assert_eq!(ledger.project_rules_set(1, &rules).unwrap().rules, rules);
    let mut expected = serde_json::json!({
        "v": 2,
        "all": "Answer in English.",
        "later": { "x": [1, 2] },
        "roles": { "worker": "Test it.", "wizard": "Cast." }
    });
    assert_eq!(stored_rules(&ledger), expected);

    // A role's block set and another cleared: the unknown role stays, and so does all else.
    rules.roles = vec![role_rules(MemberRole::Chief, "Plan.")];
    assert_eq!(ledger.project_rules_set(1, &rules).unwrap().rules, rules);
    expected["roles"] = serde_json::json!({ "chief": "Plan.", "wizard": "Cast." });
    assert_eq!(stored_rules(&ledger), expected);

    // The Consensus Coordinator's block is set and cleared alone, beside the rest.
    rules.consensus_coordinator = "Quote each position.".to_owned();
    assert_eq!(ledger.project_rules_set(1, &rules).unwrap().rules, rules);
    assert_eq!(stored_rules(&ledger)["consensus_coordinator"], "Quote each position.");
    rules.consensus_coordinator.clear();
    assert_eq!(ledger.project_rules_set(1, &rules).unwrap().rules, rules);
    assert_eq!(stored_rules(&ledger), expected);

    // What this build cannot change in place is refused, and left as it is.
    store_rules(&ledger, "[1]");
    assert!(ledger.project_rules_set(1, &rules).is_err());
    assert_eq!(raw_rules(&ledger), "[1]");
}

/// A thread's rules are its own: written block by block, copied whole from another thread, and still
/// there once that one is removed. What names them is what they say.
#[test]
fn a_threads_rules_are_its_own_and_outlive_the_thread_they_were_copied_from() {
    let ledger = Ledger::in_memory().unwrap();
    let source = ledger.project_add("shop", "Shop", "/work/shop", 1).unwrap();
    let fork = ledger.project_thread_add(source.id, true, "shop-fork", "Fork", 2);
    let fork = fork.unwrap();
    let none = ledger.project_rules_state(source.id).unwrap();
    assert!(none.rules.is_empty() && none.revision().is_none());

    let rules = |all: &str, worker: &str, coordinator: &str| cf_proto::GlobalRules {
        all: all.to_owned(),
        roles: vec![role_rules(MemberRole::Worker, worker)],
        consensus_coordinator: coordinator.to_owned(),
    };
    let set = |id: i64, rules: &cf_proto::GlobalRules| ledger.project_rules_set(id, rules).unwrap();
    let first = set(source.id, &rules("Be brief.", "Test it.", "Quote."));
    assert_eq!(first.rules, rules("Be brief.", "Test it.", "Quote."));
    assert_eq!(ledger.project_rules_state(source.id).unwrap(), first);
    assert!(ledger.project_rules(fork.id).unwrap().is_empty());

    // One block changed is another revision; the same text again is the first one.
    let revision = first.revision().unwrap();
    let names = [("Be brief", "Test it.", "Quote."), ("Be brief.", "Test.", "Quote."), ("Be brief.", "Test it.", "")];
    for (all, worker, coordinator) in names {
        assert_ne!(set(source.id, &rules(all, worker, coordinator)).revision().unwrap(), revision);
    }
    assert_eq!(set(source.id, &first.rules).revision(), Some(revision.clone()));

    ledger.project_rules_copy(source.id, fork.id).unwrap();
    ledger.project_remove(source.id).unwrap();
    assert_eq!(ledger.project_rules_state(fork.id).unwrap(), first);
    let cleared = set(fork.id, &cf_proto::GlobalRules::default());
    assert!(cleared.rules.is_empty() && cleared.revision().is_none());
}

/// A block of a thread's rules that is not text is left as it is by a save of the others, and refused
/// where it would be written over.
#[test]
fn a_damaged_block_of_a_threads_rules_is_never_written_over() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("shop", "Shop", "/work/shop", 1).unwrap();
    let stored = r#"{"v":1,"all":"Be brief.","roles":{"architect":{"bad":1}}}"#;
    ledger.exec("UPDATE projects SET rules = ?2 WHERE id = ?1", (project.id, stored)).unwrap();
    let raw = || -> String {
        ledger
            .one("SELECT rules FROM projects WHERE id = ?1", [project.id], |row| Ok(Ok(row.get(0)?)))
            .unwrap()
            .unwrap()
    };
    let with = |role, text: &str| cf_proto::GlobalRules {
        all: "Be brief.".to_owned(),
        roles: vec![role_rules(role, text)],
        consensus_coordinator: String::new(),
    };
    let why = ledger.project_rules_set(project.id, &with(MemberRole::Architect, "Mine.")).unwrap_err();
    assert!(matches!(&why, LedgerError::RulesRepairRequired(why) if why.starts_with("projects.rules")), "{why}");
    assert_eq!(raw(), stored);
    ledger.project_rules_set(project.id, &with(MemberRole::Worker, "Test it.")).unwrap();
    let kept: serde_json::Value = serde_json::from_str(&raw()).unwrap();
    assert_eq!(kept["roles"], serde_json::json!({ "architect": { "bad": 1 }, "worker": "Test it." }));
}

/// What a conversation is known to have been given is kept, all 64 bits of it, over a reopen and while
/// the conversation goes on. It is of that conversation alone: another one starts with nothing known.
#[test]
fn what_a_conversation_was_given_is_kept_with_it_and_not_with_the_next() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    let project = store.project_add("shop", "Shop", "/work/shop", 1).unwrap();
    let chief = store.member_add(&member(project.id, "chief", MemberRole::Chief, "p-1"), 1).unwrap().id;
    let unknown = AckedRevisions::default();
    let given = AckedRevisions { role: Some(u64::MAX), rules: Some(1) };
    // With no conversation yet there is nothing to write it down with.
    store.conversation_acked_set(chief, None, given).unwrap();
    assert_eq!(store.conversation_acked(chief, None).unwrap(), unknown);

    store.conversation_set(chief, None, "pi", "first", 2).unwrap();
    store.conversation_set(chief, Some(7), "pi", "of a task", 2).unwrap();
    assert_eq!(store.conversation_acked(chief, None).unwrap(), unknown);
    store.conversation_acked_set(chief, None, given).unwrap();
    assert_eq!(store.conversation_acked(chief, Some(7)).unwrap(), unknown);
    drop(store);

    let store = Ledger::open(&path).unwrap();
    store.conversation_set(chief, None, "pi", "first", 3).unwrap();
    assert_eq!(store.conversation_acked(chief, None).unwrap(), given);
    let stored: String = store
        .one("SELECT acked_rules_rev FROM conversations WHERE task_id = 0", [], |row| Ok(Ok(row.get(0)?)))
        .unwrap()
        .unwrap();
    assert_eq!(stored, "0000000000000001");
    let of_the_brief = AckedRevisions { rules: None, ..given };
    store.conversation_acked_set(chief, None, of_the_brief).unwrap();
    assert_eq!(store.conversation_acked(chief, None).unwrap(), of_the_brief);

    for (harness, name) in [("pi", "second"), ("codex", "second")] {
        store.conversation_acked_set(chief, None, given).unwrap();
        store.conversation_set(chief, None, harness, name, 4).unwrap();
        assert_eq!(store.conversation_acked(chief, None).unwrap(), unknown, "{harness} {name}");
    }
}

#[test]
fn drafts_bind_approval_to_the_reviewed_revision() {
    let store = Ledger::in_memory().unwrap();
    seed_work(&store);
    store
        .conn()
        .execute_batch(
            "INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
               VALUES (2, 1, 'chief', 'chief', 'claude', '[]', 'p-chief', 2),
                      (3, 1, 'counsel', 'counsel', 'claude', '[]', 'p-counsel', 3),
                      (4, 1, 'counsel2', 'counsel', 'claude', '[]', 'p-counsel2', 4);
             INSERT INTO messages (id, project_id, to_member, from_member, kind, body, created_at_ms, withheld)
               VALUES (10, 1, 2, 3, 'note', 'Pending draft.', 10, 3),
                      (11, 1, 2, 3, 'note', 'Approved draft.', 11, 0),
                      (12, 1, 2, 3, 'note', 'Declined draft.', 12, 2),
                      (13, 1, 2, 4, 'note', 'Sibling draft.', 13, 3);",
        )
        .unwrap();
    let before: Vec<(i64, String, Option<Withheld>, u32)> =
        store.messages_of(1).unwrap().into_iter().map(|m| (m.id, m.body, m.withheld, m.revision)).collect();
    assert_eq!(
        before[1..],
        [
            (10, "Pending draft.".to_owned(), Some(Withheld::Pending), 0),
            (11, "Approved draft.".to_owned(), None, 0),
            (12, "Declined draft.".to_owned(), Some(Withheld::Declined), 0),
            (13, "Sibling draft.".to_owned(), Some(Withheld::Pending), 0),
        ]
    );
    // Wrong project, author or recipient, or no longer waiting: nothing written.
    assert_eq!(store.message_revise(10, 2, 3, 2, "x").unwrap(), None);
    assert_eq!(store.message_revise(10, 1, 4, 2, "x").unwrap(), None);
    assert_eq!(store.message_revise(10, 1, 3, 3, "x").unwrap(), None);
    assert_eq!(store.message_revise(11, 1, 3, 2, "x").unwrap(), None);
    assert_eq!(store.message_revise(12, 1, 3, 2, "x").unwrap(), None);
    assert_eq!(store.message_revise(13, 1, 3, 2, "x").unwrap(), None);
    // Its own draft, written again in place, twice.
    assert_eq!(store.message_revise(10, 1, 3, 2, "Second.").unwrap(), Some(1));
    assert_eq!(store.message_revise(10, 1, 3, 2, "Third.").unwrap(), Some(2));
    let revised = store.message(10).unwrap().unwrap();
    assert_eq!((revised.body.as_str(), revised.revision, revised.withheld), ("Third.", 2, Some(Withheld::Pending)));
    assert_eq!(store.pending_approvals(1).unwrap().iter().map(|m| m.id).collect::<Vec<_>>(), [10, 13]);
    // Approval of an older revision releases nothing, even with the person's own text.
    assert!(!store.message_approve(10, None, 0).unwrap());
    assert!(!store.message_approve(10, Some("Mine."), 1).unwrap());
    assert_eq!(store.message(10).unwrap().unwrap().withheld, Some(Withheld::Pending));
    // Of the revision reviewed: released once, with the text reviewed.
    assert!(store.message_approve(10, None, 2).unwrap());
    assert!(!store.message_approve(10, None, 2).unwrap());
    let approved = store.message(10).unwrap().unwrap();
    assert_eq!((approved.body.as_str(), approved.withheld, approved.revision), ("Third.", None, 2));
    assert_eq!(store.message_revise(10, 1, 3, 2, "Too late.").unwrap(), None);
    // The sibling's draft, never revised, is approved as before, with the person's text.
    assert!(store.message_approve(13, Some("Edited."), 0).unwrap());
    assert_eq!(store.message(13).unwrap().unwrap().body, "Edited.");
    assert_eq!(store.messages_of(1).unwrap().len(), before.len());
}

fn quota_work(ledger: &Ledger) -> StopRun {
    let project = ledger.project_add("one", "One", "/one", 0).unwrap();
    for name in ["w1", "w2", "w3"] {
        ledger.member_add(&member(project.id, name, MemberRole::Worker, name), 0).unwrap();
    }
    for _ in 1..=2 {
        let task = ledger.task_add(project.id, "task", "", 0).unwrap();
        ledger.task_set_assignee(task.id, Some(1), 0).unwrap();
        ledger.task_set_state(task.id, TaskState::Working, 0).unwrap();
    }
    StopRun { member_id: 1, task_id: Some(1), pane_id: "pane".into(), run_gen: 7, host_open: ledger.host_open() }
}

/// A usage refusal as a harness's record confirmed it.
fn usage_refused(at_ms: u64, provider_reset_ms: Option<u64>) -> BlockEvidence<'static> {
    BlockEvidence { kind: RefusalKind::Usage, heading: "Fable limit reached", at_ms, provider_reset_ms }
}

fn quota_request(run: HandoffRun<'_>) -> HandoffRequest<'_> {
    HandoffRequest {
        task_id: 1,
        from_member: 1,
        to_member: 2,
        why: "move",
        asked_by: Party::Person,
        run,
        reservation: None,
    }
}

fn quota_reservation(op_id: &str) -> Reservation<'_> {
    Reservation { caller_scope: "person", op_id, request_digest: "digest", interrupted_json: "blocked" }
}

#[test]
fn staged_move_replacement_and_receipts_are_one_atomic_change() {
    let ledger = Ledger::in_memory().unwrap();
    let run = quota_work(&ledger);
    ledger.protect_stop(&run).unwrap();
    let x = HandoffRequest { reservation: Some(quota_reservation("X")), ..quota_request(HandoffRun::Join(&run)) };
    let y = HandoffRequest { reservation: Some(quota_reservation("Y")), ..x };
    let receipt = |id| ledger.operation_receipt_get("person", id).unwrap().unwrap();
    let first = ledger.pending_handoff_stage(x, None, None, 100).unwrap();
    assert_eq!(ledger.operation_receipts_prune(1000).unwrap(), 0);
    assert_eq!(receipt("X").pending_stage, Some(first));
    assert!(receipt("X").reply_json.is_empty());
    assert!(matches!(
        ledger.operation_receipt_put("person", "X", "digest", "wrong", 101),
        Err(LedgerError::ReceiptExists)
    ));
    assert!(matches!(
        ledger.operation_receipt_put("person", "X", "other", "wrong", 101),
        Err(LedgerError::ReceiptMismatch)
    ));
    assert!(ledger
        .conn()
        .query_row("SELECT reply_json IS NULL FROM operation_receipts", [], |r| r.get::<_, bool>(0))
        .unwrap());
    ledger.operation_receipt_put("other", "X", "other", "ordinary", 100).unwrap();
    assert_eq!(ledger.operation_receipt_get("other", "X").unwrap().unwrap().reply_json, "ordinary");
    let wrong = Reservation { request_digest: "another task", ..quota_reservation("X") };
    let other_run = StopRun { task_id: Some(2), pane_id: "other".into(), ..run.clone() };
    let other = HandoffRequest { task_id: 2, run: HandoffRun::Begin(&other_run), reservation: Some(wrong), ..x };
    assert!(matches!(ledger.pending_handoff_stage(other, None, None, 101), Err(LedgerError::ReceiptMismatch)));
    assert!(ledger.pending_handoff_get(2).unwrap().is_none());
    assert!(ledger.stop_protection(&other_run).unwrap().is_none());
    let replace = |request| ledger.pending_handoff_stage(request, Some(first), Some("superseded"), 102);
    assert!(matches!(replace(x), Err(LedgerError::ReceiptExists)));
    assert!(replace(HandoffRequest { reservation: Some(wrong), ..x }).is_err());
    assert!(ledger.pending_handoff_stage(y, Some(first), None, 102).is_err());
    assert_eq!(receipt("X").pending_stage, Some(first));
    let rollback = ledger.atomic::<(), LedgerError>(|| {
        replace(y)?;
        Err(LedgerError::StaleHandoff)
    });
    assert!(rollback.is_err());
    assert_eq!(receipt("X").pending_stage, Some(first));
    assert!(ledger.operation_receipt_get("person", "Y").unwrap().is_none());
    let second = replace(y).unwrap();
    assert!(second > first);
    assert_eq!(receipt("X").reply_json, "superseded");
    assert_eq!(receipt("X").pending_stage, None);
    assert_eq!(receipt("Y").pending_stage, Some(second));
    assert_eq!(ledger.stop_protection(&run).unwrap().unwrap().stage_id, None);
    assert!(ledger.pending_handoff_discard(1, first).is_err());
    let finish = |id| ledger.pending_handoff_finish(1, id, HandoffOutcome::Moved, Some("moved"), 104);
    assert!(matches!(finish(second), Err(LedgerError::StopUnconfirmed)));
    assert!(ledger.record_stop_proof(&run, 103).unwrap());
    assert!(finish(first).is_err());
    assert!(ledger.pending_handoff_finish(1, first, HandoffOutcome::Blocked, Some("blocked"), 104).is_err());
    assert!(ledger.pending_handoff_finish(1, second, HandoffOutcome::Moved, None, 104).is_err());
    assert_eq!(receipt("Y").pending_stage, Some(second));
    ledger
        .atomic::<_, LedgerError>(|| {
            finish(second)?;
            ledger.task_set_assignee(1, Some(2), 104)
        })
        .unwrap();
    assert_eq!(receipt("Y").reply_json, "moved");
    assert_eq!(receipt("X").reply_json, "superseded");
    assert!(matches!(ledger.pending_handoff_stage(y, None, None, 105), Err(LedgerError::ReceiptExists)));
    assert!(finish(second).is_err());
    assert!(ledger.pending_handoff_get(1).unwrap().is_none());
    assert_eq!(ledger.task(1).unwrap().unwrap().assignee, Some(2));
}

#[test]
fn only_the_person_can_stage_a_move() {
    let ledger = Ledger::in_memory().unwrap();
    let run = quota_work(&ledger);
    for asked in [HandoffRun::Begin(&run), HandoffRun::AfterTurn, HandoffRun::AwaitTurn(&run)] {
        for asked_by in [Party::Board, Party::Member(3)] {
            let request = HandoffRequest { asked_by, ..quota_request(asked) };
            assert!(matches!(ledger.pending_handoff_stage(request, None, None, 100), Err(LedgerError::StaleHandoff)));
        }
        assert!(ledger.pending_handoff_get(1).unwrap().is_none());
        assert!(ledger.stop_protection(&run).unwrap().is_none());
    }
}

#[test]
fn quota_stop_proof_is_bound_to_the_run_and_retired_key_not_the_stage() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    let old = quota_work(&store);
    let seat = StopRun { task_id: None, pane_id: "seat".into(), ..old.clone() };
    store.protect_stop(&old).unwrap();
    store.protect_stop(&seat).unwrap();
    for wrong in [
        StopRun { task_id: None, ..old.clone() },
        StopRun { member_id: 2, ..old.clone() },
        StopRun { pane_id: "other".into(), ..old.clone() },
        StopRun { run_gen: 8, ..old.clone() },
        StopRun { host_open: 2, ..old.clone() },
    ] {
        assert!(!store.record_stop_proof(&wrong, 1).unwrap());
    }
    assert!(store.stop_unproven(1, Some(1)).unwrap());
    assert!(store.stop_unproven(1, None).unwrap());
    assert!(!store.stop_unproven(1, Some(2)).unwrap());
    assert!(store.record_stop_proof(&seat, 2).unwrap());
    assert!(!store.record_stop_proof(&seat, 3).unwrap());
    assert!(!store.stop_unproven(1, None).unwrap());
    drop(store);
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.host_open(), old.host_open + 1);
    assert_eq!(store.stop_protection(&seat).unwrap().unwrap().proven_at_ms, Some(2));
    let later = StopRun { host_open: store.host_open(), ..old.clone() };
    store.protect_stop(&later).unwrap();
    assert!(!store.record_stop_proof(&old, 4).unwrap());
    assert_eq!(store.stop_protection(&later).unwrap().unwrap().proven_at_ms, None);
    assert!(store.record_stop_proof(&later, 5).unwrap());
    assert_eq!(store.stop_protection(&old).unwrap().unwrap().proven_at_ms, None);
    store.task_delete(1, 6).unwrap();
    drop(store);
    let store = Ledger::open(&path).unwrap();
    assert!(store.stop_unproven(1, Some(1)).unwrap());
    assert!(!store.stop_unproven(1, Some(2)).unwrap());
    assert!(!store.stop_unproven(1, None).unwrap());
    store.project_remove(1).unwrap();
    assert!(store.stop_protection(&old).unwrap().is_none());
    assert!(store.stop_protection(&later).unwrap().is_none());
}

#[test]
fn quota_interrupted_reservation_reopens_blocked_with_or_without_proof() {
    for proven in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let store = Ledger::open(&path).unwrap();
        let run = quota_work(&store);
        let protection = store.protect_stop(&run).unwrap();
        let request =
            HandoffRequest { reservation: Some(quota_reservation("X")), ..quota_request(HandoffRun::Join(&run)) };
        let first = store.pending_handoff_stage(request, None, None, 100).unwrap();
        if proven {
            assert!(store.record_stop_proof(&run, 110).unwrap());
        }
        drop(store);
        for _ in 0..2 {
            let store = Ledger::open(&path).unwrap();
            let receipt = store.operation_receipt_get("person", "X").unwrap().unwrap();
            assert_eq!(receipt.pending_stage, None);
            assert_eq!(receipt.reply_json, "blocked");
            let h = store.pending_handoff_get(1).unwrap().unwrap();
            assert!(h.blocked);
            assert_eq!((h.stage_id, h.protection_id), (first, Some(protection)));
            assert_eq!(store.latest_stop(1, Some(1)).unwrap().unwrap().run, run);
            assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
            assert!(store.pending_handoff_finish(1, first, HandoffOutcome::Moved, None, 112).is_err());
            assert!(store.pending_handoff_stage(request, Some(first), None, 112).is_err());
            assert!(!store.record_stop_proof(&run, 113).unwrap());
        }
        let store = Ledger::open(&path).unwrap();
        let fresh = HandoffRequest { reservation: Some(quota_reservation("Y")), ..request };
        let next = store.pending_handoff_stage(fresh, Some(first), None, 120).unwrap();
        assert!(next > first);
        let moved = store.pending_handoff_finish(1, next, HandoffOutcome::Moved, Some("moved"), 121);
        if proven {
            moved.unwrap();
            assert!(!store.stop_unproven(1, Some(1)).unwrap());
            assert!(store.pending_handoff_get(1).unwrap().is_none());
        } else {
            assert!(matches!(moved, Err(LedgerError::StopUnconfirmed)));
            store.pending_handoff_finish(1, next, HandoffOutcome::Blocked, Some("blocked"), 121).unwrap();
            assert!(store.stop_unproven(1, Some(1)).unwrap());
            assert!(store.pending_handoff_get(1).unwrap().unwrap().blocked);
        }
        assert_eq!(store.operation_receipt_get("person", "X").unwrap().unwrap().reply_json, "blocked");
        let y = store.operation_receipt_get("person", "Y").unwrap().unwrap();
        assert_eq!(y.reply_json, if proven { "moved" } else { "blocked" });
        assert_eq!(y.pending_stage, None);
    }
}

/// A store opened beside its running host claims no generation and ends none of that host's
/// waits: its protected stop, staged move, pending receipt and claimed retry stay as they were,
/// and the host still proves its own stop. A host's own open after it claims the next generation
/// and ends them as ever. A store of another layout, or none, is refused and left as it is.
#[test]
fn a_store_opened_beside_its_host_claims_no_generation_and_leaves_its_waits() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let host = Ledger::open(&path).unwrap();
    let run = quota_work(&host);
    let protection = host.protect_stop(&run).unwrap();
    let request = HandoffRequest { reservation: Some(quota_reservation("X")), ..quota_request(HandoffRun::Join(&run)) };
    let stage = host.pending_handoff_stage(request, None, None, 100).unwrap();
    let (block, _) = host.member_block_record(1, Some(2), &usage_refused(100, None)).unwrap();
    let attempt = host.member_retry_claim(block.key(), RetryTrigger::Manual, 100).unwrap();
    let generation = |store: &Ledger| {
        store.conn().query_row("SELECT host_open FROM host_generation", [], |row| row.get::<_, i64>(0)).unwrap()
    };
    for _ in 0..2 {
        let beside = Ledger::open_beside_its_host(&path).unwrap();
        assert_eq!((beside.host_open(), generation(&beside)), (host.host_open(), host.host_open()));
        let h = beside.pending_handoff_get(1).unwrap().unwrap();
        assert!(!h.blocked);
        assert_eq!((h.stage_id, h.protection_id), (stage, Some(protection)));
        assert_eq!(beside.operation_receipt_get("person", "X").unwrap().unwrap().pending_stage, Some(stage));
        assert_eq!(beside.member_block(1).unwrap().unwrap().attempt, Some(attempt));
    }
    assert!(host.record_stop_proof(&run, 110).unwrap());
    drop(host);

    let next = Ledger::open(&path).unwrap();
    assert_eq!(next.host_open(), run.host_open + 1);
    assert_eq!(generation(&next), run.host_open + 1);
    assert!(next.pending_handoff_get(1).unwrap().unwrap().blocked);
    let receipt = next.operation_receipt_get("person", "X").unwrap().unwrap();
    assert_eq!((receipt.pending_stage, receipt.reply_json.as_str()), (None, "blocked"));
    assert_eq!(next.member_block(1).unwrap().unwrap().attempt, None);
    drop(next);

    let none = tmp.path().join("none.sqlite3");
    assert!(Ledger::open_beside_its_host(&none).is_err());
    assert!(!none.exists());
}

/// `QM-05`: a manual "After turn" request is bound to its run's own protection from the start.
/// The binding holds nothing back while that run is in its turn; a request in its place for the
/// same run keeps it, one for another run is refused; a withdrawn request takes it away; a stop
/// of that run begins the request on it; and a request whose run cannot be proven is frozen.
#[test]
fn manual_after_turn_request_is_bound_to_its_run() {
    let store = Ledger::in_memory().unwrap();
    let run = quota_work(&store);
    let asked = |run| quota_request(HandoffRun::AwaitTurn(run));
    let first = store.pending_handoff_stage(asked(&run), None, None, 100).unwrap();
    let bound = store.stop_protection(&run).unwrap().unwrap();
    assert_eq!(bound.stage_id, Some(first));
    let waiting = store.pending_handoff_get(1).unwrap().unwrap();
    assert!(waiting.after_turn && !waiting.blocked && waiting.protection_id == Some(bound.id));
    assert!(!store.stop_unproven(1, Some(1)).unwrap());
    assert_eq!(store.manual_moves_unsettled().unwrap(), [waiting]);
    let second = store.pending_handoff_stage(asked(&run), Some(first), None, 101).unwrap();
    assert_eq!(store.pending_handoff_get(1).unwrap().unwrap().protection_id, Some(bound.id));
    let other = StopRun { run_gen: run.run_gen + 1, ..run.clone() };
    assert!(store.pending_handoff_stage(asked(&other), Some(second), None, 102).is_err());
    assert!(store.pending_after_turn_begin(1, second).is_err());
    // Withdrawn: nothing of it is left to prove.
    store.pending_handoff_discard(1, second).unwrap();
    assert!(store.stop_protection(&run).unwrap().is_none());
    assert!(!store.stop_unproven(1, Some(1)).unwrap());
    // Bound again; a stop of that run begins the request on that one protection.
    let third = store.pending_handoff_stage(asked(&run), None, None, 103).unwrap();
    let id = store.stop_protection(&run).unwrap().unwrap().id;
    assert_eq!(store.protect_stop(&run).unwrap(), id);
    let begun = store.pending_handoff_get(1).unwrap().unwrap();
    assert!(!begun.after_turn && !begun.blocked && begun.stage_id == third && begun.protection_id == Some(id));
    assert!(store.stop_unproven(1, Some(1)).unwrap());
    assert!(store.protect_stop(&run).is_err());
    assert!(store.pending_after_turn_block(1, third).is_err());
    assert!(store.pending_handoff_finish(1, third, HandoffOutcome::Moved, None, 104).is_err());
    assert!(store.record_stop_proof(&run, 105).unwrap());
    store.pending_handoff_finish(1, third, HandoffOutcome::Moved, None, 106).unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    // A request whose run can no longer be proven: frozen, and nothing may take its place but
    // an explicit recovery on that run's own proof.
    let lost = StopRun { run_gen: run.run_gen + 2, ..run.clone() };
    let fourth = store.pending_handoff_stage(asked(&lost), None, None, 107).unwrap();
    store.pending_after_turn_block(1, fourth).unwrap();
    let frozen = store.pending_handoff_get(1).unwrap().unwrap();
    assert!(frozen.blocked && !frozen.after_turn);
    assert!(store.stop_unproven(1, Some(1)).unwrap());
    assert!(store.manual_moves_unsettled().unwrap().is_empty());
    let next = StopRun { run_gen: run.run_gen + 3, ..run.clone() };
    assert!(store.pending_handoff_stage(asked(&next), Some(fourth), None, 108).is_err());
    assert!(store.pending_after_turn_begin(1, fourth).is_err());
}

/// `QM-05`: a manual "After turn" request whose run's end is proven while it still waits (the
/// host's orderly close) is begun on that proof and finished with it; one not proven is not.
#[test]
fn manual_after_turn_request_is_made_on_its_runs_proof_only() {
    let store = Ledger::in_memory().unwrap();
    let run = quota_work(&store);
    let stage = store.pending_handoff_stage(quota_request(HandoffRun::AwaitTurn(&run)), None, None, 100).unwrap();
    assert!(store.pending_after_turn_begin(1, stage).is_err());
    assert!(store.pending_handoff_finish(1, stage, HandoffOutcome::Moved, None, 101).is_err());
    assert!(store.record_stop_proof(&run, 102).unwrap());
    assert!(!store.stop_unproven(1, Some(1)).unwrap());
    store.pending_after_turn_begin(1, stage).unwrap();
    store.pending_handoff_finish(1, stage, HandoffOutcome::Moved, None, 103).unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    assert!(store.stop_protection(&run).unwrap().unwrap().proven_at_ms.is_some());
}

/// A stage taken over by another for the same run, then not committed: the task stays with its
/// member, and only the current stage can say so.
#[test]
fn quota_staged_move_supersession_and_prevented_commit() {
    let ledger = Ledger::in_memory().unwrap();
    let run = quota_work(&ledger);
    let first = ledger.pending_handoff_stage(quota_request(HandoffRun::Begin(&run)), None, None, 100).unwrap();
    let second = ledger.pending_handoff_stage(quota_request(HandoffRun::Join(&run)), Some(first), None, 101).unwrap();
    assert_eq!(ledger.stop_protection(&run).unwrap().unwrap().stage_id, Some(first));
    assert!(ledger.record_stop_proof(&run, 103).unwrap());
    let finish = |stage| ledger.pending_handoff_finish(1, stage, HandoffOutcome::MoveNotCommitted, None, 104);
    assert!(finish(first).is_err());
    assert_eq!(ledger.pending_handoff_get(1).unwrap().unwrap().stage_id, second);
    finish(second).unwrap();
    assert!(ledger.pending_handoff_get(1).unwrap().is_none());
    assert_eq!(ledger.task(1).unwrap().unwrap().assignee, Some(1));
}

#[test]
fn quota_after_turn_and_stage_cascades_do_not_grant_proof() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    let base = quota_work(&store);
    let id = store.pending_handoff_stage(quota_request(HandoffRun::AfterTurn), None, None, 100).unwrap();
    drop(store);
    let store = Ledger::open(&path).unwrap();
    let h = store.pending_handoff_get(1).unwrap().unwrap();
    assert!(h.after_turn && !h.blocked);
    assert_eq!((h.stage_id, h.asked_by), (id, Party::Person));
    assert!(store.pending_handoff_finish(1, id, HandoffOutcome::Moved, None, 101).is_err());
    store.pending_handoff_discard(1, id).unwrap();
    let run = StopRun { host_open: store.host_open(), ..base };
    let request =
        HandoffRequest { reservation: Some(quota_reservation("X")), ..quota_request(HandoffRun::Begin(&run)) };
    let next = store.pending_handoff_stage(request, None, None, 102).unwrap();
    assert!(next > id);
    // Its target deleted, the stage goes with its pending reply; the stop it began stays unproven.
    store.exec("DELETE FROM members WHERE id = 2", []).unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    assert!(store.operation_receipt_get("person", "X").unwrap().is_none());
    assert!(store.stop_unproven(1, Some(1)).unwrap());
    assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
    let replace = HandoffRequest { to_member: 3, run: HandoffRun::Join(&run), ..request };
    store.pending_handoff_stage(replace, None, None, 104).unwrap();
    store.task_delete(1, 105).unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    assert!(store.operation_receipt_get("person", "X").unwrap().is_none());
    assert!(store.stop_unproven(1, Some(1)).unwrap());
}

#[test]
fn quota_late_proof_releases_the_key_but_cannot_complete_a_blocked_operation() {
    let store = Ledger::in_memory().unwrap();
    let run = quota_work(&store);
    let id = store.pending_handoff_stage(quota_request(HandoffRun::Begin(&run)), None, None, 100).unwrap();
    store.pending_handoff_finish(1, id, HandoffOutcome::Blocked, None, 101).unwrap();
    assert!(store.stop_unproven(1, Some(1)).unwrap());
    assert!(store.pending_handoff_get(1).unwrap().unwrap().blocked);
    assert!(store.record_stop_proof(&run, 102).unwrap());
    assert!(!store.stop_unproven(1, Some(1)).unwrap());
    assert!(store.pending_handoff_finish(1, id, HandoffOutcome::Moved, None, 103).is_err());
    assert!(store.pending_handoff_get(1).unwrap().unwrap().blocked);
    let fresh = store.pending_handoff_stage(quota_request(HandoffRun::Join(&run)), Some(id), None, 104).unwrap();
    store
        .atomic::<_, LedgerError>(|| {
            store.pending_handoff_finish(1, fresh, HandoffOutcome::Moved, None, 105)?;
            store.task_set_assignee(1, Some(2), 105)
        })
        .unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(2));
    assert!(!store.stop_unproven(1, Some(2)).unwrap());
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum StopProof {
    BeforeDeletion,
    AfterDeletion,
    Lost,
}

/// Synthetic FK cascade. Ordinary leave keeps the member, and project removal deletes tasks first.
fn blocked_target_deleted(proof: StopProof) {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    let run = quota_work(&store);
    let guard = store.protect_stop(&run).unwrap();
    let x = HandoffRequest { reservation: Some(quota_reservation("X")), ..quota_request(HandoffRun::Join(&run)) };
    let old = store.pending_handoff_stage(x, None, None, 100).unwrap();
    store.pending_handoff_finish(1, old, HandoffOutcome::Blocked, Some("blocked"), 101).unwrap();
    let receipt_x = store.operation_receipt_get("person", "X").unwrap().unwrap();
    assert_eq!(receipt_x.reply_json, "blocked");
    assert!(receipt_x.pending_stage.is_none());
    store.member_leave(2, 102).unwrap();
    assert!(store.member(2).unwrap().is_some());
    let stage = store.pending_handoff_get(1).unwrap().unwrap();
    assert!(stage.blocked);
    assert_eq!((stage.stage_id, stage.protection_id), (old, Some(guard)));

    if proof == StopProof::BeforeDeletion {
        assert!(store.record_stop_proof(&run, 103).unwrap());
    }
    store.exec("DELETE FROM members WHERE id = 2", []).unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    assert_eq!(store.stop_unproven(1, Some(1)).unwrap(), proof != StopProof::BeforeDeletion);
    if proof == StopProof::AfterDeletion {
        assert!(store.record_stop_proof(&run, 104).unwrap());
    }
    assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
    drop(store);

    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    assert_eq!(store.stop_protection(&run).unwrap().unwrap().id, guard);
    assert_eq!(store.stop_unproven(1, Some(1)).unwrap(), proof == StopProof::Lost);
    assert!(!store.record_stop_proof(&run, 105).unwrap());
    assert_eq!(store.operation_receipt_get("person", "X").unwrap().unwrap(), receipt_x);

    let y = HandoffRequest { to_member: 3, reservation: Some(quota_reservation("Y")), ..x };
    let fresh = store.pending_handoff_stage(y, None, None, 106).unwrap();
    assert!(fresh > old);
    assert!(store.pending_handoff_discard(1, old).is_err());
    assert!(store.pending_handoff_finish(1, old, HandoffOutcome::Moved, Some("stale"), 107).is_err());
    let stage = store.pending_handoff_get(1).unwrap().unwrap();
    assert_eq!((stage.stage_id, stage.protection_id), (fresh, Some(guard)));
    let moved = store.atomic::<_, LedgerError>(|| {
        store.task_set_assignee(1, Some(3), 108)?;
        store.pending_handoff_finish(1, fresh, HandoffOutcome::Moved, Some("moved"), 108)
    });
    let reply = if proof == StopProof::Lost {
        assert!(matches!(moved, Err(LedgerError::StopUnconfirmed)));
        assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
        store.pending_handoff_finish(1, fresh, HandoffOutcome::Blocked, Some("blocked"), 109).unwrap();
        assert!(store.stop_unproven(1, Some(1)).unwrap());
        assert!(store.pending_handoff_get(1).unwrap().unwrap().blocked);
        "blocked"
    } else {
        moved.unwrap();
        assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(3));
        assert!(store.pending_handoff_get(1).unwrap().is_none());
        "moved"
    };
    let receipt_y = store.operation_receipt_get("person", "Y").unwrap().unwrap();
    assert_eq!(receipt_y.reply_json, reply);
    assert!(receipt_y.pending_stage.is_none());
    assert_eq!(store.operation_receipt_get("person", "X").unwrap().unwrap(), receipt_x);
}

#[test]
fn quota_blocked_target_deleted_after_proof() {
    blocked_target_deleted(StopProof::BeforeDeletion);
}

#[test]
fn quota_blocked_target_deleted_before_proof() {
    blocked_target_deleted(StopProof::AfterDeletion);
}

#[test]
fn quota_blocked_target_deleted_lost_proof() {
    blocked_target_deleted(StopProof::Lost);
}

fn reminder(member_id: i64, task_id: Option<i64>, head: i64) -> Reminder {
    Reminder { member_id, task_id, head, run_gen: 3, thread: format!("thread-{head}"), sent_at_ms: 1_000 }
}

#[test]
fn one_reminder_stands_for_a_member_and_task_until_it_is_cleared() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let ledger = Ledger::open(&path).unwrap();
    seed_work(&ledger);
    assert_eq!(ledger.reminder_of(1, None).unwrap(), None);
    assert!(!ledger.reminder_clear(1, None).unwrap());

    // The member's own terminal and each of its tasks' have one of their own.
    let standing = [reminder(1, None, 10), reminder(1, Some(1), 11), reminder(1, Some(2), 12)];
    for one in &standing {
        assert_eq!(ledger.reminder_set(one).unwrap(), ReminderSet::Written);
    }
    // Whatever another says of its head, its run or its conversation, the first one stands.
    for one in &standing {
        let later = Reminder { run_gen: 4, sent_at_ms: 2_000, ..reminder(1, one.task_id, 20) };
        assert_eq!(ledger.reminder_set(&later).unwrap(), ReminderSet::Standing(one.clone()));
        assert_eq!(ledger.reminder_of(1, one.task_id).unwrap().as_ref(), Some(one));
    }
    // Written within a larger change that fails, it goes with it.
    let undone: Result<(), LedgerError> = ledger.atomic(|| {
        assert_eq!(ledger.reminder_set(&reminder(1, Some(3), 13))?, ReminderSet::Written);
        Err(LedgerError::Unknown("undone".to_owned()))
    });
    assert!(undone.is_err());
    assert_eq!(ledger.reminder_of(1, Some(3)).unwrap(), None);
    // One for no member there is refused, not taken for written.
    assert!(ledger.reminder_set(&reminder(99, None, 14)).is_err());

    // Opened again, and once more, the store and what stands in it are as they were.
    let before = (layout_of(&ledger.conn()), rows_of(&ledger.conn()));
    drop(ledger);
    for _ in 0..2 {
        let again = Ledger::open(&path).unwrap();
        assert_eq!((layout_of(&again.conn()), rows_of(&again.conn())), before);
    }

    let ledger = Ledger::open(&path).unwrap();
    assert!(ledger.reminder_clear(1, Some(1)).unwrap());
    assert!(!ledger.reminder_clear(1, Some(1)).unwrap(), "cleared once");
    assert_eq!(ledger.reminder_of(1, Some(1)).unwrap(), None);
    assert_eq!(ledger.reminder_of(1, None).unwrap().as_ref(), Some(&standing[0]), "its own stands");
    assert_eq!(ledger.reminder_of(1, Some(2)).unwrap().as_ref(), Some(&standing[2]), "its other task's stands");
    assert_eq!(ledger.reminder_set(&reminder(1, Some(1), 21)).unwrap(), ReminderSet::Written);
}

#[test]
fn a_deleted_members_reminders_go_with_it_and_no_others() {
    let ledger = Ledger::in_memory().unwrap();
    let mut members = Vec::new();
    for slug in ["one", "two"] {
        let project = ledger.project_add(slug, slug, &format!("/work/{slug}"), 1).unwrap();
        for name in ["w1", "w2"] {
            let pass = format!("{slug}-{name}");
            let id = ledger.member_add(&member(project.id, name, MemberRole::Worker, &pass), 1).unwrap().id;
            for task in [None, Some(7)] {
                assert_eq!(ledger.reminder_set(&reminder(id, task, id)).unwrap(), ReminderSet::Written);
            }
            members.push(id);
        }
    }
    let left = || -> Vec<i64> {
        members.iter().copied().filter(|id| ledger.reminder_of(*id, Some(7)).unwrap().is_some()).collect()
    };
    ledger.exec("DELETE FROM members WHERE id = ?1", [members[0]]).unwrap();
    assert_eq!(ledger.reminder_of(members[0], None).unwrap(), None);
    assert_eq!(left(), members[1..]);
    // A removed project's members are deleted, and their reminders with them.
    ledger.project_remove(1).unwrap();
    assert_eq!(left(), members[2..]);
}

#[test]
fn member_leave_and_task_delete_clear_their_reminders_and_no_others() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("p", "P", "/work/p", 1).unwrap();
    let w1 = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "p-1"), 1).unwrap();
    let b1 = ledger.member_add(&member(project.id, "b1", MemberRole::Worker, "p-b1"), 1).unwrap();
    let w2 = ledger.member_add(&member(project.id, "w2", MemberRole::Worker, "p-2"), 1).unwrap();
    let t1 = ledger.task_add(project.id, "One", "Do one", 1).unwrap();
    let t2 = ledger.task_add(project.id, "Two", "Do two", 1).unwrap();

    for (m, t) in [
        (w1.id, None),
        (w1.id, Some(t1.id)),
        (b1.id, Some(t1.id)),
        (w2.id, None),
        (w2.id, Some(t1.id)),
        (w2.id, Some(t2.id)),
    ] {
        assert_eq!(ledger.reminder_set(&reminder(m, t, m)).unwrap(), ReminderSet::Written);
    }

    // Deleting a task removes its reminders across members, leaving own-terminal and other tasks intact.
    ledger.task_delete(t1.id, 2).unwrap();
    assert_eq!(ledger.reminder_of(w1.id, Some(t1.id)).unwrap(), None);
    assert_eq!(ledger.reminder_of(b1.id, Some(t1.id)).unwrap(), None);
    assert_eq!(ledger.reminder_of(w2.id, Some(t1.id)).unwrap(), None);
    assert!(ledger.reminder_of(w1.id, None).unwrap().is_some());
    assert!(ledger.reminder_of(w2.id, None).unwrap().is_some());
    assert!(ledger.reminder_of(w2.id, Some(t2.id)).unwrap().is_some());

    // Soft-leaving a member removes its own reminders alone: no other member leaves with it.
    assert_eq!(ledger.reminder_set(&reminder(b1.id, None, 99)).unwrap(), ReminderSet::Written);
    ledger.member_leave(w1.id, 3).unwrap();
    assert_eq!(ledger.reminder_of(w1.id, None).unwrap(), None);
    assert!(ledger.reminder_of(b1.id, None).unwrap().is_some());
    assert!(!ledger.member(b1.id).unwrap().unwrap().left);
    assert!(ledger.reminder_of(w2.id, None).unwrap().is_some());
    assert!(ledger.reminder_of(w2.id, Some(t2.id)).unwrap().is_some());

    // Direct single-member cleanup clears both own and task reminders for that member.
    ledger.reminder_clear_for_member(w2.id).unwrap();
    assert_eq!(ledger.reminder_of(w2.id, None).unwrap(), None);
    assert_eq!(ledger.reminder_of(w2.id, Some(t2.id)).unwrap(), None);
}

#[test]
fn outcome_and_process_notice_constraints_reject_invalid_values() {
    let fresh = Ledger::in_memory().unwrap();
    let project = fresh.project_add("demo", "Demo", "/demo", 1).unwrap();
    let w1 = fresh.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w1"), 1).unwrap();
    fresh.task_add(project.id, "One", "b", 1).unwrap();
    fresh.member_processes_set_left_alone_said(w1.id, "boot", &[(101, 1, 1, 0, None)]).unwrap();
    let conn = fresh.conn();
    for refused in [
        "UPDATE tasks SET outcome = 'done'",
        "UPDATE member_processes SET left_alone_said = 2",
        "UPDATE member_processes SET left_alone_said = NULL",
    ] {
        assert!(conn.execute(refused, []).is_err(), "{refused}");
    }
    assert!(conn.execute("UPDATE tasks SET outcome = 'partial'", []).unwrap() > 0);
}

/// `TO-01`: only a finished task that came out a success releases what needs it, by
/// the store's rule and by the task's own, after the store is opened again too. A correction to
/// a success releases it, and an outcome said of a task not finished yet does not.
#[test]
fn only_a_finished_success_releases_what_needs_it() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let outcomes = [None, Some(TaskOutcome::Success), Some(TaskOutcome::Partial), Some(TaskOutcome::Blocked)];
    let states = [TaskState::Working, TaskState::Done, TaskState::Finished, TaskState::Cancelled];
    let (dependent, mut unmet, mut held_by_outcome) = {
        let store = Ledger::open(&path).unwrap();
        let project = store.project_add("demo", "Demo", "/demo", 1).unwrap();
        let dependent = store.task_add(project.id, "Dependent", "b", 1).unwrap().id;
        let (mut unmet, mut held_by_outcome) = (Vec::new(), Vec::new());
        for state in states {
            for outcome in outcomes {
                let id = store.task_add(project.id, "Need", "b", 2).unwrap().id;
                store.task_set_state(id, state, 3).unwrap();
                store.task_set_outcome(id, outcome, 4).unwrap();
                store.task_dependencies_add(dependent, &[id]).unwrap();
                let over = state == TaskState::Finished;
                let success = matches!(outcome, None | Some(TaskOutcome::Success));
                if !(over && success) {
                    unmet.push(id);
                }
                if over && !success {
                    held_by_outcome.push(id);
                }
                let task = store.task(id).unwrap().unwrap();
                assert_eq!((task.state, task.outcome, task.changed_at_ms), (state, outcome, 4));
                assert_eq!(task.satisfies_need(), over && success, "{state:?} {outcome:?}");
            }
        }
        (dependent, unmet, held_by_outcome)
    };
    let store = Ledger::open(&path).unwrap();
    assert_eq!(held_by_outcome.len(), 2);
    assert_eq!(store.task_dependencies_unfinished(dependent).unwrap(), unmet);
    // Corrected, or no longer said: each is met.
    for (id, outcome) in held_by_outcome.drain(..).zip([Some(TaskOutcome::Success), None]) {
        store.task_set_outcome(id, outcome, 5).unwrap();
        unmet.retain(|need| *need != id);
        assert_eq!(store.task_dependencies_unfinished(dependent).unwrap(), unmet);
    }
}

/// A project archived stays archived over the store being opened again, as of when it was, and
/// restored it reads as not; nothing else of it or of the project beside it in its folder changes.
#[test]
fn a_project_archived_stays_archived_until_restored_over_a_reopen() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let archived_at = |store: &Ledger, id: i64| -> Option<i64> {
        store.conn().query_row("SELECT archived_at_ms FROM projects WHERE id = ?1", [id], |row| row.get(0)).unwrap()
    };
    let (alpha, beta) = {
        let store = Ledger::open(&path).unwrap();
        let alpha = store.project_add("alpha", "Alpha", "/work/shared", 1).unwrap();
        let beta = store.project_add("beta", "Beta", "/work/shared", 2).unwrap();
        assert!(!alpha.archived && !beta.archived);
        store.member_add(&member(alpha.id, "chief", MemberRole::Chief, "p-chief"), 3).unwrap();
        store.task_add(alpha.id, "Kept", "b", 4).unwrap();
        store.project_set_archived(alpha.id, Some(1_234)).unwrap();
        (alpha, beta)
    };

    let store = Ledger::open(&path).unwrap();
    let read = store.project(alpha.id).unwrap().unwrap();
    assert_eq!(read, Project { archived: true, ..alpha.clone() });
    assert_eq!(archived_at(&store, alpha.id), Some(1_234));
    assert_eq!(store.project_by_slug("alpha").unwrap().unwrap(), read);
    assert_eq!(store.project(beta.id).unwrap().unwrap(), beta, "the project beside it is not archived");
    assert_eq!((store.members(alpha.id).unwrap().len(), store.tasks(alpha.id).unwrap().len()), (1, 1));

    store.project_set_archived(alpha.id, None).unwrap();
    drop(store);
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.projects().unwrap(), [alpha.clone(), beta]);
    assert_eq!(archived_at(&store, alpha.id), None);
}

/// `PPN-01`: what the member's line said was left alone is kept by its process's identity, over
/// a store opened again. Of a process written down already nothing else of its row changes; one
/// that was not is written down as dealt with by a host, so it is never one to end.
#[test]
fn a_process_said_to_be_left_alone_stays_said_until_it_is_taken_back() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let written = SeenProcess {
        boot: "boot".to_owned(),
        pid: 101,
        unique: u64::MAX,
        version: 1,
        closed: Closed::No,
        terminal: u64::MAX - 1,
        task_id: Some(1),
        left_alone_said: false,
    };
    let (w1, w2, task) = {
        let store = Ledger::open(&path).unwrap();
        let project = store.project_add("demo", "Demo", "/demo", 1).unwrap();
        let add = |name: &str| store.member_add(&member(project.id, name, MemberRole::Worker, name), 1).unwrap().id;
        let (w1, w2) = (add("w1"), add("w2"));
        let task = store.task_add(project.id, "One", "b", 1).unwrap().id;
        assert_eq!(written.task_id, Some(task));
        for member in [w1, w2] {
            store.member_process_seen(member, &written).unwrap();
        }
        assert_eq!(store.member_processes(w1).unwrap(), std::slice::from_ref(&written));
        // One of w1's was written down, said here with another number, terminal and task; the
        // other was not seen while its terminal ran.
        let said = [(999, written.unique, 1, 5, Some(99)), (202, 2, 4, 0, Some(task))];
        store.member_processes_set_left_alone_said(w1, "boot", &said).unwrap();
        (w1, w2, task)
    };

    let store = Ledger::open(&path).unwrap();
    let said = SeenProcess { left_alone_said: true, ..written.clone() };
    let not_seen =
        SeenProcess { pid: 202, unique: 2, version: 4, closed: Closed::ByAHost, terminal: 0, ..said.clone() };
    // In the order of the store's signed numbers: the largest unique id first.
    assert_eq!(store.member_processes(w1).unwrap(), [said.clone(), not_seen.clone()]);
    assert_eq!(store.member_processes(w2).unwrap(), std::slice::from_ref(&written), "another member's");
    // Seen again, it is not written anew; said again, nothing changes.
    store.member_process_seen(w1, &written).unwrap();
    store.member_processes_set_left_alone_said(w1, "boot", &[(202, 2, 4, 0, None)]).unwrap();
    assert_eq!(store.member_processes(w1).unwrap(), [said.clone(), not_seen.clone()]);

    // The task it was of is deleted: the process still names it, and no key is broken.
    store.task_delete(task, 2).unwrap();
    assert_eq!(store.member_processes(w1).unwrap(), [said.clone(), not_seen.clone()]);

    // Taken back of one, by its identity whole: another version, or run of the machine, is not it.
    store.member_processes_clear_left_alone_said(w1, "boot", &[(2, 5)]).unwrap();
    store.member_processes_clear_left_alone_said(w1, "other", &[(2, 4)]).unwrap();
    assert_eq!(store.member_processes(w1).unwrap(), [said.clone(), not_seen.clone()]);
    store.member_processes_clear_left_alone_said(w1, "boot", &[(2, 4)]).unwrap();
    drop(store);
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.member_processes(w1).unwrap(), [said, SeenProcess { left_alone_said: false, ..not_seen }]);
}

#[test]
fn legacy_advisor_rows_reopen_without_rewrite_and_pool_in_slots_and_holds() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    {
        let store = Ledger::open(&path).unwrap();
        let project = store.project_add("demo", "Demo", "/demo", 1).unwrap();
        store
            .member_add(
                &NewMember {
                    project_id: project.id,
                    name: "ad1",
                    role: MemberRole::Advisor,
                    harness: "claude",
                    model: None,
                    effort: None,
                    model_name: None,
                    args: &[],
                    pass: "p-ad1",
                    tier: Some(Tier::Standard),
                    roles: &[MemberRole::Advisor],
                },
                1,
            )
            .unwrap();
        store
            .member_add(
                &NewMember {
                    project_id: project.id,
                    name: "ad1-b",
                    role: MemberRole::Advisor,
                    harness: "codex",
                    model: None,
                    effort: None,
                    model_name: None,
                    args: &[],
                    pass: "p-ad1-b",
                    tier: Some(Tier::Standard),
                    roles: &[MemberRole::Advisor],
                },
                2,
            )
            .unwrap();
        let task = store.task_add(project.id, "Research", "b", 3).unwrap();
        store
            .task_set_route(task.id, Some(Route { role: MemberRole::Advisor, tier: Tier::Standard, asked: None }))
            .unwrap();
    }

    // Reopen: zero LedgerError::Unknown and zero SQL row rewrites.
    let store = Ledger::open(&path).unwrap();
    let project = store.project_by_slug("demo").unwrap().unwrap();
    let members = store.members(project.id).unwrap();
    let ad1 = members.iter().find(|m| m.name == "ad1").unwrap();
    let ad1_b = members.iter().find(|m| m.name == "ad1-b").unwrap();
    assert_eq!(ad1.role, MemberRole::Advisor);
    assert_eq!(ad1.roles, vec![MemberRole::Advisor]);
    assert_eq!(ad1_b.role, MemberRole::Advisor);
    // Runtime pooling via slots() / holds(): Advisor maps to Architect, for each of two
    // independent members of one role and tier.
    for advisor in [ad1, ad1_b] {
        assert_eq!(advisor.slots(), vec![(MemberRole::Architect, Some(Tier::Standard))]);
        assert!(advisor.holds(MemberRole::Architect, Some(Tier::Standard)));
        assert!(advisor.holds(MemberRole::Advisor, Some(Tier::Standard)));
        assert!(!advisor.holds(MemberRole::Architect, Some(Tier::Complex)));
    }

    let tasks = store.tasks(project.id).unwrap();
    assert_eq!(tasks[0].route, Some(Route { role: MemberRole::Advisor, tier: Tier::Standard, asked: None }));
    // Raw SQL still holds literal `"advisor"` (no silent migration on reopen).
    let raw_role: String =
        store.one("SELECT role FROM members WHERE name = 'ad1'", [], |row| Ok(Ok(row.get(0)?))).unwrap().unwrap();
    let raw_route: String = store
        .one("SELECT route_role FROM tasks WHERE id = ?1", [tasks[0].id], |row| Ok(Ok(row.get(0)?)))
        .unwrap()
        .unwrap();
    assert_eq!(raw_role, "advisor");
    assert_eq!(raw_route, "advisor");
}

/// Makes a store of layout 53 at `path`, whose thread is 1 and whose host has `rules` for every
/// thread, and opens it: the thread has them, with the old Architect and Advisor pair put away.
fn upgraded_with_host_rules(path: &std::path::Path, rules: &str) -> Ledger {
    store_at(path, 53);
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(
        "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'shop', 'Shop', '/work/shop', 1);",
    )
    .unwrap();
    conn.execute_batch(A_WORKSPACE_EACH).unwrap();
    conn.execute("INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)", [rules]).unwrap();
    drop(conn);
    Ledger::open(path).unwrap()
}

#[test]
fn oe09_one_time_transition_archive_and_idempotent_reopen() {
    use cf_proto::RoleRulesArchive;

    let reopen_with = |seed_json: &str| -> (tempfile::TempDir, std::path::PathBuf, Ledger) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let ledger = upgraded_with_host_rules(&path, seed_json);
        (tmp, path, ledger)
    };

    // 1. Actual v4.0.0-alpha.33 stock default pair (architect + advisor):
    //    active architect starts empty, advisor removed, both backed up once in archive,
    //    other roles and unknown JSON keys preserved, reopen is an idempotent NO-OP.
    {
        let stock_arch = "Design cohesive modules with clear boundaries and minimal coupling. Favor extensible designs grounded in actual requirements. Avoid premature abstractions.";
        let stock_adv = "Consider existing solutions before proposing new ones. Evaluate alternatives against simplicity, effectiveness, maintainability and long-term cost.";
        let seed = serde_json::json!({
            "v": 1,
            "extra": {"keep": [1, 2]},
            "all": "Answer in English.",
            "roles": {
                "architect": stock_arch,
                "advisor": stock_adv,
                "worker": "Run tests.",
                "reviewer": "Cite lines.",
                "future_role": "Stay."
            }
        });
        let (_tmp, path, ledger) = reopen_with(&seed.to_string());
        let state = ledger.project_rules_state(1).unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("Answer in English.", ""));
        assert_eq!(state.rules.for_role(MemberRole::Advisor), ("Answer in English.", ""));
        assert_eq!(state.rules.for_role(MemberRole::Worker), ("Answer in English.", "Run tests."));
        assert_eq!(state.rules.for_role(MemberRole::Reviewer), ("Answer in English.", "Cite lines."));
        let archive = state.architect_archive.clone().expect("archive written once");
        assert!(archive.resolved_at_ms > 0, "expected real epoch ms timestamp");
        assert_eq!(archive.architect, stock_arch);
        assert_eq!(archive.advisor, stock_adv);
        let raw_once = stored_rules(&ledger);
        assert_eq!(raw_once["v"], serde_json::json!(1));
        assert_eq!(raw_once["extra"], serde_json::json!({"keep": [1, 2]}));
        assert_eq!(raw_once["roles"]["future_role"], serde_json::json!("Stay."));
        assert!(raw_once["roles"].get("architect").is_none());
        assert!(raw_once["roles"].get("advisor").is_none());
        assert_eq!(raw_once["architect_merge_archive"]["v"], serde_json::json!(1));
        let raw_str_once = raw_rules(&ledger);
        drop(ledger);

        // Reopen is an idempotent NO-OP (exact same JSON string & resolved_at_ms).
        let reopened = Ledger::open(&path).unwrap();
        assert_eq!(raw_rules(&reopened), raw_str_once);
        assert_eq!(reopened.project_rules_state(1).unwrap(), state);
    }

    // 2. alpha.33 custom pair & unresolved alpha.34 conflict
    //    active architect empty, advisor removed, both backed up once;
    //    post-transition save / "Use recommended rules" / clear + reopen never reapplies old text
    //    and keeps the archive intact.
    {
        let seed = r#"{"v":1,"all":"Be concise.","roles":{"architect":"Custom arch.","advisor":"Custom adv."}}"#;
        let (_tmp, path, ledger) = reopen_with(seed);
        let state = ledger.project_rules_state(1).unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("Be concise.", ""));
        let archive = state.architect_archive.clone().expect("archive");
        assert_eq!((archive.architect.as_str(), archive.advisor.as_str()), ("Custom arch.", "Custom adv."));
        assert!(stored_rules(&ledger).get("roles").is_none(), "empty roles object removed");

        // Save new unified architect rules (e.g. "Use recommended rules") and reopen -> preserved.
        let saved = set_role_rules(&ledger, MemberRole::Architect, "Recommended unified rules.").unwrap();
        assert_eq!(saved.rules.for_role(MemberRole::Architect), ("Be concise.", "Recommended unified rules."));
        assert_eq!(saved.architect_archive, Some(archive.clone()));
        drop(ledger);

        let reopened = Ledger::open(&path).unwrap();
        let after_save_reopen = reopened.project_rules_state(1).unwrap();
        assert_eq!(after_save_reopen, saved);

        // Clear architect rules and reopen -> stays empty (no automatic reapplication), archive kept.
        let cleared = set_role_rules(&reopened, MemberRole::Architect, "").unwrap();
        assert_eq!(cleared.rules.for_role(MemberRole::Architect), ("Be concise.", ""));
        assert_eq!(cleared.architect_archive, Some(archive));
        drop(reopened);

        let reopened_cleared = Ledger::open(&path).unwrap();
        assert_eq!(reopened_cleared.project_rules_state(1).unwrap(), cleared);
    }

    // 3. Legacy advisor-only -> active architect empty, advisor removed, archive has architect: "".
    {
        let seed = r#"{"v":1,"roles":{"advisor":"Advise only."}}"#;
        let (_tmp, path, ledger) = reopen_with(seed);
        let state = ledger.project_rules_state(1).unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("", ""));
        let archive = state.architect_archive.clone().expect("archive");
        assert_eq!((archive.architect.as_str(), archive.advisor.as_str()), ("", "Advise only."));
        assert!(stored_rules(&ledger).get("roles").is_none());
        let after_once = raw_rules(&ledger);
        drop(ledger);
        assert_eq!(raw_rules(&Ledger::open(&path).unwrap()), after_once);
    }

    // 4. Already-resolved alpha.34 with unified architect + existing archive -> preserved untouched.
    {
        let seed = r#"{"v":1,"architect_merge_archive":{"v":1,"resolved_at_ms":12345,"architect":"Old A","advisor":"Old B"},"roles":{"architect":"Unified choice."}}"#;
        let (_tmp, _path, ledger) = reopen_with(seed);
        assert_eq!(raw_rules(&ledger), seed);
        let state = ledger.project_rules_state(1).unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("", "Unified choice."));
        assert_eq!(
            state.architect_archive,
            Some(RoleRulesArchive { resolved_at_ms: 12_345, architect: "Old A".into(), advisor: "Old B".into() })
        );
    }

    // 5. Already-resolved alpha.34 with explicit Clear (no architect, existing archive) -> preserved untouched.
    {
        let seed =
            r#"{"v":1,"architect_merge_archive":{"v":1,"resolved_at_ms":12345,"architect":"Old A","advisor":"Old B"}}"#;
        let (_tmp, _path, ledger) = reopen_with(seed);
        assert_eq!(raw_rules(&ledger), seed);
        let state = ledger.project_rules_state(1).unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("", ""));
        assert_eq!(
            state.architect_archive,
            Some(RoleRulesArchive { resolved_at_ms: 12_345, architect: "Old A".into(), advisor: "Old B".into() })
        );
    }

    // 6. Ambiguous lone roles.architect (no advisor, no archive) -> preserved untouched.
    {
        let seed = r#"{"v":1,"roles":{"architect":"Lone architect rule."}}"#;
        let (_tmp, _path, ledger) = reopen_with(seed);
        assert_eq!(raw_rules(&ledger), seed);
        let state = ledger.project_rules_state(1).unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("", "Lone architect rule."));
        assert_eq!(state.architect_archive, None);
    }

    // 7. Empty "advisor": "" alongside nonempty roles.architect -> cleans up only empty "advisor",
    //    preserving nonempty roles.architect and any existing archive; lone empty "advisor": "" removes "roles".
    {
        let seed = r#"{"v":1,"architect_merge_archive":{"v":1,"resolved_at_ms":77,"architect":"A","advisor":"B"},"roles":{"architect":"Keep me.","advisor":""}}"#;
        let (_tmp, _path, ledger) = reopen_with(seed);
        let state = ledger.project_rules_state(1).unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("", "Keep me."));
        assert_eq!(
            state.architect_archive,
            Some(RoleRulesArchive { resolved_at_ms: 77, architect: "A".into(), advisor: "B".into() })
        );
        let raw = stored_rules(&ledger);
        assert!(raw["roles"].get("advisor").is_none());
        assert_eq!(raw["roles"]["architect"], serde_json::json!("Keep me."));

        let sole_empty_adv = r#"{"v":1,"roles":{"advisor":""}}"#;
        let (_tmp2, _path2, ledger2) = reopen_with(sole_empty_adv);
        assert_eq!(stored_rules(&ledger2), serde_json::json!({"v": 1}));
        assert_eq!(ledger2.project_rules_state(1).unwrap().architect_archive, None);
    }

    // 8a. Existing v1 archive that ALREADY covers the incoming active texts -> reused directly
    //     with no duplicate backup key added, while clearing legacy active architect/advisor.
    {
        let archive_json = r#"{"v":1,"resolved_at_ms":100,"architect":"Arch.","advisor":"Adv."}"#;
        let seed = format!(
            r#"{{"v":1,"architect_merge_archive":{archive_json},"roles":{{"architect":"Arch.","advisor":"Adv.","worker":"Code."}}}}"#
        );
        let (_tmp, path, ledger) = reopen_with(&seed);
        let raw = stored_rules(&ledger);
        assert_eq!(raw["architect_merge_archive"], serde_json::from_str::<serde_json::Value>(archive_json).unwrap());
        assert!(raw.get("architect_transition_backup").is_none());
        assert!(raw["roles"].get("architect").is_none());
        assert!(raw["roles"].get("advisor").is_none());
        assert_eq!(
            ledger.project_rules_state(1).unwrap().architect_archive,
            Some(RoleRulesArchive { resolved_at_ms: 100, architect: "Arch.".into(), advisor: "Adv.".into() })
        );
        drop(ledger);
        assert_eq!(
            Ledger::open(&path).unwrap().project_rules_state(1).unwrap().architect_archive,
            Some(RoleRulesArchive { resolved_at_ms: 100, architect: "Arch.".into(), advisor: "Adv.".into() })
        );
    }

    // 8b. Existing architect_merge_archive that does NOT cover incoming active texts (different v1,
    //     v2, or non-object) + legacy advisor -> existing backup preserved verbatim AND uncovered
    //     active texts retained in `architect_transition_backup`, recoverable across reopen, save,
    //     and clear.
    for (archive_json, expect_orig_a, expect_orig_b) in [
        (r#"{"v":1,"resolved_at_ms":100,"architect":"Original A","advisor":"Original B"}"#, true, true),
        (r#"{"v":2,"resolved_at_ms":200,"architect":"Future A","advisor":"Future B","extra":true}"#, false, false),
        (r#"["unexpected"]"#, false, false),
    ] {
        let seed = format!(
            r#"{{"v":1,"architect_merge_archive":{archive_json},"roles":{{"architect":"Arch.","advisor":"Adv.","worker":"Code."}}}}"#
        );
        let (_tmp, path, ledger) = reopen_with(&seed);
        let raw = stored_rules(&ledger);
        assert_eq!(
            raw["architect_merge_archive"],
            serde_json::from_str::<serde_json::Value>(archive_json).unwrap(),
            "{archive_json}"
        );
        assert!(raw["roles"].get("architect").is_none(), "{archive_json}");
        assert!(raw["roles"].get("advisor").is_none(), "{archive_json}");
        assert_eq!(raw["roles"]["worker"], serde_json::json!("Code."), "{archive_json}");
        assert_eq!(raw["architect_transition_backup"]["architect"], serde_json::json!("Arch."), "{archive_json}");
        assert_eq!(raw["architect_transition_backup"]["advisor"], serde_json::json!("Adv."), "{archive_json}");

        let check_recoverable = |store: &Ledger, phase: &str| {
            let archive = store
                .project_rules_state(1)
                .unwrap()
                .architect_archive
                .unwrap_or_else(|| panic!("{archive_json} ({phase}): archive must be readable"));
            assert!(archive.architect.contains("Arch."), "{archive_json} ({phase}): {archive:?}");
            assert!(archive.advisor.contains("Adv."), "{archive_json} ({phase}): {archive:?}");
            if expect_orig_a {
                assert!(archive.architect.contains("Original A"), "{archive_json} ({phase}): {archive:?}");
            }
            if expect_orig_b {
                assert!(archive.advisor.contains("Original B"), "{archive_json} ({phase}): {archive:?}");
            }
        };
        check_recoverable(&ledger, "initial");

        // Reopen, save a new unified architect rule, reopen, clear it, and reopen: every distinct
        // backup block remains recoverable and the original `architect_merge_archive` stays verbatim.
        drop(ledger);
        let reopened = Ledger::open(&path).unwrap();
        check_recoverable(&reopened, "reopened");
        set_role_rules(&reopened, MemberRole::Architect, "Fresh unified.").unwrap();
        check_recoverable(&reopened, "after save");
        set_role_rules(&reopened, MemberRole::Architect, "").unwrap();
        drop(reopened);
        let final_store = Ledger::open(&path).unwrap();
        check_recoverable(&final_store, "after clear + reopen");
        assert_eq!(
            stored_rules(&final_store)["architect_merge_archive"],
            serde_json::from_str::<serde_json::Value>(archive_json).unwrap(),
            "{archive_json} (final)"
        );
    }

    // 8c. Whole-block comparison never treats a Markdown horizontal rule (`---`) as a storage
    //     delimiter: an existing archive with `"Check privacy.\n\n---\n\nReview dependencies."`
    //     plus active `"Check privacy."` or `"Review dependencies."` MUST preserve the exact
    //     standalone active block separately across reopen/save/clear and produce distinct stored
    //     outputs for the two inputs.
    {
        let existing_hr = "Check privacy.\n\n---\n\nReview dependencies.";
        let seed_a = serde_json::json!({
            "v": 1,
            "architect_merge_archive": {
                "v": 1,
                "resolved_at_ms": 100,
                "architect": existing_hr,
                "advisor": "Advise."
            },
            "roles": {
                "architect": "Check privacy.",
                "advisor": "Advise."
            }
        });
        let seed_b = serde_json::json!({
            "v": 1,
            "architect_merge_archive": {
                "v": 1,
                "resolved_at_ms": 100,
                "architect": existing_hr,
                "advisor": "Advise."
            },
            "roles": {
                "architect": "Review dependencies.",
                "advisor": "Advise."
            }
        });
        let (_tmp_a, path_a, ledger_a) = reopen_with(&seed_a.to_string());
        let (_tmp_b, path_b, ledger_b) = reopen_with(&seed_b.to_string());
        let raw_a = stored_rules(&ledger_a);
        let raw_b = stored_rules(&ledger_b);
        assert_eq!(raw_a["architect_merge_archive"]["architect"], serde_json::json!(existing_hr));
        assert_eq!(raw_b["architect_merge_archive"]["architect"], serde_json::json!(existing_hr));
        assert_eq!(raw_a["architect_transition_backup"]["architect"], serde_json::json!("Check privacy."));
        assert_eq!(raw_b["architect_transition_backup"]["architect"], serde_json::json!("Review dependencies."));
        assert_ne!(
            raw_a["architect_transition_backup"]["architect"], raw_b["architect_transition_backup"]["architect"],
            "distinct standalone blocks must produce distinct stored backup records"
        );
        // Reopen, save, clear, and reopen: both stored blocks remain intact and readable.
        set_role_rules(&ledger_a, MemberRole::Architect, "New A.").unwrap();
        set_role_rules(&ledger_a, MemberRole::Architect, "").unwrap();
        drop(ledger_a);
        let reopened_a = Ledger::open(&path_a).unwrap();
        let final_raw_a = stored_rules(&reopened_a);
        assert_eq!(final_raw_a["architect_merge_archive"]["architect"], serde_json::json!(existing_hr));
        assert_eq!(final_raw_a["architect_transition_backup"]["architect"], serde_json::json!("Check privacy."));
        let view_a = reopened_a.project_rules_state(1).unwrap().architect_archive.unwrap();
        assert!(view_a.architect.contains(existing_hr) && view_a.architect.ends_with("Check privacy."));
        drop(ledger_b);
        let reopened_b = Ledger::open(&path_b).unwrap();
        assert_eq!(
            stored_rules(&reopened_b)["architect_transition_backup"]["architect"],
            serde_json::json!("Review dependencies.")
        );
    }

    // 8d. Unrecognized existing `architect_transition_backup` (e.g. v2 or array) alongside a
    //     differing `architect_merge_archive` is preserved verbatim while incoming active text is
    //     retained cleanly in `architect_transition_backups` and remains readable.
    for existing_secondary in [r#"{"v":2,"keep":true}"#, r#"["custom"]"#] {
        let seed = format!(
            r#"{{"v":1,"architect_merge_archive":{{"v":1,"resolved_at_ms":100,"architect":"Orig A","advisor":"Orig B"}},"architect_transition_backup":{existing_secondary},"roles":{{"architect":"Incoming A","advisor":"Incoming B"}}}}"#
        );
        let (_tmp, path, ledger) = reopen_with(&seed);
        let raw = stored_rules(&ledger);
        assert_eq!(
            raw["architect_transition_backup"],
            serde_json::from_str::<serde_json::Value>(existing_secondary).unwrap(),
            "{existing_secondary}: must not overwrite unrecognized secondary backup"
        );
        assert_eq!(raw["architect_transition_backups"][0]["architect"], serde_json::json!("Incoming A"));
        assert_eq!(raw["architect_transition_backups"][0]["advisor"], serde_json::json!("Incoming B"));
        assert!(raw.get("roles").is_none());
        drop(ledger);
        let reopened = Ledger::open(&path).unwrap();
        let archive = reopened.project_rules_state(1).unwrap().architect_archive.unwrap();
        assert!(archive.architect.contains("Orig A") && archive.architect.contains("Incoming A"));
        assert!(archive.advisor.contains("Orig B") && archive.advisor.contains("Incoming B"));
    }
}

/// `T-1479` A1: a store with both old roles mixed: eight members
/// in one tier (more than its five, one stopped), two of them alike but for their name, one that left, and
/// `advisor` routes in every state, in line by role and by name. Reopened, every reader decodes
/// each row as written, no raw word is rewritten, the over-full tier stays whole, a new route is
/// written as `architect`, and a receipt holding the old word comes back as saved.
#[test]
fn mixed_architect_advisor_store_reopens_every_row_and_state_as_written() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let advisor = |tier| Some(Route { role: MemberRole::Advisor, tier, asked: None });
    let receipt = r#"{"task":{"id":"T-1","routed":{"role":"advisor","tier":"standard"}}}"#;
    let (project_id, written) = {
        let store = Ledger::open(&path).unwrap();
        let project = store.project_add("demo", "Demo", "/demo", 1).unwrap();
        let seat = |name: &str, role| {
            let roles = [role];
            store
                .member_add(
                    &NewMember {
                        project_id: project.id,
                        name,
                        role,
                        harness: "claude",
                        model: None,
                        effort: None,
                        model_name: None,
                        args: &[],
                        pass: &format!("p-{name}"),
                        tier: Some(Tier::Standard),
                        roles: &roles,
                    },
                    1,
                )
                .unwrap()
        };
        let primaries: Vec<_> = ["ad1", "ar1", "ad2", "ar2", "ad3", "ar3"]
            .iter()
            .map(|name| seat(name, if name.starts_with("ad") { MemberRole::Advisor } else { MemberRole::Architect }))
            .collect();
        store.member_set_stopped(primaries[2].id, true).unwrap();
        seat("ad1-b", MemberRole::Advisor);
        seat("ar1-b", MemberRole::Architect);
        let gone = seat("ad9", MemberRole::Advisor);
        store.member_leave(gone.id, 2).unwrap();
        for (title, state, assignee) in [
            ("queued", TaskState::Queued, Some(primaries[0].id)),
            ("working", TaskState::Working, Some(primaries[1].id)),
            ("waiting", TaskState::Waiting, Some(primaries[3].id)),
            ("done", TaskState::Done, Some(primaries[4].id)),
            ("finished", TaskState::Finished, Some(primaries[5].id)),
            ("cancelled", TaskState::Cancelled, None),
            ("backlog", TaskState::Backlog, None),
            ("lined by name", TaskState::Lined, Some(primaries[0].id)),
            ("lined by role", TaskState::Lined, None),
        ] {
            let task = store.task_add(project.id, title, "b", 3).unwrap();
            store.task_set_route(task.id, advisor(Tier::Standard)).unwrap();
            store.task_set_assignee(task.id, assignee, 4).unwrap();
            if state == TaskState::Lined {
                store.task_line_up(task.id, 5).unwrap();
            } else {
                store.task_set_state(task.id, state, 5).unwrap();
            }
        }
        // Two alike but for the old role: each its own row.
        for role in [MemberRole::Advisor, MemberRole::Architect] {
            let twin = store.task_add(project.id, "twin", "b", 3).unwrap();
            store.task_set_route(twin.id, Some(Route { role, tier: Tier::Light, asked: None })).unwrap();
            store.task_line_up(twin.id, 5).unwrap();
        }
        store.operation_receipt_put("person", "op-old", "digest", receipt, 6).unwrap();
        let written = (store.all_members_in_project(project.id).unwrap(), store.tasks(project.id).unwrap());
        (project.id, written)
    };

    let store = Ledger::open(&path).unwrap();
    let members = store.all_members_in_project(project_id).unwrap();
    assert_eq!(members, written.0);
    for member in &members {
        assert_eq!(store.member(member.id).unwrap().as_ref(), Some(member), "{}", member.name);
    }
    let tasks = store.tasks(project_id).unwrap();
    assert_eq!(tasks, written.1);
    for task in &tasks {
        assert_eq!(store.task(task.id).unwrap().as_ref(), Some(task), "{}", task.title);
    }
    let (twins, old): (Vec<_>, Vec<_>) = tasks.iter().partition(|task| task.title == "twin");
    assert!(old.iter().all(|task| task.route == advisor(Tier::Standard)));
    let twin_roles: Vec<_> = twins.iter().map(|task| task.route.unwrap().role).collect();
    assert_eq!(twin_roles, [MemberRole::Advisor, MemberRole::Architect]);
    let in_line: Vec<_> = store.waiting_for_a_slot(project_id).unwrap().into_iter().map(|t| t.title).collect();
    assert_eq!(in_line, ["lined by role", "twin", "twin"]);

    // The tier holds all eight members of the pooled role; the one that left holds nothing.
    let active = store.members(project_id).unwrap();
    let holding: Vec<_> = active
        .iter()
        .filter(|m| m.holds(MemberRole::Architect, Some(Tier::Standard)))
        .map(|m| m.name.as_str())
        .collect();
    assert_eq!(holding, ["ad1", "ar1", "ad2", "ar2", "ad3", "ar3", "ad1-b", "ar1-b"]);
    assert!(active.iter().all(|m| m.name != "ad9"));

    // No word rewritten on reopen.
    let words = |sql: &str| -> Vec<String> {
        let conn = store.conn();
        let mut statement = conn.prepare(sql).unwrap();
        statement.query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
    };
    assert_eq!(
        words("SELECT role FROM members WHERE role != 'chief' ORDER BY id"),
        ["advisor", "architect", "advisor", "architect", "advisor", "architect", "advisor", "architect", "advisor"]
    );
    assert!(words("SELECT route_role FROM tasks WHERE title != 'twin'").iter().all(|word| word == "advisor"));
    assert_eq!(words("SELECT route_role FROM tasks WHERE title = 'twin' ORDER BY id"), ["advisor", "architect"]);

    // A new route is written as `architect`; the receipt is given back as saved.
    let fresh = store.task_add(project_id, "new", "b", 7).unwrap();
    store
        .task_set_route(fresh.id, Some(Route { role: MemberRole::Architect, tier: Tier::Light, asked: None }))
        .unwrap();
    assert_eq!(words(&format!("SELECT route_role FROM tasks WHERE id = {}", fresh.id)), ["architect"]);
    assert_eq!(store.operation_receipt_get("person", "op-old").unwrap().unwrap().reply_json, receipt);
}

/// `[OE-09]`: malformed JSON and unexpected JSON shapes never fail database open during the
/// transition, never fall back from `roles.advisor` to `roles.architect`, hide empty/non-v1
/// archives, and guard against overwriting non-string blocks on a save.
#[test]
fn rules_of_unusual_and_malformed_shapes_open_cleanly_and_guard_writes() {
    // Malformed JSON and non-object / non-string shapes open cleanly with zero corruption.
    for untouched in [
        "not valid json {{{",
        "[1,2]",
        r#"{"v":1,"roles":"architect"}"#,
        r#"{"v":1,"roles":["architect","advisor"]}"#,
        r#"{"v":1,"roles":{"architect":"Arch.","advisor":5}}"#,
        r#"{"v":1,"roles":{"architect":"Arch.","advisor":{"text":"Adv."}}}"#,
        r#"{"v":1,"roles":{"architect":{"bad":1},"advisor":"Stay read-only."}}"#,
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let ledger = upgraded_with_host_rules(&tmp.path().join("board.sqlite3"), untouched);
        assert_eq!(raw_rules(&ledger), untouched, "{untouched}");
    }

    // `roles.advisor` where the transition did not run is never taken for `architect`.
    let ledger = with_a_thread();
    store_rules(&ledger, r#"{"v":1,"roles":{"advisor":"Legacy only."}}"#);
    assert_eq!(ledger.project_rules(1).unwrap().for_role(MemberRole::Architect), ("", ""));

    // Archive with v != 1 or both blocks empty is omitted from `architect_archive`, yet kept on a save.
    for archive_json in [
        r#"{"v":2,"resolved_at_ms":1,"architect":"A","advisor":"B"}"#,
        r#"{"v":1,"resolved_at_ms":1,"architect":"","advisor":""}"#,
    ] {
        store_rules(&ledger, &format!(r#"{{"v":1,"architect_merge_archive":{archive_json}}}"#));
        assert_eq!(ledger.project_rules_state(1).unwrap().architect_archive, None, "{archive_json}");
        set_role_rules(&ledger, MemberRole::Worker, "Test it.").unwrap();
        assert_eq!(
            stored_rules(&ledger)["architect_merge_archive"],
            serde_json::from_str::<serde_json::Value>(archive_json).unwrap(),
            "{archive_json}"
        );
    }

    // A block that is not text is refused with `RulesRepairRequired` and nothing is changed.
    let bad_coordinator = r#"{"v":1,"consensus_coordinator":7}"#;
    store_rules(&ledger, bad_coordinator);
    let rules =
        cf_proto::GlobalRules { consensus_coordinator: "Quote each position.".to_owned(), ..Default::default() };
    let err = ledger.project_rules_set(1, &rules).unwrap_err();
    assert!(matches!(&err, LedgerError::RulesRepairRequired(why) if why.contains("`consensus_coordinator`")), "{err}");
    assert_eq!(raw_rules(&ledger), bad_coordinator);

    // Non-object `roles` or root refuses a save and is left untouched.
    for json in [r#"{"v":1,"roles":"architect"}"#, "[1,2]"] {
        store_rules(&ledger, json);
        let err = set_role_rules(&ledger, MemberRole::Worker, "Run tests.").unwrap_err();
        assert!(err.to_string().contains("left as it is"), "{err}");
        assert_eq!(raw_rules(&ledger), json);
    }
}

#[test]
fn task_blind_flag_round_trips_and_rejects_invalid_values() {
    let store = Ledger::in_memory().unwrap();
    store.project_add("one", "One", "/one", 0).unwrap();
    let informed = store.task_add(1, "Informed", "b", 100).unwrap();
    let blind = store.task_add_with_blind(1, "Blind", "b", true, 101).unwrap();
    assert_eq!(informed.blind, Some(false));
    assert_eq!(blind.blind, Some(true));
    assert_eq!(store.task(informed.id).unwrap().unwrap().blind, Some(false));
    assert_eq!(store.task(blind.id).unwrap().unwrap().blind, Some(true));
    // CHECK rejects invalid values for `tasks.blind`.
    assert!(store.conn().execute("UPDATE tasks SET blind = 2 WHERE id = ?1", [blind.id]).is_err());
    store.conn().execute("UPDATE tasks SET blind = NULL WHERE id = ?1", [informed.id]).unwrap();
    assert_eq!(store.task(informed.id).unwrap().unwrap().blind, None);
}

/// Project-scoped `project_memory` CRUD: per-project monotonic `seq` starting at 1, strict
/// same-project FK enforcement, double-supersession rejection, DB CHECK invariants, task deletion
/// detachment, and `project_remove` cleanup with populated memory and `task_checks`.
#[test]
fn project_memory_and_task_checks_enforce_project_isolation_supersession_and_cleanup() {
    use cf_proto::{
        MemoryAttempt, MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic, MemoryVerdict,
    };

    let store = Ledger::in_memory().unwrap();
    let a = store.project_add("alpha", "Alpha", "/shared", 1).unwrap();
    let b = store.project_add("beta", "Beta", "/shared", 2).unwrap();
    let a_chief = store.member_add(&member(a.id, "chief", MemberRole::Chief, "pa-chief"), 3).unwrap();
    let a_w1 = store.member_add(&member(a.id, "w1", MemberRole::Worker, "pa-w1"), 4).unwrap();
    let b_chief = store.member_add(&member(b.id, "chief", MemberRole::Chief, "pb-chief"), 5).unwrap();
    let a_t1 = store.task_add(a.id, "A1", "brief", 6).unwrap();
    let a_t2 = store.task_add(a.id, "A2", "brief", 7).unwrap();
    let b_t1 = store.task_add(b.id, "B1", "brief", 8).unwrap();

    // Per-project seq starts at 1 independently for each project.
    let m_a1 = store
        .memory_add(&NewMemoryRecord {
            project_id: a.id,
            author_id: None,
            author_name: "you",
            author_role: "person",
            created_at_ms: 100,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Decision,
            topic: MemoryTopic::Requirement,
            summary: Some("Use metric units."),
            limitation: MemoryLimitation::NoneStated,
            basis: MemoryBasis::Observed,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap();
    assert_eq!(m_a1.seq, 1);
    assert_eq!(m_a1.author_name, "you");
    assert_eq!(m_a1.author_role, "person");

    let m_b1 = store
        .memory_add(&NewMemoryRecord {
            project_id: b.id,
            author_id: Some(b_chief.id),
            author_name: "chief",
            author_role: "chief",
            created_at_ms: 101,
            origin: MemoryOrigin::Finish,
            scope: MemoryScope::Task,
            source_task_id: Some(b_t1.id),
            kind: MemoryKind::Verification,
            topic: MemoryTopic::Test,
            summary: Some("Beta check."),
            limitation: MemoryLimitation::Sample,
            basis: MemoryBasis::Observed,
            task_outcome: Some(TaskOutcome::Success),
            attempt: None,
            verdict: Some(MemoryVerdict::Fail),
            supersedes_id: None,
        })
        .unwrap();
    assert_eq!(m_b1.seq, 1, "beta's seq starts independently at 1");

    // Cross-project author_id, source_task_id, and supersedes_id are all refused cleanly.
    let bad_author = store
        .memory_add(&NewMemoryRecord {
            project_id: a.id,
            author_id: Some(b_chief.id),
            author_name: "chief",
            author_role: "chief",
            created_at_ms: 102,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Gap,
            summary: None,
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Reported,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap_err();
    assert!(matches!(bad_author, LedgerError::MemoryCrossProject("author")), "{bad_author:?}");

    let bad_source = store
        .memory_add(&NewMemoryRecord {
            project_id: a.id,
            author_id: Some(a_chief.id),
            author_name: "chief",
            author_role: "chief",
            created_at_ms: 102,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Task,
            source_task_id: Some(b_t1.id),
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Gap,
            summary: None,
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Reported,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap_err();
    assert!(matches!(bad_source, LedgerError::MemoryCrossProject("source task")), "{bad_source:?}");

    let bad_supersedes = store
        .memory_add(&NewMemoryRecord {
            project_id: a.id,
            author_id: None,
            author_name: "you",
            author_role: "person",
            created_at_ms: 102,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Decision,
            topic: MemoryTopic::Choice,
            summary: None,
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Reported,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: Some(m_b1.id),
        })
        .unwrap_err();
    assert!(matches!(bad_supersedes, LedgerError::MemoryCrossProject("supersedes target")), "{bad_supersedes:?}");

    // Valid supersession succeeds, populates supersedes_seq / superseded_by_seq, and rejects double-supersession.
    let m_a2 = store
        .memory_add(&NewMemoryRecord {
            project_id: a.id,
            author_id: Some(a_w1.id),
            author_name: "w1",
            author_role: "worker",
            created_at_ms: 110,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Task,
            source_task_id: Some(a_t1.id),
            kind: MemoryKind::Attempt,
            topic: MemoryTopic::Change,
            summary: Some("Updated metric parsing."),
            limitation: MemoryLimitation::Partial,
            basis: MemoryBasis::Observed,
            task_outcome: None,
            attempt: Some(MemoryAttempt::Failed),
            verdict: None,
            supersedes_id: Some(m_a1.id),
        })
        .unwrap();
    assert_eq!((m_a2.seq, m_a2.supersedes_seq, m_a2.superseded_by_seq), (2, Some(1), None));

    let double_sup = store
        .memory_add(&NewMemoryRecord {
            project_id: a.id,
            author_id: None,
            author_name: "you",
            author_role: "person",
            created_at_ms: 115,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Decision,
            topic: MemoryTopic::Choice,
            summary: None,
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Reported,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: Some(m_a1.id),
        })
        .unwrap_err();
    assert!(matches!(double_sup, LedgerError::MemoryAlreadySuperseded), "{double_sup:?}");

    // DB CHECK constraints reject >1024 UTF-8 bytes summary, empty summary, mismatched attempt/verdict.
    let too_long = "é".repeat(513); // 1026 bytes
    assert!(store
        .memory_add(&NewMemoryRecord {
            project_id: a.id,
            author_id: None,
            author_name: "you",
            author_role: "person",
            created_at_ms: 116,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Risk,
            summary: Some(&too_long),
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Reported,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .is_err());

    // Source task cancellation is reflected in `memory_list_project` in one query.
    store.task_set_state(a_t1.id, TaskState::Cancelled, 120).unwrap();
    let list_a = store.memory_list_project(a.id).unwrap();
    assert_eq!(list_a.len(), 2);
    assert_eq!(list_a[0].seq, 2);
    assert!(list_a[0].source_task_cancelled);
    assert_eq!(list_a[1].seq, 1);
    assert_eq!(list_a[1].superseded_by_seq, Some(2));
    assert!(!list_a[1].source_task_cancelled);

    // Deleting cancelled a_t1 detaches m_a2's source_task_id via ON DELETE SET NULL while
    // keeping m_a2 AND preserving `source_task_cancelled = true` (`[OE-10]`, `m-5035`).
    store.task_delete(a_t1.id, 130).unwrap();
    let detached = store.memory_get_by_seq(a.id, 2).unwrap().unwrap();
    assert_eq!(
        (detached.scope, detached.source_task_id, detached.source_task_cancelled),
        (MemoryScope::Task, None, true)
    );

    // task_checks: self-ref and cross-project targets rejected atomically; valid links cascade on task delete.
    let a_t3 = store.task_add(a.id, "A3", "brief", 131).unwrap();
    assert!(matches!(store.task_checks_set(a.id, a_t2.id, &[a_t2.id]), Err(LedgerError::TaskCheckSelfReference)));
    assert!(matches!(
        store.task_checks_set(a.id, a_t2.id, &[a_t3.id, b_t1.id]),
        Err(LedgerError::TaskCheckCrossProject)
    ));
    assert!(store.task_checks_of(a_t2.id).unwrap().is_empty(), "failed batch rolled back cleanly");
    store.task_checks_set(a.id, a_t2.id, &[a_t3.id, a_t3.id]).unwrap();
    assert_eq!(store.task_checks_of(a_t2.id).unwrap(), vec![a_t3.id]);
    assert_eq!(store.task_checks_for_project(a.id).unwrap(), vec![(a_t2.id, a_t3.id)]);
    assert!(store.task_checks_for_project(b.id).unwrap().is_empty());

    // `project_remove` succeeds cleanly with populated `project_memory` (including supersedes chain
    // and member author FKs), incarnation-scoped `operation_receipts`, and `task_checks`, leaving
    // project B completely untouched.
    let scope_a = project_incarnation_receipt_scope(&a, "person");
    let scope_b = project_incarnation_receipt_scope(&b, "person");
    store.operation_receipt_put(&scope_a, "op-mem-1", "dig-a", r#"{"ok":1}"#, 135).unwrap();
    store.operation_receipt_put(&scope_b, "op-mem-1", "dig-b", r#"{"ok":2}"#, 136).unwrap();
    store.operation_receipt_put("person", "op-global", "dig-g", r#"{"ok":3}"#, 137).unwrap();

    store.project_remove(a.id).unwrap();
    assert!(store.memory_list_project(a.id).unwrap().is_empty());
    assert!(store.task_checks_for_project(a.id).unwrap().is_empty());
    assert!(store.operation_receipt_get(&scope_a, "op-mem-1").unwrap().is_none());
    assert!(store.operation_receipt_get(&scope_b, "op-mem-1").unwrap().is_some());
    assert!(store.operation_receipt_get("person", "op-global").unwrap().is_some());
    let list_b = store.memory_list_project(b.id).unwrap();
    assert_eq!(list_b.len(), 1);
    assert_eq!(list_b[0].seq, 1);
    assert_eq!(store.conn().prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
}

#[test]
fn read_snapshot_runs_consistent_read_only_transactions_and_nests_cleanly() {
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("snap", "Snap", "/snap", 1_234).unwrap();
    assert_eq!(project.created_at_ms, 1_234);
    assert_eq!(store.project(project.id).unwrap().unwrap().created_at_ms, 1_234);

    // Top-level read_snapshot with nested read_snapshot and normal exit.
    let seen = store
        .read_snapshot(|| -> Result<_, LedgerError> {
            let p1 = store.project(project.id)?.unwrap();
            let p2 = store.read_snapshot(|| store.project_by_slug("snap"))?.unwrap();
            Ok((p1.id, p2.created_at_ms))
        })
        .unwrap();
    assert_eq!(seen, (project.id, 1_234));

    // Error exit cleanly rolls back and resets tx_depth so subsequent atomic writes succeed.
    let err: Result<(), LedgerError> = store.read_snapshot(|| Err(LedgerError::TaskCheckSelfReference));
    assert!(matches!(err, Err(LedgerError::TaskCheckSelfReference)));
    let after = store
        .atomic(|| -> Result<_, LedgerError> {
            let nested = store.read_snapshot(|| store.project(project.id))?;
            assert!(nested.is_some());
            store.task_add(project.id, "T1", "brief", 2_000)
        })
        .unwrap();
    assert_eq!(after.title, "T1");
}

#[test]
fn memory_read_side_guards_suppress_cross_project_edges_while_keeping_detached_null_rows() {
    use cf_proto::{MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic};
    use rusqlite::params;
    let store = Ledger::in_memory().unwrap();
    let a = store.project_add("a", "A", "/shared", 10).unwrap();
    let b = store.project_add("b", "B", "/shared", 11).unwrap();
    let m_a = store.member_add(&member(a.id, "chief", MemberRole::Chief, "pa"), 12).unwrap();
    let m_b = store.member_add(&member(b.id, "chief", MemberRole::Chief, "pb"), 13).unwrap();
    let t_a = store.task_add(a.id, "TA", "brief", 14).unwrap();
    let t_b = store.task_add(b.id, "TB", "brief", 15).unwrap();

    // Legitimate task-scoped record in A whose task will be deleted (genuinely detached NULL edge).
    let detached = store
        .memory_add(&NewMemoryRecord {
            project_id: a.id,
            author_id: Some(m_a.id),
            author_name: "chief",
            author_role: "chief",
            created_at_ms: 20,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Task,
            source_task_id: Some(t_a.id),
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Gap,
            summary: Some("genuinely detached after task delete"),
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Reported,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap();
    store.task_delete(t_a.id, 21).unwrap();
    // Legitimate record in B used as a cross-project supersedes target.
    let mem_b = store
        .memory_add(&NewMemoryRecord {
            project_id: b.id,
            author_id: Some(m_b.id),
            author_name: "chief",
            author_role: "chief",
            created_at_ms: 22,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Decision,
            topic: MemoryTopic::Choice,
            summary: Some("project B memory"),
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Reported,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap();

    // Directly inject three tampered rows in project A via raw SQL with cross-project edges:
    // seq=2: cross-project source_task_id (t_b.id)
    // seq=3: cross-project author_id (m_b.id)
    // seq=4: cross-project supersedes_id (mem_b.id)
    store
        .conn()
        .execute(
            "INSERT INTO project_memory (
                store_id, project_id, seq, author_id, author_name, author_role, created_at_ms,
                origin, scope, source_task_id, kind, topic, summary, limitation, basis
             ) VALUES (?1, ?1, 2, ?2, 'chief', 'chief', 30, 'save', 'task', ?3, 'finding', 'risk', 'bad src', 'unknown', 'reported')",
            params![a.id, m_a.id, t_b.id],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO project_memory (
                store_id, project_id, seq, author_id, author_name, author_role, created_at_ms,
                origin, scope, source_task_id, kind, topic, summary, limitation, basis
             ) VALUES (?1, ?1, 3, ?2, 'chief', 'chief', 31, 'save', 'project', NULL, 'finding', 'risk', 'bad author', 'unknown', 'reported')",
            params![a.id, m_b.id],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO project_memory (
                store_id, project_id, seq, author_id, author_name, author_role, created_at_ms,
                origin, scope, source_task_id, kind, topic, summary, limitation, basis, supersedes_id
             ) VALUES (?1, ?1, 4, ?2, 'chief', 'chief', 32, 'save', 'project', NULL, 'finding', 'risk', 'bad sup', 'unknown', 'reported', ?3)",
            params![a.id, m_a.id, mem_b.id],
        )
        .unwrap();

    // Both `memory_list_project` AND `memory_get_by_seq` suppress all 3 tampered rows while
    // preserving the genuinely detached row (seq=1, source_task_id=NULL).
    let list_a = store.memory_list_project(a.id).unwrap();
    assert_eq!(list_a.len(), 1, "tampered cross-project edges must be suppressed: {list_a:?}");
    assert_eq!(store.memory_current_for_project(a.id, 10).unwrap(), list_a);
    assert_eq!(store.memory_current_count(a.id).unwrap(), 1);
    assert_eq!(list_a[0].seq, detached.seq);
    assert_eq!(list_a[0].source_task_id, None);
    assert_eq!(store.memory_get_by_seq(a.id, 1).unwrap().map(|r| r.seq), Some(1));
    for bad_seq in [2, 3, 4] {
        assert!(
            store.memory_get_by_seq(a.id, bad_seq).unwrap().is_none(),
            "memory_get_by_seq must suppress tampered seq={bad_seq}"
        );
    }
}

#[test]
fn project_memory_check_rejects_null_attempt_and_verdict() {
    let store = Ledger::in_memory().unwrap();
    let p = store.project_add("chk", "Check", "/chk", 10).unwrap();

    let bad_attempt = store.conn().execute(
            "INSERT INTO project_memory (
                store_id, project_id, seq, author_id, author_name, author_role, created_at_ms,
                origin, scope, source_task_id, kind, topic, summary, limitation, basis, attempt, verdict
             ) VALUES (?1, ?1, 1, NULL, 'you', 'person', 11, 'save', 'project', NULL, 'attempt', 'change', 'x', 'unknown', 'reported', NULL, NULL)",
            [p.id],
        );
    assert!(
        bad_attempt.unwrap_err().to_string().contains("CHECK constraint failed: (kind"),
        "kind='attempt' with attempt=NULL must fail SQLite CHECK"
    );

    let bad_verdict = store.conn().execute(
            "INSERT INTO project_memory (
                store_id, project_id, seq, author_id, author_name, author_role, created_at_ms,
                origin, scope, source_task_id, kind, topic, summary, limitation, basis, attempt, verdict
             ) VALUES (?1, ?1, 2, NULL, 'you', 'person', 12, 'save', 'project', NULL, 'verification', 'test', 'x', 'unknown', 'reported', NULL, NULL)",
            [p.id],
        );
    assert!(
        bad_verdict.unwrap_err().to_string().contains("CHECK constraint failed: (kind"),
        "kind='verification' with verdict=NULL must fail SQLite CHECK"
    );
}

#[test]
fn message_subject_member_id_persists_and_enforces_fk() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    let p = store.project_add("subject", "Subject", "/subject", 10).unwrap();
    let c1 = store.member_add(&member(p.id, "c1", MemberRole::Counsel, "p-c1"), 11).unwrap();
    let msg = store
        .message_add(
            &NewMessage {
                project_id: p.id,
                to: Party::Person,
                from: Party::Board,
                task_id: None,
                kind: MessageKind::Note,
                body: "Counsel c1 diagnostic",
                reply_to: None,
                subject_member_id: Some(c1.id),
            },
            12,
        )
        .unwrap();
    assert_eq!(msg.subject_member_id, Some(c1.id));
    drop(store);
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.message(msg.id).unwrap().unwrap().subject_member_id, Some(c1.id));
    assert_eq!(store.history_message(msg.id).unwrap().unwrap().subject_member_id, Some(c1.id));
    assert_eq!(store.messages_for_person(p.id).unwrap()[0].subject_member_id, Some(c1.id));

    // FK enforces that subject_member_id references a real members(id).
    let bad_fk = store.message_add(
        &NewMessage {
            project_id: p.id,
            to: Party::Person,
            from: Party::Board,
            task_id: None,
            kind: MessageKind::Note,
            body: "Bad FK",
            reply_to: None,
            subject_member_id: Some(999_999),
        },
        13,
    );
    assert!(bad_fk.is_err(), "invalid subject_member_id must fail FK check");
    assert_eq!(store.conn().prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0,);
}

/// Native Specs storage: multi-active specs, same-folder multi-project isolation, same-project link
/// enforcement, explicit acceptance + targeted `needs_recheck`, multi-spec pause-wins semantics,
/// cascade on task/memory/spec delete, and `project_remove` cleanup.
#[test]
fn native_specs_crud_isolation_criteria_recheck_links_pause_wins_and_cleanup() {
    use cf_proto::{
        MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic, NativeSpecPriority,
        NativeSpecStatus,
    };

    let store = Ledger::in_memory().unwrap();
    let alpha = store.project_add("alpha", "Alpha", "/shared", 1).unwrap();
    let beta = store.project_add("beta", "Beta", "/shared", 2).unwrap();

    // Multi-active specs in alpha, and same slug allowed in same-folder sibling beta.
    let s1 = store
        .spec_create(&NewProjectSpec {
            project_id: alpha.id,
            slug: "auth-flow",
            title: "Auth Flow",
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::High,
            objective: "Ship auth",
            body_md: "# Auth",
            milestones_json: r#"[{"id":"m1","title":"Phase 1","status":"active"}]"#,
            criteria: &[
                SpecCriterionInputRow { seq: None, text: "Login works".to_owned() },
                SpecCriterionInputRow { seq: None, text: "Logout clears token".to_owned() },
                SpecCriterionInputRow { seq: None, text: "Session persists".to_owned() },
            ],
            now_ms: 100,
        })
        .unwrap();
    let s2 = store
        .spec_create(&NewProjectSpec {
            project_id: alpha.id,
            slug: "billing",
            title: "Billing",
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::Medium,
            objective: "Ship billing",
            body_md: "# Billing",
            milestones_json: "[]",
            criteria: &[],
            now_ms: 101,
        })
        .unwrap();
    let beta_spec = store
        .spec_create(&NewProjectSpec {
            project_id: beta.id,
            slug: "auth-flow",
            title: "Beta Auth",
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::Low,
            objective: "Independent spec",
            body_md: "# Beta",
            milestones_json: "[]",
            criteria: &[],
            now_ms: 102,
        })
        .unwrap();

    // Duplicate slug within same project -> typed SpecSlugExists.
    assert!(matches!(
        store.spec_create(&NewProjectSpec {
            project_id: alpha.id,
            slug: "auth-flow",
            title: "Dup",
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::Medium,
            objective: "",
            body_md: "",
            milestones_json: "[]",
            criteria: &[],
            now_ms: 103,
        }),
        Err(LedgerError::SpecSlugExists)
    ));

    // Project isolation on reads.
    assert_eq!(store.specs_list(alpha.id, Some(NativeSpecStatus::Active)).unwrap().len(), 2);
    assert_eq!(store.specs_list(beta.id, None).unwrap().len(), 1);
    assert_eq!(store.spec_get(alpha.id, beta_spec.id).unwrap(), None);
    assert_eq!(store.spec_get_by_slug(beta.id, "billing").unwrap(), None);
    assert!(store.spec_criteria_list(beta.id, s1.id).unwrap().is_empty());

    // Explicit acceptance + DB CHECK constraint.
    let c1 = store.spec_criterion_set_accepted(alpha.id, s1.id, 1, true, Some("chief"), 200).unwrap().unwrap();
    assert!(c1.accepted && c1.accepted_by.as_deref() == Some("chief") && c1.accepted_at_ms == Some(200));
    let _ = store.spec_criterion_set_accepted(alpha.id, s1.id, 2, true, Some("you"), 201).unwrap().unwrap();
    let _ = store.spec_criterion_set_accepted(alpha.id, s1.id, 3, true, Some("chief"), 202).unwrap().unwrap();

    // DB CHECK rejects accepted=1 without accepted_by/accepted_at_ms.
    assert!(store.conn().execute("UPDATE spec_criteria SET accepted_by = NULL WHERE id = ?1", [c1.id]).is_err());

    // Update: edit criterion 1, keep criterion 2 & 3 unchanged, explicitly recheck criterion 2, add criterion 4.
    let updated = store
        .spec_update(
            alpha.id,
            s1.id,
            &UpdateProjectSpec {
                title: Some("Auth Flow v2"),
                criteria: Some(&[
                    SpecCriterionInputRow { seq: Some(1), text: "Login works with 2FA".to_owned() },
                    SpecCriterionInputRow { seq: Some(2), text: "Logout clears token".to_owned() },
                    SpecCriterionInputRow { seq: Some(3), text: "Session persists".to_owned() },
                    SpecCriterionInputRow { seq: None, text: "Audit log written".to_owned() },
                ]),
                recheck_seqs: &[2],
                now_ms: 300,
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(updated.title, "Auth Flow v2");
    let criteria = store.spec_criteria_list(alpha.id, s1.id).unwrap();
    assert_eq!(criteria.len(), 4);
    // Changed criterion 1 -> needs_recheck = true, acceptance metadata preserved until re-reviewed.
    assert_eq!((criteria[0].seq, criteria[0].accepted, criteria[0].needs_recheck), (1, true, true));
    assert_eq!(criteria[0].text, "Login works with 2FA");
    // Explicitly requested recheck criterion 2 -> needs_recheck = true, acceptance preserved.
    assert_eq!((criteria[1].seq, criteria[1].accepted, criteria[1].needs_recheck), (2, true, true));
    // Unchanged criterion 3 -> acceptance preserved AND needs_recheck stays false!
    assert_eq!((criteria[2].seq, criteria[2].accepted, criteria[2].needs_recheck), (3, true, false));
    assert_eq!(criteria[2].accepted_by.as_deref(), Some("chief"));
    // New criterion 4 -> unaccepted, not recheck.
    assert_eq!((criteria[3].seq, criteria[3].accepted, criteria[3].needs_recheck), (4, false, false));

    // Re-accepting clears needs_recheck.
    let reaccepted = store.spec_criterion_set_accepted(alpha.id, s1.id, 1, true, Some("you"), 350).unwrap().unwrap();
    assert!(reaccepted.accepted && !reaccepted.needs_recheck && reaccepted.accepted_by.as_deref() == Some("you"));

    // Mark recheck helper.
    assert_eq!(store.spec_criterion_mark_recheck(alpha.id, s1.id, &[3], 360).unwrap(), 1);
    assert!(store.spec_criteria_list(alpha.id, s1.id).unwrap()[2].needs_recheck);

    // Tasks & Memory links + cross-project enforcement.
    let t_alpha = store.task_add(alpha.id, "Implement auth", "Do it", 400).unwrap();
    let t_beta = store.task_add(beta.id, "Beta task", "Other", 401).unwrap();
    let m_alpha = store
        .memory_add(&NewMemoryRecord {
            project_id: alpha.id,
            author_id: None,
            author_name: "you",
            author_role: "person",
            created_at_ms: 402,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Decision,
            topic: MemoryTopic::Choice,
            summary: Some("Use PKCE."),
            limitation: MemoryLimitation::NoneStated,
            basis: MemoryBasis::Observed,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap();
    let m_beta = store
        .memory_add(&NewMemoryRecord {
            project_id: beta.id,
            author_id: None,
            author_name: "you",
            author_role: "person",
            created_at_ms: 403,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Gap,
            summary: Some("Beta note."),
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Reported,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap();

    // Cross-project task/memory links are rejected transactionally with SpecCrossProject.
    assert!(matches!(store.spec_link_task(alpha.id, s1.id, t_beta.id), Err(LedgerError::SpecCrossProject("task"))));
    assert!(matches!(
        store.spec_link_task(alpha.id, beta_spec.id, t_alpha.id),
        Err(LedgerError::SpecCrossProject("spec"))
    ));
    assert!(matches!(
        store.spec_link_memory(alpha.id, beta_spec.id, m_alpha.seq),
        Err(LedgerError::SpecCrossProject("spec"))
    ));
    assert!(matches!(store.spec_link_memory(alpha.id, s1.id, 999), Err(LedgerError::SpecCrossProject("memory"))));
    assert!(matches!(store.spec_link_memory(beta.id, s1.id, m_beta.seq), Err(LedgerError::SpecCrossProject("spec"))));

    // Same-project links succeed and are idempotent.
    assert!(store.spec_link_task(alpha.id, s1.id, t_alpha.id).unwrap());
    assert!(!store.spec_link_task(alpha.id, s1.id, t_alpha.id).unwrap());
    assert!(store.spec_link_task(alpha.id, s2.id, t_alpha.id).unwrap());
    assert!(store.spec_link_memory(alpha.id, s1.id, m_alpha.seq).unwrap());
    assert_eq!(store.spec_task_ids(alpha.id, s1.id).unwrap(), vec![t_alpha.id]);
    assert_eq!(store.task_spec_ids(alpha.id, t_alpha.id).unwrap(), vec![s1.id, s2.id]);
    assert_eq!(store.spec_memory_seqs(alpha.id, s1.id).unwrap(), vec![m_alpha.seq]);

    // Multi-spec Pause-wins semantics: s1 active + s2 active => not blocked.
    assert!(store.project_task_blocked_by_paused_spec(alpha.id, t_alpha.id).unwrap().is_empty());
    assert!(store.project_paused_spec_tasks(alpha.id).unwrap().is_empty());

    // Pause s2 while s1 remains active => pause wins!
    let _ = store.spec_set_status(alpha.id, s2.id, NativeSpecStatus::Paused, 500).unwrap().unwrap();
    assert_eq!(store.project_task_blocked_by_paused_spec(alpha.id, t_alpha.id).unwrap(), vec!["billing"]);
    let batch = store.project_paused_spec_tasks(alpha.id).unwrap();
    assert_eq!(batch.get(&t_alpha.id), Some(&vec!["billing".to_owned()]));

    // Pause s1 too => both slugs returned in sorted order.
    let _ = store.spec_set_status(alpha.id, s1.id, NativeSpecStatus::Paused, 501).unwrap().unwrap();
    assert_eq!(store.project_task_blocked_by_paused_spec(alpha.id, t_alpha.id).unwrap(), vec!["auth-flow", "billing"]);

    // Resume s1 => still blocked by paused s2.
    let _ = store.spec_set_status(alpha.id, s1.id, NativeSpecStatus::Active, 502).unwrap().unwrap();
    assert_eq!(store.project_task_blocked_by_paused_spec(alpha.id, t_alpha.id).unwrap(), vec!["billing"]);

    // Cascade on task delete removes spec_task_links cleanly.
    let t_temp = store.task_add(alpha.id, "Temp", "Drop me", 510).unwrap();
    assert!(store.spec_link_task(alpha.id, s1.id, t_temp.id).unwrap());
    assert_eq!(store.spec_task_ids(alpha.id, s1.id).unwrap(), vec![t_alpha.id, t_temp.id]);
    store.task_delete(t_temp.id, 511).unwrap();
    assert_eq!(store.spec_task_ids(alpha.id, s1.id).unwrap(), vec![t_alpha.id]);

    // Cascade on spec delete removes its criteria and links without disturbing other specs or beta.
    assert!(store.spec_delete(alpha.id, s2.id).unwrap());
    assert!(store.project_task_blocked_by_paused_spec(alpha.id, t_alpha.id).unwrap().is_empty());

    // Project removal removes all alpha specs/criteria/links while keeping beta completely intact.
    assert!(store.spec_link_task(beta.id, beta_spec.id, t_beta.id).unwrap());
    assert!(store.spec_link_memory(beta.id, beta_spec.id, m_beta.seq).unwrap());
    store.project_remove(alpha.id).unwrap();
    assert!(store.specs_list(alpha.id, None).unwrap().is_empty());
    assert_eq!(store.specs_list(beta.id, None).unwrap().len(), 1);
    assert_eq!(store.spec_task_ids(beta.id, beta_spec.id).unwrap(), vec![t_beta.id]);
    assert_eq!(store.spec_memory_seqs(beta.id, beta_spec.id).unwrap(), vec![m_beta.seq]);
    assert_eq!(store.conn().prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
}

#[test]
fn quota_thresholds_are_sorted_independent_and_persistent_on_schema_50() {
    use cf_proto::QuotaThresholdRule;

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("quota.sqlite3");
    let mut work = QuotaThresholdRule { scope_key: "codex:work".into(), enabled: true, threshold_pct: 90 };
    let home = QuotaThresholdRule { scope_key: "codex:home".into(), enabled: true, threshold_pct: 80 };
    {
        let store = Ledger::open(&path).unwrap();
        assert!(store.quota_thresholds().unwrap().is_empty());
        assert_eq!(store.quota_threshold_set(&work).unwrap(), [work.clone()]);
        assert_eq!(store.quota_threshold_set(&home).unwrap(), [home.clone(), work.clone()]);
    }
    {
        let store = Ledger::open(&path).unwrap();
        assert_eq!(store.quota_thresholds().unwrap(), [home.clone(), work.clone()]);
        work.threshold_pct = 85;
        assert_eq!(store.quota_threshold_set(&work).unwrap(), [home.clone(), work.clone()]);
        work.enabled = false;
        assert_eq!(store.quota_threshold_set(&work).unwrap(), [home.clone(), work.clone()]);
        for (key, pct) in [("", 90), ("bad key", 80), ("codex:work", 0), ("codex:home", 100)] {
            let invalid = QuotaThresholdRule { scope_key: key.into(), enabled: false, threshold_pct: pct };
            assert!(store.quota_threshold_set(&invalid).is_err());
        }
    }
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.quota_thresholds().unwrap(), [home, work]);
}

#[test]
fn damaged_quota_settings_are_never_echoed_or_overwritten() {
    let tmp = tempfile::tempdir().unwrap();
    let store = Ledger::open(&tmp.path().join("quota.sqlite3")).unwrap();
    let rule = cf_proto::QuotaThresholdRule { scope_key: "codex:work".into(), enabled: true, threshold_pct: 90 };
    for raw in [
        "invalid JSON",
        r#"[{"scopeKey":"private","enabled":true,"thresholdPct":100}]"#,
        r#"[{"scopeKey":"private","thresholdPct":80},{"scopeKey":"private","thresholdPct":90}]"#,
    ] {
        store.exec("INSERT OR REPLACE INTO app_settings VALUES ('quota_thresholds', ?1)", [raw]).unwrap();
        assert_eq!(store.quota_thresholds_for_startup().unwrap(), None);
        for error in [store.quota_thresholds().unwrap_err(), store.quota_threshold_set(&rule).unwrap_err()] {
            assert!(!error.to_string().contains(raw));
            assert!(!error.to_string().contains("private"));
        }
        let saved: String = store
            .conn()
            .query_row("SELECT value FROM app_settings WHERE key = 'quota_thresholds'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(saved, raw);
    }
    store.exec("UPDATE app_settings SET value = X'FF' WHERE key = 'quota_thresholds'", []).unwrap();
    assert_eq!(store.quota_thresholds_for_startup().unwrap(), None);
    assert!(store.quota_threshold_set(&rule).is_err());
    store.exec("DROP TABLE app_settings", []).unwrap();
    assert!(store.quota_thresholds_for_startup().is_err());
}

/// Per-host `app_settings['host_capabilities']`: defaults on missing row, atomic patch bumping
/// `revision` only on change, unknown JSON key preservation, reopen persistence, and safe read /
/// guarded write handling for malformed or non-text values.
#[test]
fn host_capabilities_defaults_atomic_patch_unknown_keys_reopen_and_malformed() {
    use cf_proto::{CapabilityMode, HostCapabilitiesSettings};

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("caps.sqlite3");
    {
        let store = Ledger::open(&path).unwrap();
        assert_eq!(
            store.host_capabilities().unwrap(),
            HostCapabilitiesSettings {
                browser_use: CapabilityMode::Native,
                computer_use: CapabilityMode::Native,
                revision: 0,
            }
        );

        // No-op patch does not bump revision.
        let same = store.host_capabilities_set(Some(CapabilityMode::Native), None).unwrap();
        assert_eq!(same.revision, 0);

        // Seed an unknown future key beside the settings row and verify atomic patch preserves it.
        store
            .conn()
            .execute(
                "INSERT INTO app_settings (key, value) VALUES ('host_capabilities', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [r#"{"v":1,"browserUse":"native","computerUse":"native","revision":2,"futureFlag":{"keep":true}}"#],
            )
            .unwrap();

        let updated = store.host_capabilities_set(Some(CapabilityMode::ConsensFlow), None).unwrap();
        assert_eq!(
            updated,
            HostCapabilitiesSettings {
                browser_use: CapabilityMode::ConsensFlow,
                computer_use: CapabilityMode::Native,
                revision: 3,
            }
        );

        // Repeating the same value does NOT bump revision.
        let again = store.host_capabilities_set(Some(CapabilityMode::ConsensFlow), None).unwrap();
        assert_eq!(again.revision, 3);

        let raw: String = store
            .conn()
            .query_row("SELECT value FROM app_settings WHERE key = 'host_capabilities'", [], |row| row.get(0))
            .unwrap();
        let json: serde_json::Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(json["futureFlag"], serde_json::json!({"keep": true}));
        assert_eq!(json["browserUse"], serde_json::json!("consensflow"));
        assert_eq!(json["computerUse"], serde_json::json!("native"));
        assert_eq!(json["revision"], serde_json::json!(3));
    }

    // Reopen persistence.
    {
        let store = Ledger::open(&path).unwrap();
        assert_eq!(
            store.host_capabilities().unwrap(),
            HostCapabilitiesSettings {
                browser_use: CapabilityMode::ConsensFlow,
                computer_use: CapabilityMode::Native,
                revision: 3,
            }
        );

        // Malformed mode value: read safely defaults, write refuses without echoing raw stored value.
        store
            .conn()
            .execute(
                "UPDATE app_settings SET value = ?1 WHERE key = 'host_capabilities'",
                [r#"{"v":1,"browserUse":"SECRET_MODE_CANARY","computerUse":"native","revision":3}"#],
            )
            .unwrap();
        assert_eq!(
            store.host_capabilities().unwrap(),
            HostCapabilitiesSettings {
                browser_use: CapabilityMode::Native,
                computer_use: CapabilityMode::Native,
                revision: 3,
            }
        );
        let err = store.host_capabilities_set(Some(CapabilityMode::Native), None).unwrap_err();
        let msg = err.to_string();
        assert!(!msg.contains("SECRET_MODE_CANARY"), "must never echo raw stored mode: {msg}");
        assert!(msg.contains("browserUse"), "{msg}");

        // Malformed computerUse mode: also no-echo.
        store
            .conn()
            .execute(
                "UPDATE app_settings SET value = ?1 WHERE key = 'host_capabilities'",
                [r#"{"v":1,"browserUse":"native","computerUse":"SECRET_MODE_CANARY","revision":3}"#],
            )
            .unwrap();
        let err = store.host_capabilities_set(None, Some(CapabilityMode::ConsensFlow)).unwrap_err();
        assert!(!err.to_string().contains("SECRET_MODE_CANARY"), "must never echo raw stored mode: {err}");

        // Malformed JSON: read safely defaults, write refuses to clobber without echoing content.
        store
            .conn()
            .execute("UPDATE app_settings SET value = '{SECRET_MODE_CANARY' WHERE key = 'host_capabilities'", [])
            .unwrap();
        assert_eq!(store.host_capabilities().unwrap(), HostCapabilitiesSettings::default());
        let err = store.host_capabilities_set(Some(CapabilityMode::Native), None).unwrap_err();
        assert!(!err.to_string().contains("SECRET_MODE_CANARY"), "must never echo raw broken json: {err}");

        // Non-text BLOB value: read safely defaults, write refuses to clobber.
        store.conn().execute("UPDATE app_settings SET value = X'FF00FE' WHERE key = 'host_capabilities'", []).unwrap();
        assert_eq!(store.host_capabilities().unwrap(), HostCapabilitiesSettings::default());
        assert!(store.host_capabilities_set(Some(CapabilityMode::Native), None).is_err());
    }
}

#[test]
fn native_memory_enabled_fails_closed_survives_reopen_and_never_changes_capability_modes() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("memory-enabled.sqlite3");
    let store = Ledger::open(&path).unwrap();
    assert!(!store.native_memory_enabled().unwrap());
    store.native_memory_enabled_set(true).unwrap();
    assert_eq!(store.host_capabilities().unwrap(), cf_proto::HostCapabilitiesSettings::default());
    let modes = store.host_capabilities_set(Some(cf_proto::CapabilityMode::ConsensFlow), None).unwrap();
    drop(store);

    let store = Ledger::open(&path).unwrap();
    assert!(store.native_memory_enabled().unwrap());
    assert!(!store.desktop_control_enabled().unwrap());
    for damaged in ["'yes'", "'TRUE'", "'1'", "X'74727565'", "CAST(X'FF00' AS TEXT)"] {
        store
            .conn()
            .execute(&format!("UPDATE app_settings SET value = {damaged} WHERE key = 'native_memory_enabled'"), [])
            .unwrap();
        assert!(!store.native_memory_enabled().unwrap(), "{damaged}");
        store.native_memory_enabled_set(true).unwrap();
        assert!(store.native_memory_enabled().unwrap());
    }
    store.native_memory_enabled_set(false).unwrap();
    drop(store);
    let store = Ledger::open(&path).unwrap();
    assert!(!store.native_memory_enabled().unwrap());
    assert_eq!(store.host_capabilities().unwrap(), modes);
}

/// Per-host `app_settings['desktop_control_enabled']` (`m-6098`): defaults to `false`, never
/// implicitly enabled by `host_capabilities_set(ConsensFlow)`, persists across reopen, fails
/// closed on malformed/non-text rows, and always allows explicit `false`/`true` writes.
#[test]
fn desktop_control_enabled_defaults_persists_across_reopen_and_fails_closed_on_corrupt_rows() {
    use cf_proto::CapabilityMode;

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("desktop-enabled.sqlite3");
    {
        let store = Ledger::open(&path).unwrap();
        assert!(!store.desktop_control_enabled().unwrap(), "default must be false");

        // Selecting ConsensFlow Computer Use in capabilities MUST NOT enable desktop control.
        store.host_capabilities_set(None, Some(CapabilityMode::ConsensFlow)).unwrap();
        assert!(!store.desktop_control_enabled().unwrap(), "provider selection must never grant implicit enable");

        store.desktop_control_enabled_set(true).unwrap();
        assert!(store.desktop_control_enabled().unwrap());

        // Switching `computer_use` away from `ConsensFlow` atomically clears persisted consent
        // in the SAME SQLite transaction, and switching back to `ConsensFlow` stays false.
        store.host_capabilities_set(None, Some(CapabilityMode::Native)).unwrap();
        assert!(
            !store.desktop_control_enabled().unwrap(),
            "switching away from ConsensFlow must atomically clear enabled"
        );
        store.host_capabilities_set(None, Some(CapabilityMode::ConsensFlow)).unwrap();
        assert!(
            !store.desktop_control_enabled().unwrap(),
            "switching back to ConsensFlow must never implicitly re-enable"
        );

        store.desktop_control_enabled_set(true).unwrap();
        assert!(store.desktop_control_enabled().unwrap());
    }

    // Survives reopen (host restart).
    {
        let store = Ledger::open(&path).unwrap();
        assert!(store.desktop_control_enabled().unwrap(), "persisted enabled=true must survive reopen");

        // Malformed or non-text values fail closed to false on read, and explicit write repairs cleanly.
        store
            .conn()
            .execute("UPDATE app_settings SET value = 'yes-invalid' WHERE key = 'desktop_control_enabled'", [])
            .unwrap();
        assert!(!store.desktop_control_enabled().unwrap());
        store
            .conn()
            .execute("UPDATE app_settings SET value = X'FF00FE' WHERE key = 'desktop_control_enabled'", [])
            .unwrap();
        assert!(!store.desktop_control_enabled().unwrap());

        store.desktop_control_enabled_set(false).unwrap();
        assert!(!store.desktop_control_enabled().unwrap());
    }

    {
        let store = Ledger::open(&path).unwrap();
        assert!(!store.desktop_control_enabled().unwrap(), "persisted enabled=false must survive reopen");
    }
}

/// `T-1549` Blocker 1: narrow blind-safe spec queries (`spec_get_linked_neutral`,
/// `spec_criteria_neutral_list`) join `spec_task_links` inside SQL and select ONLY allowlisted
/// columns (`id`, `slug`, `title`, `objective` and `seq`, `text`), so malformed non-UTF-8 bytes in
/// an unlinked spec's `milestones_json` or a linked spec's `body_md`/`accepted_by` never trigger
/// decode failures or leak existence.
#[test]
fn t1549_neutral_spec_queries_never_read_unlinked_or_non_allowlisted_columns() {
    use cf_proto::{NativeSpecPriority, NativeSpecStatus};

    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("blind-ledger", "Blind Ledger", "/tmp/blind-ledger", 1).unwrap();
    let blind_task = store.task_add_with_blind(project.id, "Blind check", "neutral", true, 2).unwrap();

    let linked = store
        .spec_create(&NewProjectSpec {
            project_id: project.id,
            slug: "linked-spec",
            title: "Linked Title",
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::High,
            objective: "Neutral Objective",
            body_md: "Prior verdict",
            milestones_json: "[]",
            criteria: &[SpecCriterionInputRow { seq: Some(1), text: "Neutral criterion".to_owned() }],
            now_ms: 10,
        })
        .unwrap();
    store.spec_link_task(project.id, linked.id, blind_task.id).unwrap();
    store.spec_criterion_set_accepted(project.id, linked.id, 1, true, Some("you"), 11).unwrap();

    let unlinked = store
        .spec_create(&NewProjectSpec {
            project_id: project.id,
            slug: "unlinked-spec",
            title: "Unlinked",
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::Low,
            objective: "Other",
            body_md: "Secret",
            milestones_json: "[]",
            criteria: &[],
            now_ms: 12,
        })
        .unwrap();

    // Corrupt non-allowlisted columns with invalid UTF-8 TEXT (`CAST(X'FF' AS TEXT)`).
    store
        .conn()
        .execute("UPDATE project_specs SET milestones_json = CAST(X'FF' AS TEXT) WHERE id = ?1", [unlinked.id])
        .unwrap();
    store
        .conn()
        .execute(
            "UPDATE project_specs SET body_md = CAST(X'FF' AS TEXT), milestones_json = CAST(X'FF' AS TEXT) WHERE id = ?1",
            [linked.id],
        )
        .unwrap();
    store
        .conn()
        .execute("UPDATE spec_criteria SET accepted_by = CAST(X'FF' AS TEXT) WHERE spec_id = ?1", [linked.id])
        .unwrap();

    // Unlinked spec returns Ok(None) identically to a missing slug (zero decode error / zero oracle).
    assert_eq!(store.spec_get_linked_neutral(project.id, blind_task.id, "unlinked-spec").unwrap(), None);
    assert_eq!(store.spec_get_linked_neutral(project.id, blind_task.id, "missing-spec").unwrap(), None);

    // Linked spec decodes cleanly returning ONLY allowlisted fields.
    let neutral = store.spec_get_linked_neutral(project.id, blind_task.id, "linked-spec").unwrap().unwrap();
    assert_eq!(
        neutral,
        NeutralSpec {
            id: linked.id,
            slug: "linked-spec".into(),
            title: "Linked Title".into(),
            objective: "Neutral Objective".into(),
        }
    );
    let criteria = store.spec_criteria_neutral_list(project.id, linked.id).unwrap();
    assert_eq!(criteria, vec![NeutralCriterion { seq: 1, text: "Neutral criterion".into() }]);
}

#[test]
fn memory_keeps_cancellation_and_supersession_and_requires_complete_withdrawal_metadata() {
    let store = Ledger::in_memory().unwrap();
    store.conn().execute_batch(
            "INSERT INTO project_stores (id) VALUES (1);
             INSERT INTO projects (id, slug, name, dir, created_at_ms, store_id) VALUES (1, 'alpha', 'Alpha', '/tmp/a', 100, 1);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
             VALUES (1, 1, 'w1', 'worker', 'pi', '[]', 'p-w1', 101);
             INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms, blind)
             VALUES
               (10, 1, 'Cancelled task', 'Aborted', 'working', 1, 110, 111, 0),
               (11, 1, 'Finished task', 'Done', 'finished', 1, 112, 113, 0);
             INSERT INTO project_memory (
               id, store_id, project_id, seq, author_id, author_name, author_role, created_at_ms,
               origin, scope, source_task_id, kind, topic, summary, limitation, basis,
               task_outcome, attempt, verdict, supersedes_id
             ) VALUES
               (1, 1, 1, 1, 1, 'w1', 'worker', 120, 'save', 'task', 10, 'finding', 'risk', 'From cancelled task.', 'unknown', 'observed', NULL, NULL, NULL, NULL),
               (2, 1, 1, 2, 1, 'w1', 'worker', 121, 'finish', 'task', 11, 'decision', 'choice', 'From finished task.', 'none_stated', 'observed', 'success', NULL, NULL, NULL),
               (3, 1, 1, 3, NULL, 'you', 'person', 122, 'save', 'project', NULL, 'decision', 'requirement', 'Project rule.', 'none_stated', 'observed', NULL, NULL, NULL, 2);",
        )
        .unwrap();
    store.task_set_state(10, TaskState::Cancelled, 123).unwrap();
    let m1 = store.memory_get_by_seq(1, 1).unwrap().unwrap();
    let m2 = store.memory_get_by_seq(1, 2).unwrap().unwrap();
    let m3 = store.memory_get_by_seq(1, 3).unwrap().unwrap();
    assert!(m1.source_task_cancelled, "cancelled task memory must preserve cancellation");
    assert!(!m2.source_task_cancelled, "finished task memory stays source_cancelled = 0");
    assert!(!m3.source_task_cancelled, "project memory stays source_cancelled = 0");
    assert_eq!(m2.superseded_by_seq, Some(3));
    assert_eq!(m2.superseded_by_author.as_deref(), Some("you"));
    assert_eq!(m2.superseded_by_role.as_deref(), Some("person"));
    assert_eq!(m3.supersedes_seq, Some(2));
    assert_eq!(
        (m1.withdrawn_at_ms, m1.withdrawn_by_name.as_deref(), m1.withdrawn_by_role.as_deref()),
        (None, None, None)
    );

    // Deleting the cancelled task (`ON DELETE SET NULL`) MUST preserve `source_task_cancelled = true`!
    store.task_delete(10, 200).unwrap();
    let m1_after_delete = store.memory_get_by_seq(1, 1).unwrap().unwrap();
    assert_eq!(m1_after_delete.source_task_id, None);
    assert!(
        m1_after_delete.source_task_cancelled,
        "deleted cancelled task MUST NOT resurrect memory into active search"
    );

    // Deleting the finished task detaches `source_task_id` while keeping `source_task_cancelled = false`!
    store.task_delete(11, 201).unwrap();
    let m2_after_delete = store.memory_get_by_seq(1, 2).unwrap().unwrap();
    assert_eq!(m2_after_delete.source_task_id, None);
    assert!(!m2_after_delete.source_task_cancelled);
    assert_eq!(m2_after_delete.superseded_by_seq, Some(3));

    // Schema CHECK rejects partial withdrawal columns (must be all NULL or all NOT NULL).
    let partial_err = store.conn().execute(
        "UPDATE project_memory SET withdrawn_at_ms = 300, withdrawn_by_name = 'you', withdrawn_by_role = NULL WHERE id = 3",
        [],
    );
    assert!(partial_err.is_err(), "partial withdrawal metadata must violate schema CHECK");
}

/// Verifies `task_set_state(Cancelled)` + `task_delete` cancellation preservation, atomic
/// `memory_withdraw` / `supersedes` conflict rejection, and `spec_current_memory` exclusion
/// of cancelled-deleted, withdrawn, and superseded entries (`[OE-10]`, `[OE-11]`).
#[test]
fn memory_cancel_delete_withdraw_conflicts_and_spec_current_memory_links() {
    use cf_proto::{
        MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic, NativeSpecPriority,
        NativeSpecStatus,
    };

    let store = Ledger::in_memory().unwrap();
    let p = store.project_add("mem-maint", "Mem Maint", "/tmp/mm", 10).unwrap();
    let w1 = store.member_add(&member(p.id, "w1", MemberRole::Worker, "p-w1"), 11).unwrap();
    let t_cancel = store.task_add(p.id, "Will cancel", "brief", 12).unwrap();
    let t_done = store.task_add(p.id, "Will finish", "brief", 13).unwrap();
    store.task_set_state(t_done.id, TaskState::Finished, 14).unwrap();

    let add = |task_id: Option<i64>, scope: MemoryScope, summary: &str, sup: Option<i64>| {
        store.memory_add(&NewMemoryRecord {
            project_id: p.id,
            author_id: Some(w1.id),
            author_name: "w1",
            author_role: "worker",
            created_at_ms: 20,
            origin: MemoryOrigin::Save,
            scope,
            source_task_id: task_id,
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Risk,
            summary: Some(summary),
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Observed,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: sup,
        })
    };

    let m_cancel = add(Some(t_cancel.id), MemoryScope::Task, "Cancelled work note", None).unwrap();
    let m_done = add(Some(t_done.id), MemoryScope::Task, "Completed work note", None).unwrap();
    let m_withdraw = add(None, MemoryScope::Project, "Outdated note", None).unwrap();
    let m_sup_old = add(None, MemoryScope::Project, "Old rule", None).unwrap();
    let m_sup_new = add(None, MemoryScope::Project, "New rule", Some(m_sup_old.id)).unwrap();

    let spec = store
        .spec_create(&NewProjectSpec {
            project_id: p.id,
            slug: "maint-spec",
            title: "Maint",
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::Medium,
            objective: "Check current memory links",
            body_md: "",
            milestones_json: "[]",
            criteria: &[],
            now_ms: 25,
        })
        .unwrap();
    for rec in [&m_cancel, &m_done, &m_withdraw, &m_sup_old, &m_sup_new] {
        store.spec_link_memory(p.id, spec.id, rec.seq).unwrap();
    }

    // Cancel `t_cancel` -> stamps `source_cancelled = 1` immediately, and stays 1 after `task_delete`!
    store.task_set_state(t_cancel.id, TaskState::Cancelled, 30).unwrap();
    assert!(store.memory_get_by_seq(p.id, m_cancel.seq).unwrap().unwrap().source_task_cancelled);
    store.task_delete(t_cancel.id, 31).unwrap();
    let m_cancel_del = store.memory_get_by_seq(p.id, m_cancel.seq).unwrap().unwrap();
    assert_eq!(m_cancel_del.source_task_id, None);
    assert!(m_cancel_del.source_task_cancelled);

    // Delete `t_done` -> `source_task_id` becomes None, `source_task_cancelled` stays false!
    store.task_delete(t_done.id, 32).unwrap();
    let m_done_del = store.memory_get_by_seq(p.id, m_done.seq).unwrap().unwrap();
    assert_eq!(m_done_del.source_task_id, None);
    assert!(!m_done_del.source_task_cancelled);

    // Withdraw `m_withdraw` -> stamps actor & time; second withdraw OR superseding it fails!
    let withdrawn = store.memory_withdraw(p.id, m_withdraw.id, 40, "chief", "chief").unwrap();
    assert_eq!(withdrawn.withdrawn_at_ms, Some(40));
    assert_eq!(withdrawn.withdrawn_by_name.as_deref(), Some("chief"));
    assert_eq!(withdrawn.withdrawn_by_role.as_deref(), Some("chief"));
    assert!(matches!(
        store.memory_withdraw(p.id, m_withdraw.id, 41, "chief", "chief"),
        Err(LedgerError::MemoryAlreadyWithdrawn)
    ));
    assert!(matches!(
        add(None, MemoryScope::Project, "Cannot supersede withdrawn", Some(m_withdraw.id)),
        Err(LedgerError::MemoryAlreadyWithdrawn)
    ));

    // Withdrawing an already-superseded entry fails with `MemoryAlreadySuperseded`!
    assert!(matches!(
        store.memory_withdraw(p.id, m_sup_old.id, 42, "you", "person"),
        Err(LedgerError::MemoryAlreadySuperseded)
    ));

    // `spec_current_memory` returns ONLY active non-superseded, non-withdrawn, non-cancelled
    // linked entries (`m_done` detached-from-completed and `m_sup_new`), excluding `m_cancel`
    // (deleted cancelled task), `m_withdraw`, and `m_sup_old`!
    let current: Vec<(i64, bool, Option<i64>)> = store
        .spec_current_memory(p.id, spec.id)
        .unwrap()
        .into_iter()
        .map(|entry| (entry.record.seq, entry.explicit_link, entry.via_task_id))
        .collect();
    assert_eq!(current, [(m_done.seq, true, None), (m_sup_new.seq, true, None)]);
    let active = store.memory_current_for_project(p.id, 10).unwrap();
    assert_eq!(active.iter().map(|m| m.seq).collect::<Vec<_>>(), [m_sup_new.seq, m_done.seq]);
}

#[test]
fn counsel_memory_is_searchable_and_linkable_but_never_automatic_even_after_a_fork() {
    use cf_proto::{
        MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic, NativeSpecPriority,
        NativeSpecStatus,
    };

    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("one", "One", "/one", 1).unwrap().id;
    let save = |name, role, coordinator| {
        let author = store.member_add(&member(project, name, role, name), 2).unwrap();
        if coordinator {
            store.member_set_consensus(author.id, true, false).unwrap();
        }
        store
            .memory_add(&NewMemoryRecord {
                project_id: project,
                author_id: Some(author.id),
                author_name: name,
                author_role: author.role.word(),
                created_at_ms: 3,
                origin: MemoryOrigin::Save,
                scope: MemoryScope::Project,
                source_task_id: None,
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Risk,
                summary: Some(name),
                limitation: MemoryLimitation::Unknown,
                basis: MemoryBasis::Reported,
                task_outcome: None,
                attempt: None,
                verdict: None,
                supersedes_id: None,
            })
            .unwrap()
    };
    let chief = save("chief", MemberRole::Chief, false);
    let counsel = save("c1", MemberRole::Counsel, false);
    let coordinator = save("lead", MemberRole::Counsel, true);
    let check = |id| {
        let task = store.task_add(id, "Work", "", 4).unwrap();
        let seqs = |rows: Vec<MemoryRecord>| rows.into_iter().map(|m| m.seq).collect::<Vec<_>>();
        assert_eq!(seqs(store.memory_list_project(id).unwrap()), [coordinator.seq, counsel.seq, chief.seq]);
        assert_eq!(seqs(store.memory_current_for_project(id, 1).unwrap()), [chief.seq]);
        assert_eq!(store.memory_current_count(id).unwrap(), 1);
        assert_eq!(seqs(store.task_context_memory(id, task.id, true).unwrap()), [chief.seq]);
    };
    check(project);
    // Neither a new role for the same member nor a detached author changes the published role.
    store.member_set_roles(counsel.author_id.unwrap(), &[MemberRole::Worker]).unwrap();
    check(project);
    check(store.project_thread_add(project, false, "two", "Two", 5).unwrap().id);

    let spec = store
        .spec_create(&NewProjectSpec {
            project_id: project,
            slug: "guide",
            title: "Guide",
            status: NativeSpecStatus::Active,
            priority: NativeSpecPriority::Medium,
            objective: "",
            body_md: "",
            milestones_json: "[]",
            criteria: &[],
            now_ms: 6,
        })
        .unwrap();
    for row in [&counsel, &coordinator] {
        assert!(store.spec_link_memory(project, spec.id, row.seq).unwrap());
    }
    let linked = store.spec_current_memory(project, spec.id).unwrap();
    assert_eq!(
        linked.into_iter().map(|e| (e.record.seq, e.explicit_link)).collect::<Vec<_>>(),
        [(counsel.seq, true), (coordinator.seq, true)]
    );
    check(project);
}

/// A spec shows the current records of its directly linked tasks, derived as
/// it is read, beside what is linked to it by hand: each record once, with where it came from;
/// never copied into `spec_memory_links`, never across projects (`T-1916`).
#[test]
fn spec_memory_derives_all_linked_task_kinds_at_read_time() {
    use cf_proto::{
        MemoryAttempt, MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic,
        MemoryVerdict, NativeSpecPriority, NativeSpecStatus,
    };

    let store = Ledger::in_memory().unwrap();
    let p = store.project_add("derive", "Derive", "/tmp/derive", 10).unwrap();
    let q = store.project_add("other", "Other", "/tmp/other", 10).unwrap();
    let add = |project_id: i64, task: Option<i64>, kind: MemoryKind, supersedes_id: Option<i64>| {
        store
            .memory_add(&NewMemoryRecord {
                project_id,
                author_id: None,
                author_name: "you",
                author_role: "person",
                created_at_ms: 20,
                origin: MemoryOrigin::Save,
                scope: if task.is_some() { MemoryScope::Task } else { MemoryScope::Project },
                source_task_id: task,
                kind,
                topic: MemoryTopic::Choice,
                summary: None,
                limitation: MemoryLimitation::Unknown,
                basis: MemoryBasis::Reported,
                task_outcome: None,
                attempt: (kind == MemoryKind::Attempt).then_some(MemoryAttempt::Tried),
                verdict: (kind == MemoryKind::Verification).then_some(MemoryVerdict::Pass),
                supersedes_id,
            })
            .unwrap()
    };
    let spec_in = |project_id: i64, slug: &str| {
        store
            .spec_create(&NewProjectSpec {
                project_id,
                slug,
                title: slug,
                status: NativeSpecStatus::Active,
                priority: NativeSpecPriority::Medium,
                objective: "",
                body_md: "",
                milestones_json: "[]",
                criteria: &[],
                now_ms: 25,
            })
            .unwrap()
    };
    let shown = |project_id: i64, spec_id: i64| -> Vec<(i64, bool, Option<i64>)> {
        let entries = store.spec_current_memory(project_id, spec_id).unwrap();
        entries.into_iter().map(|entry| (entry.record.seq, entry.explicit_link, entry.via_task_id)).collect()
    };

    let spec = spec_in(p.id, "evidence");
    let linked = store.task_add(p.id, "Linked", "b", 11).unwrap();
    let late = store.task_add(p.id, "Linked later", "b", 11).unwrap();
    let dropped = store.task_add(p.id, "Cancelled", "b", 11).unwrap();
    let done = store.task_add(p.id, "Finished then deleted", "b", 11).unwrap();
    let decision = add(p.id, Some(linked.id), MemoryKind::Decision, None);
    let verification = add(p.id, Some(linked.id), MemoryKind::Verification, None);
    let finding = add(p.id, Some(linked.id), MemoryKind::Finding, None);
    let attempt = add(p.id, Some(linked.id), MemoryKind::Attempt, None);
    let replaced = add(p.id, Some(linked.id), MemoryKind::Decision, None);
    let replacement = add(p.id, Some(linked.id), MemoryKind::Decision, Some(replaced.id));
    let outgrown = add(p.id, Some(linked.id), MemoryKind::Decision, None);
    let project_rule = add(p.id, None, MemoryKind::Decision, Some(outgrown.id));
    let withdrawn = add(p.id, Some(linked.id), MemoryKind::Verification, None);
    let from_late = add(p.id, Some(late.id), MemoryKind::Decision, None);
    let from_dropped = add(p.id, Some(dropped.id), MemoryKind::Decision, None);
    let done_derived = add(p.id, Some(done.id), MemoryKind::Verification, None);
    let done_both = add(p.id, Some(done.id), MemoryKind::Verification, None);
    store.memory_withdraw(p.id, withdrawn.id, 30, "chief", "chief").unwrap();
    for task in [&linked, &dropped, &done] {
        assert!(store.spec_link_task(p.id, spec.id, task.id).unwrap());
    }

    // All four kinds show, excluding superseded or withdrawn records and unlinked replacements.
    let derived = |rec: &MemoryRecord| (rec.seq, false, rec.source_task_id);
    assert_eq!(
        shown(p.id, spec.id),
        [&decision, &verification, &finding, &attempt, &replacement, &from_dropped, &done_derived, &done_both]
            .map(derived)
    );

    // A cancelled task's records go while it is still linked, and stay gone once it is deleted.
    store.task_set_state(dropped.id, TaskState::Cancelled, 31).unwrap();
    assert_eq!(store.spec_task_ids(p.id, spec.id).unwrap(), [linked.id, dropped.id, done.id]);
    assert_eq!(
        shown(p.id, spec.id),
        [&decision, &verification, &finding, &attempt, &replacement, &done_derived, &done_both].map(derived)
    );
    // Current project context includes unlinked rows. Project records outrank newer task
    // records. Neither history, cancelled sources nor another project's rows count.
    let rule = add(p.id, None, MemoryKind::Finding, None);
    let recent = add(p.id, Some(late.id), MemoryKind::Attempt, None);
    add(q.id, None, MemoryKind::Decision, None);
    let current =
        |limit| store.memory_current_for_project(p.id, limit).unwrap().into_iter().map(|r| r.id).collect::<Vec<_>>();
    let expected = [
        &rule,
        &project_rule,
        &recent,
        &done_both,
        &done_derived,
        &from_late,
        &replacement,
        &attempt,
        &finding,
        &verification,
        &decision,
    ]
    .map(|r| r.id);
    assert_eq!(current(20), expected);
    assert_eq!(store.memory_current_count(p.id).unwrap(), expected.len());
    assert_eq!(current(3), expected[..3]);
    assert!(current(0).is_empty());
    store.task_delete(dropped.id, 32).unwrap();
    // A finished task's deleted: its link goes with it, so only a record linked by hand stays.
    store.task_set_state(done.id, TaskState::Finished, 33).unwrap();
    assert!(store.spec_link_memory(p.id, spec.id, done_both.seq).unwrap());
    store.task_delete(done.id, 34).unwrap();
    assert_eq!(
        shown(p.id, spec.id),
        [
            derived(&decision),
            derived(&verification),
            derived(&finding),
            derived(&attempt),
            derived(&replacement),
            (done_both.seq, true, None)
        ]
    );

    // Linked by hand: any kind, each record once with both marks when it is also derived.
    for rec in [&decision, &finding, &attempt, &project_rule] {
        assert!(store.spec_link_memory(p.id, spec.id, rec.seq).unwrap());
    }
    let via = Some(linked.id);
    assert_eq!(
        shown(p.id, spec.id),
        [
            (decision.seq, true, via),
            (verification.seq, false, via),
            (finding.seq, true, via),
            (attempt.seq, true, via),
            (replacement.seq, false, via),
            (project_rule.seq, true, None),
            (done_both.seq, true, None),
        ]
    );

    // A task linked later shows at once; unlinked, its derived-only record goes at once.
    assert!(store.spec_link_task(p.id, spec.id, late.id).unwrap());
    assert!(shown(p.id, spec.id).contains(&(from_late.seq, false, Some(late.id))));
    assert!(store.spec_unlink_task(p.id, spec.id, late.id).unwrap());
    assert!(!shown(p.id, spec.id).iter().any(|(seq, ..)| *seq == from_late.seq));

    // Unlinking the task keeps what was linked by hand; unlinking a record by hand keeps it while
    // its task is linked.
    assert!(store.spec_unlink_memory(p.id, spec.id, decision.seq).unwrap());
    assert!(shown(p.id, spec.id).contains(&(decision.seq, false, via)));
    assert!(store.memory_spec_slugs(p.id, decision.id).unwrap().is_empty());
    assert!(store.spec_link_memory(p.id, spec.id, decision.seq).unwrap());
    assert_eq!(store.memory_spec_slugs(p.id, decision.id).unwrap(), [spec.slug.as_str()]);
    assert!(store.spec_unlink_task(p.id, spec.id, linked.id).unwrap());
    let by_hand = [&decision, &finding, &attempt, &project_rule, &done_both].map(|rec| (rec.seq, true, None));
    assert_eq!(shown(p.id, spec.id), by_hand);

    // Nothing derived was ever copied into the explicit links.
    let explicit = [&decision, &finding, &attempt, &project_rule, &done_both].map(|rec| rec.seq);
    assert_eq!(store.spec_memory_seqs(p.id, spec.id).unwrap(), explicit);

    // Another project's spec, task and memory never cross over, even through forged link rows.
    let other_spec = spec_in(q.id, "evidence");
    let other_task = store.task_add(q.id, "Other", "b", 11).unwrap();
    let other_decision = add(q.id, Some(other_task.id), MemoryKind::Decision, None);
    assert!(store.spec_link_task(q.id, other_spec.id, other_task.id).unwrap());
    assert_eq!(shown(q.id, other_spec.id), [(other_decision.seq, false, Some(other_task.id))]);
    assert!(shown(q.id, spec.id).is_empty());
    assert!(shown(p.id, other_spec.id).is_empty());
    store
        .conn()
        .execute(
            "INSERT INTO spec_task_links (spec_id, task_id) VALUES (?1, ?2);",
            rusqlite::params![spec.id, other_task.id],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO spec_memory_links (spec_id, memory_id) VALUES (?1, ?2);",
            rusqlite::params![spec.id, other_decision.id],
        )
        .unwrap();
    assert_eq!(shown(p.id, spec.id), by_hand);
    for project in [p.id, q.id] {
        assert!(store.memory_spec_slugs(project, other_decision.id).unwrap().is_empty());
    }
}

#[test]
fn project_memory_ids_are_never_reused_after_project_deletion_and_reopen() {
    use cf_proto::{MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic};

    let seed_two_projects = |path: &std::path::Path| {
        let store = Ledger::open(path).unwrap();
        store.project_add("p1", "P1", "/tmp/p1", 100).unwrap();
        store.project_add("p2", "P2", "/tmp/p2", 101).unwrap();
        store.conn().execute_batch(
            "INSERT INTO project_memory (
               store_id, project_id, seq, author_id, author_name, author_role, created_at_ms,
               origin, scope, source_task_id, kind, topic, summary, limitation, basis
             ) VALUES
               (1, 1, 1, NULL, 'you', 'person', 110, 'save', 'project', NULL, 'finding', 'risk', 'P1 note', 'unknown', 'observed'),
               (2, 2, 1, NULL, 'you', 'person', 111, 'save', 'project', NULL, 'finding', 'risk', 'P2 note', 'unknown', 'observed');",
        )
        .unwrap();
        store
    };

    // Case 1: delete the newest project (`p2`, id = 2) -> surviving row has id = 1, sequence was 2.
    let tmp = tempfile::tempdir().unwrap();
    let case1_path = tmp.path().join("case1.sqlite3");
    {
        let store = seed_two_projects(&case1_path);
        store.project_remove(2).unwrap();
    }
    let store1 = Ledger::open(&case1_path).unwrap();
    let seq1: i64 = store1
        .conn()
        .query_row("SELECT seq FROM sqlite_sequence WHERE name = 'project_memory'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(seq1, 2, "high-water mark 2 must survive deletion of newest project");
    let next1 = store1
        .memory_add(&NewMemoryRecord {
            project_id: 1,
            author_id: None,
            author_name: "you",
            author_role: "person",
            created_at_ms: 200,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Decision,
            topic: MemoryTopic::Choice,
            summary: Some("After reopen"),
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Observed,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap();
    assert_eq!(next1.id, 3, "next internal id must be 3, never reusing deleted id 2");
    assert_eq!(next1.seq, 2);

    // Case 2: delete BOTH projects -> 0 surviving rows, sequence was 2.
    let case2_path = tmp.path().join("case2.sqlite3");
    {
        let store = seed_two_projects(&case2_path);
        store.project_remove(1).unwrap();
        store.project_remove(2).unwrap();
    }
    let store2 = Ledger::open(&case2_path).unwrap();
    let seq2: i64 = store2
        .conn()
        .query_row("SELECT seq FROM sqlite_sequence WHERE name = 'project_memory'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(seq2, 2, "high-water mark 2 must survive empty project_memory");
    let p3 = store2.project_add("p3", "P3", "/tmp/p3", 300).unwrap();
    let next2 = store2
        .memory_add(&NewMemoryRecord {
            project_id: p3.id,
            author_id: None,
            author_name: "you",
            author_role: "person",
            created_at_ms: 301,
            origin: MemoryOrigin::Save,
            scope: MemoryScope::Project,
            source_task_id: None,
            kind: MemoryKind::Decision,
            topic: MemoryTopic::Choice,
            summary: Some("Fresh project after wipe"),
            limitation: MemoryLimitation::Unknown,
            basis: MemoryBasis::Observed,
            task_outcome: None,
            attempt: None,
            verdict: None,
            supersedes_id: None,
        })
        .unwrap();
    assert_eq!(next2.id, 3, "next internal id must be 3 even when all prior rows were deleted");
    assert_eq!(next2.seq, 1);
}

#[test]
fn open_task_ids_of_matches_open_tasks_of_across_states_and_members() {
    let store = Ledger::in_memory().unwrap();
    let p = store.project_add("p", "P", "/tmp/p", 1).unwrap();
    let w1 = store
        .member_add(
            &NewMember {
                project_id: p.id,
                name: "w1",
                role: MemberRole::Worker,
                tier: Some(Tier::Standard),
                harness: "codex",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: "pass-w1",
                roles: &[MemberRole::Worker],
            },
            1,
        )
        .unwrap();
    let w2 = store
        .member_add(
            &NewMember {
                project_id: p.id,
                name: "w2",
                role: MemberRole::Worker,
                tier: Some(Tier::Standard),
                harness: "codex",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: "pass-w2",
                roles: &[MemberRole::Worker],
            },
            2,
        )
        .unwrap();
    let w3 = store
        .member_add(
            &NewMember {
                project_id: p.id,
                name: "w3",
                role: MemberRole::Worker,
                tier: Some(Tier::Standard),
                harness: "codex",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: "pass-w3",
                roles: &[MemberRole::Worker],
            },
            3,
        )
        .unwrap();

    let all_states = [
        TaskState::Backlog,
        TaskState::Lined,
        TaskState::Queued,
        TaskState::Working,
        TaskState::Waiting,
        TaskState::Done,
        TaskState::Finished,
        TaskState::Cancelled,
    ];
    let mut expected_w1 = Vec::new();
    for (i, state) in all_states.into_iter().enumerate() {
        let brief = format!("Brief {i}: {}", "x".repeat(512));
        let task = store.task_add(p.id, &format!("Task {i}"), &brief, 10 + i as u64).unwrap();
        store.task_set_assignee(task.id, Some(w1.id), 20 + i as u64).unwrap();
        store.task_set_state(task.id, state, 30 + i as u64).unwrap();
        if matches!(state, TaskState::Queued | TaskState::Working | TaskState::Waiting | TaskState::Done) {
            expected_w1.push(task.id);
        }
    }
    let w2_task = store.task_add(p.id, "Other member", "brief", 100).unwrap();
    store.task_set_assignee(w2_task.id, Some(w2.id), 101).unwrap();
    store.task_set_state(w2_task.id, TaskState::Working, 102).unwrap();

    for (member_id, expected) in [(w1.id, expected_w1), (w2.id, vec![w2_task.id]), (w3.id, vec![])] {
        let full_ids: Vec<i64> = store.open_tasks_of(member_id).unwrap().into_iter().map(|t| t.id).collect();
        let fast_ids = store.open_task_ids_of(member_id).unwrap();
        assert_eq!(fast_ids, expected, "member {member_id}");
        assert_eq!(fast_ids, full_ids, "member {member_id}");
    }
}

#[test]
fn count_only_badge_queries_match_full_reads_across_states_and_projects() {
    let store = Ledger::in_memory().unwrap();
    let p1 = store.project_add("p1", "P1", "/tmp/p1", 1).unwrap();
    let p2 = store.project_add("p2", "P2", "/tmp/p2", 2).unwrap();
    let chief1 = store
        .member_add(
            &NewMember {
                project_id: p1.id,
                name: "chief",
                role: MemberRole::Chief,
                tier: None,
                harness: "codex",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: "pass-c1",
                roles: &[MemberRole::Chief],
            },
            3,
        )
        .unwrap();
    let counsel1 = store
        .member_add(
            &NewMember {
                project_id: p1.id,
                name: "counsel1",
                role: MemberRole::Counsel,
                tier: None,
                harness: "codex",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: "pass-co1",
                roles: &[MemberRole::Counsel],
            },
            4,
        )
        .unwrap();

    let assert_parity = |pid: i64| {
        assert_eq!(store.unread_for_person_count(pid).unwrap(), store.unread_for_person(pid).unwrap().len());
        assert_eq!(store.pending_approvals_count(pid).unwrap(), store.pending_approvals(pid).unwrap().len());
    };
    assert_parity(p1.id);
    assert_parity(p2.id);

    // Unread person message + read person message + member-addressed message.
    let m1 = store
        .message_add(
            &NewMessage {
                project_id: p1.id,
                to: Party::Person,
                from: Party::Member(chief1.id),
                task_id: None,
                kind: MessageKind::Note,
                body: "Unread note 1",
                reply_to: None,
                subject_member_id: None,
            },
            10,
        )
        .unwrap();
    let m2 = store
        .message_add(
            &NewMessage {
                project_id: p1.id,
                to: Party::Person,
                from: Party::Member(chief1.id),
                task_id: None,
                kind: MessageKind::Question,
                body: "Unread question",
                reply_to: None,
                subject_member_id: None,
            },
            11,
        )
        .unwrap();
    let _to_member = store
        .message_add(
            &NewMessage {
                project_id: p1.id,
                to: Party::Member(chief1.id),
                from: Party::Person,
                task_id: None,
                kind: MessageKind::Note,
                body: "Not for person",
                reply_to: None,
                subject_member_id: None,
            },
            12,
        )
        .unwrap();
    // Drafts: pending, declined, replaced, and approved.
    let d_pending = store
        .message_add(
            &NewMessage {
                project_id: p1.id,
                to: Party::Member(chief1.id),
                from: Party::Member(counsel1.id),
                task_id: None,
                kind: MessageKind::Note,
                body: "Pending draft",
                reply_to: None,
                subject_member_id: None,
            },
            13,
        )
        .unwrap();
    store.message_set_withheld(d_pending.id, Some(cf_proto::Withheld::Pending)).unwrap();
    let d_declined = store
        .message_add(
            &NewMessage {
                project_id: p1.id,
                to: Party::Member(chief1.id),
                from: Party::Member(counsel1.id),
                task_id: None,
                kind: MessageKind::Note,
                body: "Declined draft",
                reply_to: None,
                subject_member_id: None,
            },
            14,
        )
        .unwrap();
    store.message_set_withheld(d_declined.id, Some(cf_proto::Withheld::Declined)).unwrap();
    let d_replaced = store
        .message_add(
            &NewMessage {
                project_id: p1.id,
                to: Party::Member(chief1.id),
                from: Party::Member(counsel1.id),
                task_id: None,
                kind: MessageKind::Note,
                body: "Replaced draft",
                reply_to: None,
                subject_member_id: None,
            },
            15,
        )
        .unwrap();
    store.message_set_withheld(d_replaced.id, Some(cf_proto::Withheld::Replaced)).unwrap();

    assert_eq!(store.unread_for_person_count(p1.id).unwrap(), 2);
    assert_eq!(store.pending_approvals_count(p1.id).unwrap(), 1);
    assert_parity(p1.id);
    assert_parity(p2.id);

    // Mark m1 read and approve d_pending (initial revision is 0).
    store.mark_read(&[m1.id], 20).unwrap();
    assert!(store.message_approve(d_pending.id, None, 0).unwrap());
    assert_eq!(store.unread_for_person_count(p1.id).unwrap(), 1);
    assert_eq!(store.pending_approvals_count(p1.id).unwrap(), 0);
    assert_parity(p1.id);

    // Mark m2 read -> zero everywhere.
    store.mark_read(&[m2.id], 21).unwrap();
    assert_eq!(store.unread_for_person_count(p1.id).unwrap(), 0);
    assert_parity(p1.id);
}

mod member_retries {
    use super::*;
    use std::sync::{Arc, Barrier};
    fn blocked_worker() -> (Ledger, i64, i64) {
        let store = Ledger::in_memory().unwrap();
        let project = store.project_add("one", "One", "/one", 0).unwrap();
        let w1 = store.member_add(&member(project.id, "w1", MemberRole::Worker, "w1"), 0).unwrap();
        store.member_add(&member(project.id, "w2", MemberRole::Worker, "w2"), 0).unwrap();
        let task = work_for(&store, w1.id);
        (store, w1.id, task)
    }

    /// A new task of project 1, in `member`'s hand.
    fn work_for(store: &Ledger, member: i64) -> i64 {
        let task = store.task_add(1, "task", "", 0).unwrap();
        store.task_set_assignee(task.id, Some(member), 0).unwrap();
        store.task_set_state(task.id, TaskState::Working, 0).unwrap();
        task.id
    }

    /// A confirmed refusal blocks its member until an attempt the person allowed is seen to succeed:
    /// a later refusal is the same incident, no time ends it, a failed attempt leaves it, and only its
    /// own attempt's success ends it. A refusal after that is an incident of its own.
    #[test]
    fn a_block_holds_until_its_own_attempt_succeeds() {
        let (store, w1, task) = blocked_worker();
        let (block, began) = store.member_block_record(w1, Some(task), &usage_refused(10, None)).unwrap();
        assert!(began);
        assert_eq!((block.member_id, block.task_id, block.version, block.blocked_at_ms), (w1, Some(task), 0, 10));
        assert_eq!(block.tasks, [BlockedTask { task_id: task, interrupted_at_ms: 10, not_moved_to: None }]);
        // A sibling's later refusal: the same incident with the newer evidence, both tasks held, the
        // retry still for the first.
        let sibling = work_for(&store, w1);
        let credit = BlockEvidence {
            kind: RefusalKind::Credit,
            heading: "Out of credit",
            at_ms: 20,
            provider_reset_ms: Some(99),
        };
        let (again, began) = store.member_block_record(w1, Some(sibling), &credit).unwrap();
        assert!(!began);
        assert_eq!(
            (again.incident, again.kind, again.at_ms, again.blocked_at_ms),
            (block.incident, RefusalKind::Credit, 20, 10)
        );
        assert_eq!((again.task_id, again.provider_reset_ms, again.version), (Some(task), Some(99), 0));
        assert_eq!(
            again.tasks.iter().map(|t| (t.task_id, t.interrupted_at_ms)).collect::<Vec<_>>(),
            [(task, 10), (sibling, 20)]
        );
        assert!(store.member_block_mark_told(w1, block.incident).unwrap());
        assert!(!store.member_block_mark_told(w1, block.incident).unwrap());
        // A member that is not on the team is not blocked.
        store.member_leave(2, 1).unwrap();
        assert!(matches!(store.member_block_record(2, None, &usage_refused(1, None)), Err(LedgerError::StaleBlock)));
        assert!(store.member_block(2).unwrap().is_none());

        // A failed attempt: still blocked, with what it met, nothing scheduled; its key is stale.
        let again = store.member_block(w1).unwrap().unwrap();
        let attempt = store.member_retry_claim(again.key(), RetryTrigger::Manual, 30).unwrap();
        assert_eq!((attempt.version, attempt.task_id, attempt.trigger), (1, Some(task), RetryTrigger::Manual));
        assert!(matches!(
            store.member_retry_claim(again.key(), RetryTrigger::Manual, 30),
            Err(LedgerError::StaleBlock)
        ));
        assert_eq!(store.member_retry_failed(&attempt, Some(&usage_refused(31, Some(500)))).unwrap(), 2);
        let failed = store.member_block(w1).unwrap().unwrap();
        assert_eq!(
            (failed.incident, failed.kind, failed.at_ms, failed.provider_reset_ms),
            (block.incident, RefusalKind::Usage, 31, Some(500))
        );
        assert_eq!((failed.attempt, failed.scheduled, failed.version, failed.told), (None, None, 2, true));
        assert!(matches!(store.member_block_recovered(&attempt), Err(LedgerError::StaleBlock)));
        assert!(matches!(store.member_retry_failed(&attempt, None), Err(LedgerError::StaleBlock)));

        // Only the current attempt's success ends it.
        let second = store.member_retry_claim(failed.key(), RetryTrigger::Manual, 40).unwrap();
        assert!(matches!(store.member_block_recovered(&attempt), Err(LedgerError::StaleBlock)));
        store.member_block_recovered(&second).unwrap();
        assert!(store.member_block(w1).unwrap().is_none());
        assert!(matches!(store.member_block_recovered(&second), Err(LedgerError::StaleBlock)));
        let (next, began) = store.member_block_record(w1, Some(task), &usage_refused(50, None)).unwrap();
        assert!(began && next.incident > block.incident);
        assert!(matches!(
            store.member_retry_claim(again.key(), RetryTrigger::Manual, 50),
            Err(LedgerError::StaleBlock)
        ));
    }

    /// A standing seat can retry its own run. An unbound worker can only verify access.
    #[test]
    fn only_a_standing_seat_is_retried_on_no_task() {
        let store = Ledger::in_memory().unwrap();
        let project = store.project_add("one", "One", "/one", 0).unwrap();
        let chief = store.member_add(&member(project.id, "chief", MemberRole::Chief, "l"), 0).unwrap().id;
        let worker = store.member_add(&member(project.id, "w1", MemberRole::Worker, "w"), 0).unwrap().id;
        let (seat, _) = store.member_block_record(chief, None, &usage_refused(1, None)).unwrap();
        assert!(matches!(
            store.member_retry_claim(seat.key(), RetryTrigger::VerifyAccess, 2),
            Err(LedgerError::StaleBlock)
        ));
        let attempt = store.member_retry_claim(seat.key(), RetryTrigger::Manual, 2).unwrap();
        assert_eq!(attempt.task_id, None);
        let (unbound, _) = store.member_block_record(worker, None, &usage_refused(1, None)).unwrap();
        assert!(matches!(
            store.member_retry_claim(unbound.key(), RetryTrigger::Manual, 2),
            Err(LedgerError::NoRetryTarget)
        ));
        assert_eq!(store.member_block(worker).unwrap().unwrap(), unbound);
    }

    #[test]
    fn verify_access_uses_one_attempt_and_never_touches_transferred_work() {
        let (store, worker, task) = blocked_worker();
        let (held, _) = store.member_block_record(worker, Some(task), &usage_refused(1, Some(99))).unwrap();
        let verify = |key| store.member_retry_claim(key, RetryTrigger::VerifyAccess, 5);
        assert!(matches!(verify(held.key()), Err(LedgerError::StaleBlock)));
        store.task_set_assignee(task, Some(2), 3).unwrap();
        let transferred = store.task(task).unwrap().unwrap();
        let current = || store.member_block(worker).unwrap().unwrap();
        let unbound = current();
        assert!(matches!(verify(held.key()), Err(LedgerError::StaleBlock)));
        let check = verify(unbound.key()).unwrap();
        assert_eq!(check.task_id, None);
        assert_eq!(current().attempt, Some(check));
        assert!(matches!(verify(unbound.key()), Err(LedgerError::StaleBlock)));
        assert!(matches!(verify(current().key()), Err(LedgerError::StaleBlock)));
        let wrong = RetryAttempt { trigger: RetryTrigger::Manual, ..check };
        assert!(matches!(store.member_block_recovered(&wrong), Err(LedgerError::StaleBlock)));
        assert!(matches!(store.member_retry_failed(&wrong, None), Err(LedgerError::StaleBlock)));

        store.member_retry_failed(&check, None).unwrap();
        let failed = current();
        assert_eq!((failed.incident, failed.attempt, failed.scheduled), (held.incident, None, None));
        let authorized = verify(failed.key()).unwrap();
        assert!(matches!(store.member_block_recovered(&check), Err(LedgerError::StaleBlock)));
        store.member_block_recovered(&authorized).unwrap();
        assert!(store.member_block(worker).unwrap().is_none());
        assert_eq!(store.task(task).unwrap().unwrap(), transferred);
    }

    #[test]
    fn verify_access_is_retired_when_a_target_appears() {
        for rework in [false, true] {
            let (store, worker, task) = blocked_worker();
            store.task_set_state(task, TaskState::Done, 1).unwrap();
            let (done, _) = store.member_block_record(worker, Some(task), &usage_refused(2, None)).unwrap();
            let check = store.member_retry_claim(done.key(), RetryTrigger::VerifyAccess, 3).unwrap();
            let target = if rework {
                store.task_set_state(task, TaskState::Working, 4).unwrap();
                task
            } else {
                let other = work_for(&store, worker);
                store.member_block_record(worker, Some(other), &usage_refused(4, None)).unwrap();
                other
            };
            assert!(matches!(store.member_block_recovered(&check), Err(LedgerError::StaleBlock)));
            assert!(matches!(store.member_retry_failed(&check, None), Err(LedgerError::StaleBlock)));
            let held = store.member_block(worker).unwrap().unwrap();
            assert_eq!((held.task_id, held.attempt, held.scheduled), (Some(target), None, None));
            assert!(held.version > check.version);
            assert!(matches!(
                store.member_retry_claim(held.key(), RetryTrigger::VerifyAccess, 5),
                Err(LedgerError::StaleBlock)
            ));
            let retry = store.member_retry_claim(held.key(), RetryTrigger::Manual, 5).unwrap();
            assert_eq!(retry.task_id, Some(target));
        }
    }

    #[test]
    fn verify_access_is_never_relaunched_after_restart_or_configuration_change() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let prior = Ledger::open(&path).unwrap();
        let project = prior.project_add("one", "One", "/one", 0).unwrap();
        let w = prior.member_add(&member(project.id, "w1", MemberRole::Worker, "w"), 0).unwrap();
        let (block, _) = prior.member_block_record(w.id, None, &usage_refused(1, None)).unwrap();
        let old = prior.member_retry_claim(block.key(), RetryTrigger::VerifyAccess, 2).unwrap();
        let store = Ledger::open(&path).unwrap();
        let current = || store.member_block(w.id).unwrap().unwrap();
        assert!(matches!(prior.member_block_recovered(&old), Err(LedgerError::StaleBlock)));
        assert!(matches!(store.member_block_recovered(&old), Err(LedgerError::StaleBlock)));
        assert!(store.member_retries_scheduled().unwrap().is_empty());
        assert!(current().attempt.is_none());
        let check = store.member_retry_claim(current().key(), RetryTrigger::VerifyAccess, 3).unwrap();
        store
            .member_change(w.id, &w.harness, w.model.as_deref(), w.effort.as_deref(), None, &["--changed".into()])
            .unwrap();
        assert!(matches!(store.member_block_recovered(&check), Err(LedgerError::StaleBlock)));
        let check = store.member_retry_claim(current().key(), RetryTrigger::VerifyAccess, 4).unwrap();
        store.member_set_stopped(w.id, true).unwrap();
        assert!(matches!(store.member_block_recovered(&check), Err(LedgerError::StaleBlock)));
        assert_eq!((current().incident, current().attempt, current().scheduled), (block.incident, None, None));
    }

    /// One retry opportunity a block: at the provider's stated reset (never an invented one) or a
    /// time the person chose; replaced or cancelled only from what was read; claimed once when due,
    /// by its wake or by the person, whichever comes first.
    #[test]
    fn a_retry_is_scheduled_replaced_cancelled_and_claimed_once() {
        let (store, w1, task) = blocked_worker();
        let (block, _) = store.member_block_record(w1, Some(task), &usage_refused(10, None)).unwrap();
        // The provider stated no reset: none is scheduled from it, and nothing changes.
        assert!(matches!(
            store.member_retry_schedule(block.key(), RetryWhen::ProviderReset),
            Err(LedgerError::ResetUnknown)
        ));
        assert_eq!(store.member_block(w1).unwrap().unwrap(), block);
        assert!(matches!(store.member_retry_cancel(block.key()), Err(LedgerError::StaleBlock)));
        // A schedule the person set stands, whole, through a refused provider schedule and through
        // every call on a stale key, of this incident or another.
        let owner = store.member_retry_schedule(block.key(), RetryWhen::At(60)).unwrap();
        let scheduled = store.member_block(w1).unwrap().unwrap();
        assert!(matches!(
            store.member_retry_schedule(scheduled.key(), RetryWhen::ProviderReset),
            Err(LedgerError::ResetUnknown)
        ));
        assert!(matches!(store.member_retry_schedule(block.key(), RetryWhen::At(70)), Err(LedgerError::StaleBlock)));
        assert!(matches!(
            store.member_retry_schedule(block.key(), RetryWhen::ProviderReset),
            Err(LedgerError::StaleBlock)
        ));
        assert!(matches!(store.member_retry_cancel(block.key()), Err(LedgerError::StaleBlock)));
        assert!(matches!(
            store.member_retry_claim(block.key(), RetryTrigger::Scheduled, 60),
            Err(LedgerError::StaleBlock)
        ));
        let elsewhere = RetryKey { incident: block.incident + 1, ..scheduled.key() };
        assert!(matches!(store.member_retry_cancel(elsewhere), Err(LedgerError::StaleBlock)));
        assert!(matches!(store.member_retry_schedule(elsewhere, RetryWhen::At(80)), Err(LedgerError::StaleBlock)));
        assert_eq!(store.member_block(w1).unwrap().unwrap(), scheduled);
        assert_eq!(
            (scheduled.version, scheduled.scheduled),
            (owner, Some(RetrySchedule { at_ms: 60, source: RetrySource::Owner }))
        );
        store.member_retry_cancel(scheduled.key()).unwrap();
        let (block, _) = store.member_block_record(w1, None, &usage_refused(11, Some(100))).unwrap();
        let v1 = store.member_retry_schedule(block.key(), RetryWhen::ProviderReset).unwrap();
        let at = |at_ms, source| Some(RetrySchedule { at_ms, source });
        assert_eq!(store.member_block(w1).unwrap().unwrap().scheduled, at(100, RetrySource::Provider));
        // What was read before is stale: the person's reschedule must read again.
        assert!(matches!(store.member_retry_schedule(block.key(), RetryWhen::At(200)), Err(LedgerError::StaleBlock)));
        let key = |version| RetryKey { version, ..block.key() };
        let v2 = store.member_retry_schedule(key(v1), RetryWhen::At(200)).unwrap();
        assert_eq!(store.member_retries_scheduled().unwrap()[0].scheduled, at(200, RetrySource::Owner));
        // The replaced wake finds its key stale; the current one is not due before its time.
        assert!(matches!(
            store.member_retry_claim(key(v1), RetryTrigger::Scheduled, 300),
            Err(LedgerError::StaleBlock)
        ));
        assert!(matches!(
            store.member_retry_claim(key(v2), RetryTrigger::Scheduled, 199),
            Err(LedgerError::StaleBlock)
        ));
        assert!(matches!(store.member_retry_cancel(key(v1)), Err(LedgerError::StaleBlock)));
        let v3 = store.member_retry_cancel(key(v2)).unwrap();
        assert!(store.member_retries_scheduled().unwrap().is_empty());
        assert!(matches!(
            store.member_retry_claim(key(v2), RetryTrigger::Scheduled, 300),
            Err(LedgerError::StaleBlock)
        ));
        assert!(matches!(
            store.member_retry_claim(key(v3), RetryTrigger::Scheduled, 300),
            Err(LedgerError::StaleBlock)
        ));
        // Scheduled again; its wake and the person's Try again race for one attempt.
        let v4 = store.member_retry_schedule(key(v3), RetryWhen::At(250)).unwrap();
        let attempt = store.member_retry_claim(key(v4), RetryTrigger::Scheduled, 250).unwrap();
        assert_eq!(
            (attempt.trigger, attempt.task_id, attempt.claimed_at_ms),
            (RetryTrigger::Scheduled, Some(task), 250)
        );
        assert!(matches!(store.member_retry_claim(key(v4), RetryTrigger::Manual, 251), Err(LedgerError::StaleBlock)));
        let claimed = store.member_block(w1).unwrap().unwrap();
        assert_eq!((claimed.scheduled, claimed.attempt), (None, Some(attempt)));
        // No second opportunity while the attempt is under way.
        assert!(matches!(store.member_retry_schedule(claimed.key(), RetryWhen::At(400)), Err(LedgerError::StaleBlock)));
        assert!(matches!(
            store.member_retry_claim(claimed.key(), RetryTrigger::Manual, 251),
            Err(LedgerError::StaleBlock)
        ));
        // A Try again uses up a schedule as well.
        let v = store.member_retry_failed(&attempt, None).unwrap();
        let v = store.member_retry_schedule(key(v), RetryWhen::At(500)).unwrap();
        store.member_retry_claim(key(v), RetryTrigger::Manual, 260).unwrap();
        assert!(store.member_retries_scheduled().unwrap().is_empty());
    }

    /// The work a retry is for, and an attempt on it, are fenced by that work: when it leaves its
    /// member's hand (reassigned, cancelled, finished, put back in line, deleted) the attempt on it is
    /// over and can end the block no more, the retry moves to the next held work and its schedule is
    /// withdrawn; when other held work leaves, the retry is left as it was. Work reported done is held
    /// still but is no retry's work.
    #[test]
    fn work_that_leaves_takes_its_own_retry_and_no_other() {
        let at = RetryWhen::At(100);
        for change in ["reassigned", "cancelled", "finished", "lined", "deleted"] {
            let (store, w1, first) = blocked_worker();
            let second = work_for(&store, w1);
            store.member_block_record(w1, Some(first), &usage_refused(10, None)).unwrap();
            let (block, _) = store.member_block_record(w1, Some(second), &usage_refused(11, None)).unwrap();
            let attempt = store.member_retry_claim(block.key(), RetryTrigger::Manual, 20).unwrap();
            assert_eq!(attempt.task_id, Some(first));
            // Other held work leaves first: the attempt and its key stand.
            let other = |task| match change {
                "reassigned" => store.task_set_assignee(task, Some(2), 30).unwrap(),
                "cancelled" => store.task_set_state(task, TaskState::Cancelled, 30).unwrap(),
                "finished" => store.task_set_state(task, TaskState::Finished, 30).unwrap(),
                "lined" => store.task_line_up(task, 30).unwrap(),
                _ => store.task_delete(task, 30).unwrap(),
            };
            let third = work_for(&store, w1);
            let (block, _) = store.member_block_record(w1, Some(third), &usage_refused(12, None)).unwrap();
            other(third);
            let kept = store.member_block(w1).unwrap().unwrap();
            assert_eq!((kept.attempt, kept.version, kept.tasks.len()), (Some(attempt), block.version, 2), "{change}");
            // Its own work leaves: the attempt is over and its end counts for nothing.
            other(first);
            let left = store.member_block(w1).unwrap().unwrap();
            assert_eq!(
                (left.incident, left.task_id, left.attempt, left.scheduled),
                (block.incident, Some(second), None, None),
                "{change}"
            );
            assert!(left.version > block.version);
            assert!(matches!(store.member_block_recovered(&attempt), Err(LedgerError::StaleBlock)), "{change}");
            assert!(matches!(store.member_retry_failed(&attempt, None), Err(LedgerError::StaleBlock)), "{change}");
            // A schedule for the next work goes when that work leaves; its wake finds its key stale.
            let v = store.member_retry_schedule(left.key(), at).unwrap();
            other(second);
            let empty = store.member_block(w1).unwrap().unwrap();
            assert_eq!(
                (empty.task_id, empty.tasks.len(), empty.scheduled, empty.version),
                (None, 0, None, v + 1),
                "{change}"
            );
            assert!(matches!(
                store.member_retry_claim(RetryKey { version: v, ..left.key() }, RetryTrigger::Scheduled, 100),
                Err(LedgerError::StaleBlock)
            ));
            // A worker with no held work left is no seat: nothing is claimed.
            assert!(matches!(
                store.member_retry_claim(empty.key(), RetryTrigger::Manual, 101),
                Err(LedgerError::NoRetryTarget)
            ));
        }

        // Reported done, the work stays held but the retry moves on; its attempt under way stays its
        // own, and ends the block when it succeeds.
        let (store, w1, first) = blocked_worker();
        let second = work_for(&store, w1);
        store.member_block_record(w1, Some(first), &usage_refused(10, None)).unwrap();
        let (block, _) = store.member_block_record(w1, Some(second), &usage_refused(11, None)).unwrap();
        store.task_set_state(first, TaskState::Waiting, 11).unwrap();
        assert_eq!(store.member_block(w1).unwrap().unwrap(), block);
        let attempt = store.member_retry_claim(block.key(), RetryTrigger::Manual, 12).unwrap();
        store.task_set_state(first, TaskState::Done, 13).unwrap();
        let done = store.member_block(w1).unwrap().unwrap();
        assert_eq!((done.task_id, done.tasks.len(), done.attempt), (Some(second), 2, Some(attempt)));
        store.member_block_recovered(&attempt).unwrap();
        // Work that is not in its member's hand is not held.
        let other = store.task_add(1, "lined", "", 15).unwrap();
        store.task_set_assignee(other.id, Some(w1), 15).unwrap();
        store.task_line_up(other.id, 15).unwrap();
        let (unheld, _) = store.member_block_record(w1, Some(other.id), &usage_refused(16, None)).unwrap();
        assert_eq!((unheld.task_id, unheld.tasks.len()), (None, 0));
        // Held work reported done and sent back is the retry's work again.
        let (store, w1, task) = blocked_worker();
        store.task_set_state(task, TaskState::Done, 1).unwrap();
        let (done, _) = store.member_block_record(w1, Some(task), &usage_refused(2, None)).unwrap();
        assert_eq!((done.task_id, done.tasks.len()), (None, 1));
        store.task_set_state(task, TaskState::Working, 3).unwrap();
        let back = store.member_block(w1).unwrap().unwrap();
        assert_eq!((back.task_id, back.version), (Some(task), done.version + 1));
    }

    /// A member stopped, started, or run on another harness, model or effort (a Switch) has no retry
    /// left current, its incident and held work kept; a rename or a new tier changes nothing; a
    /// member that leaves takes its block.
    #[test]
    fn runs_that_change_take_the_retry_and_keep_the_incident() {
        let (store, w1, task) = blocked_worker();
        store.member_block_record(w1, Some(task), &usage_refused(10, None)).unwrap();
        let runs: [fn(&Ledger, i64); 5] = [
            |s, id| s.member_set_stopped(id, true).unwrap(),
            |s, id| s.member_set_stopped(id, false).unwrap(),
            |s, id| s.member_change(id, "codex", None, None, None, &[]).unwrap(),
            |s, id| s.member_change(id, "codex", Some("gpt-5"), None, None, &[]).unwrap(),
            |s, id| s.member_change(id, "codex", Some("gpt-5"), Some("high"), None, &[]).unwrap(),
        ];
        for change in runs {
            let block = store.member_block(w1).unwrap().unwrap();
            let v = store.member_retry_schedule(block.key(), RetryWhen::At(100)).unwrap();
            let claimed =
                store.member_retry_claim(RetryKey { version: v, ..block.key() }, RetryTrigger::Manual, 20).unwrap();
            change(&store, w1);
            let after = store.member_block(w1).unwrap().unwrap();
            assert_eq!(
                (after.incident, after.scheduled, after.attempt, after.version, after.tasks.clone()),
                (block.incident, None, None, claimed.version + 1, block.tasks)
            );
            assert!(matches!(store.member_block_recovered(&claimed), Err(LedgerError::StaleBlock)));
        }
        let block = store.member_block(w1).unwrap().unwrap();
        store.member_rename(w1, "w1-renamed").unwrap();
        store.member_set_tier(w1, Tier::Complex).unwrap();
        assert_eq!(store.member_block(w1).unwrap().unwrap(), block);
        store.member_leave(w1, 30).unwrap();
        assert!(store.member_block(w1).unwrap().is_none());
    }

    /// A move of held work keeps where it came from, with the incident's evidence, whoever moved it,
    /// and blocks nobody it went to; a move not made is kept on the held work; a move of a member
    /// that is not blocked keeps nothing.
    #[test]
    fn a_move_of_held_work_keeps_where_it_came_from() {
        let (store, w1, task) = blocked_worker();
        let stay = work_for(&store, w1);
        store.member_block_record(w1, Some(task), &usage_refused(10, Some(70))).unwrap();
        store.member_block_record(w1, Some(stay), &usage_refused(11, Some(80))).unwrap();
        let run = |task, run_gen| StopRun {
            member_id: w1,
            task_id: Some(task),
            pane_id: format!("pane-{task}"),
            run_gen,
            host_open: store.host_open(),
        };
        let request = |task, run| HandoffRequest {
            task_id: task,
            from_member: w1,
            to_member: 2,
            why: "reassign",
            asked_by: Party::Person,
            run: HandoffRun::Begin(run),
            reservation: None,
        };
        // Not made: kept on the held work.
        let first = run(stay, 1);
        let stage = store.pending_handoff_stage(request(stay, &first), None, None, 20).unwrap();
        assert!(store.record_stop_proof(&first, 21).unwrap());
        store.pending_handoff_finish(stay, stage, HandoffOutcome::MoveNotCommitted, None, 22).unwrap();
        let held = store.member_block(w1).unwrap().unwrap();
        assert_eq!(held.tasks[1], BlockedTask { task_id: stay, interrupted_at_ms: 11, not_moved_to: Some(2) });
        // Made: where it came from is kept; it leaves the incident; the member it went to is free.
        let second = run(task, 2);
        let stage = store.pending_handoff_stage(request(task, &second), None, None, 30).unwrap();
        assert!(store.record_stop_proof(&second, 31).unwrap());
        store
            .atomic::<_, LedgerError>(|| {
                store.task_set_assignee(task, Some(2), 32)?;
                store.pending_handoff_finish(task, stage, HandoffOutcome::Moved, None, 32)
            })
            .unwrap();
        let kept = store.refusal_provenance_of_task(task).unwrap();
        assert_eq!(kept.len(), 1);
        let p = &kept[0];
        assert_eq!(
            (p.member_id, p.kind, p.at_ms, p.provider_reset_ms, p.resolution, p.to_member_id, p.by, p.resolved_at_ms),
            (w1, RefusalKind::Usage, 11, Some(80), Resolution::Moved, Some(2), Party::Person, Some(32))
        );
        let after = store.member_block(w1).unwrap().unwrap();
        assert_eq!((after.task_id, after.tasks.len()), (Some(stay), 1));
        assert!(store.member_block(2).unwrap().is_none());
        // The work moves on from its new member, not blocked: nothing is kept of that.
        let third = StopRun {
            member_id: 2,
            task_id: Some(task),
            pane_id: "pane-x".into(),
            run_gen: 3,
            host_open: store.host_open(),
        };
        let onward =
            HandoffRequest { from_member: 2, to_member: 1, run: HandoffRun::Begin(&third), ..request(task, &third) };
        let stage = store.pending_handoff_stage(onward, None, None, 40).unwrap();
        assert!(store.record_stop_proof(&third, 41).unwrap());
        store.pending_handoff_finish(task, stage, HandoffOutcome::Moved, None, 42).unwrap();
        assert_eq!(store.refusal_provenance_of_task(task).unwrap().len(), 1);
    }

    /// Claims race on one key and one wins: two clients of one host, and connections of it alike. A
    /// claim, a failure or a success of a host whose store another host has since opened is refused;
    /// a host's own open lets go of every earlier attempt, member still blocked, and keeps the
    /// schedules it wakes for; a stale wake after a reopen finds its key stale.
    #[test]
    fn retry_claims_race_once_and_are_fenced_by_the_host_generation() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let host = Arc::new(Ledger::open(&path).unwrap());
        let project = host.project_add("one", "One", "/one", 0).unwrap();
        let w1 = host.member_add(&member(project.id, "w1", MemberRole::Worker, "w1"), 0).unwrap().id;
        let task = work_for(&host, w1);
        let (block, _) = host.member_block_record(w1, Some(task), &usage_refused(10, Some(100))).unwrap();

        // Two clients of the one host, the person's Try again and the scheduled wake: one attempt.
        let v = host.member_retry_schedule(block.key(), RetryWhen::ProviderReset).unwrap();
        let key = RetryKey { version: v, ..block.key() };
        let barrier = Arc::new(Barrier::new(2));
        let clients: Vec<_> = [RetryTrigger::Manual, RetryTrigger::Scheduled]
            .into_iter()
            .map(|trigger| {
                let (host, barrier) = (host.clone(), barrier.clone());
                std::thread::spawn(move || {
                    barrier.wait();
                    host.member_retry_claim(key, trigger, 100)
                })
            })
            .collect();
        let (won, lost): (Vec<_>, Vec<_>) = clients.into_iter().map(|c| c.join().unwrap()).partition(Result::is_ok);
        assert_eq!((won.len(), lost.len()), (1, 1));
        assert!(matches!(lost[0], Err(LedgerError::StaleBlock)));
        let attempt = won.into_iter().next().unwrap().unwrap();
        host.member_retry_failed(&attempt, None).unwrap();

        // Eight connections of this host claim at once: one attempt.
        let current = host.member_block(w1).unwrap().unwrap().key();
        let barrier = Arc::new(Barrier::new(8));
        let claims: Vec<_> = (0..8)
            .map(|_| {
                let (path, barrier) = (path.clone(), barrier.clone());
                std::thread::spawn(move || {
                    let beside = Ledger::open_beside_its_host(&path).unwrap();
                    barrier.wait();
                    beside.member_retry_claim(current, RetryTrigger::Manual, 110)
                })
            })
            .collect();
        let (won, lost): (Vec<_>, Vec<_>) = claims.into_iter().map(|c| c.join().unwrap()).partition(Result::is_ok);
        let won: Vec<_> = won.into_iter().map(Result::unwrap).collect();
        assert_eq!(won.len(), 1);
        assert!(lost.iter().all(|claim| matches!(claim, Err(LedgerError::StaleBlock))), "{lost:?}");
        assert_eq!(host.member_block(w1).unwrap().unwrap().attempt, Some(won[0]));

        // Another host opens the store: this one's attempt is let go, and nothing of this one counts.
        let next = Ledger::open(&path).unwrap();
        assert!(matches!(host.member_block_recovered(&won[0]), Err(LedgerError::StaleBlock)));
        assert!(matches!(host.member_retry_failed(&won[0], None), Err(LedgerError::StaleBlock)));
        let held = next.member_block(w1).unwrap().unwrap();
        assert_eq!((held.attempt, held.scheduled, held.version), (None, None, won[0].version + 1));
        let fresh = next.member_retry_schedule(held.key(), RetryWhen::At(150)).unwrap();
        let fresh = RetryKey { version: fresh, ..held.key() };
        assert!(matches!(host.member_retry_claim(fresh, RetryTrigger::Manual, 160), Err(LedgerError::StaleBlock)));
        assert!(matches!(host.member_retry_cancel(fresh), Err(LedgerError::StaleBlock)));
        drop((host, next));

        // A host started again finds the schedule to wake for, of every project, the earliest first;
        // a wake from before its open is stale.
        let other = Ledger::open(&path).unwrap();
        let beta = other.project_add("two", "Two", "/two", 0).unwrap();
        let chief = other.member_add(&member(beta.id, "chief", MemberRole::Chief, "chief"), 0).unwrap().id;
        let (b2, _) = other.member_block_record(chief, None, &usage_refused(10, None)).unwrap();
        other.member_retry_schedule(b2.key(), RetryWhen::At(120)).unwrap();
        drop(other);
        let restarted = Ledger::open(&path).unwrap();
        let due: Vec<_> = restarted
            .member_retries_scheduled()
            .unwrap()
            .into_iter()
            .map(|b| (b.project_id, b.member_id, b.scheduled.unwrap().at_ms, b.tasks.len()))
            .collect();
        assert_eq!(due, [(beta.id, chief, 120, 0), (project.id, w1, 150, 1)]);
        assert!(matches!(
            restarted.member_retry_claim(key, RetryTrigger::Scheduled, 200),
            Err(LedgerError::StaleBlock)
        ));
        let current = restarted.member_block(w1).unwrap().unwrap().key();
        assert_eq!(restarted.member_retry_claim(current, RetryTrigger::Scheduled, 150).unwrap().task_id, Some(task));
    }

    /// A project's blocks are its own: read by project, gone with it, and an incident's number is
    /// never another's, so a key from a removed project never matches a block of a later one.
    #[test]
    fn blocks_are_each_projects_own_and_an_incident_is_never_used_again() {
        let store = Ledger::in_memory().unwrap();
        let alpha = store.project_add("alpha", "Alpha", "/shared", 0).unwrap();
        let beta = store.project_add("beta", "Beta", "/shared", 0).unwrap();
        let b1 = store.member_add(&member(beta.id, "w1", MemberRole::Worker, "b-w1"), 0).unwrap().id;
        let a1 = store.member_add(&member(alpha.id, "w1", MemberRole::Worker, "a-w1"), 0).unwrap().id;
        let (in_alpha, _) = store.member_block_record(a1, None, &usage_refused(1, None)).unwrap();
        store.member_block_record(b1, None, &usage_refused(2, None)).unwrap();
        let ids = |project| {
            store.member_blocks_in_project(project).unwrap().into_iter().map(|b| b.member_id).collect::<Vec<_>>()
        };
        assert_eq!((ids(alpha.id), ids(beta.id)), (vec![a1], vec![b1]));
        store.project_remove(alpha.id).unwrap();
        assert!(store.member_block(a1).unwrap().is_none());
        assert_eq!(ids(beta.id), [b1]);
        // A project made again takes the removed member's number; the incident is a new one.
        let again = store.project_add("alpha", "Alpha", "/shared", 1).unwrap();
        let reused = store.member_add(&member(again.id, "w1", MemberRole::Worker, "a-w1"), 1).unwrap().id;
        assert_eq!(reused, a1);
        let (later, _) = store.member_block_record(reused, None, &usage_refused(3, None)).unwrap();
        assert!(later.incident > in_alpha.incident);
        assert!(matches!(
            store.member_retry_claim(RetryKey { member_id: reused, ..in_alpha.key() }, RetryTrigger::Manual, 4),
            Err(LedgerError::StaleBlock)
        ));
    }

    /// A block, the work it holds and its retry are written within the caller's change: when it
    /// fails, none of it is.
    #[test]
    fn a_block_and_its_retry_roll_back_with_the_change_they_are_in() {
        let (store, w1, task) = blocked_worker();
        let undone: Result<(), LedgerError> = store.atomic(|| {
            store.member_block_record(w1, Some(task), &usage_refused(10, None))?;
            Err(LedgerError::Unknown("undone".to_owned()))
        });
        assert!(undone.is_err());
        assert!(store.member_block(w1).unwrap().is_none());
        let (block, _) = store.member_block_record(w1, Some(task), &usage_refused(10, None)).unwrap();
        let v = store.member_retry_schedule(block.key(), RetryWhen::At(5)).unwrap();
        let before = store.member_block(w1).unwrap().unwrap();
        let undone: Result<(), LedgerError> = store.atomic(|| {
            store.member_retry_claim(RetryKey { version: v, ..block.key() }, RetryTrigger::Scheduled, 5)?;
            Err(LedgerError::StopUnconfirmed)
        });
        assert!(matches!(undone, Err(LedgerError::StopUnconfirmed)));
        assert_eq!(store.member_block(w1).unwrap().unwrap(), before);
        let undone: Result<(), LedgerError> = store.atomic(|| {
            store.task_set_assignee(task, Some(2), 6)?;
            Err(LedgerError::StaleHandoff)
        });
        assert!(undone.is_err());
        assert_eq!(store.member_block(w1).unwrap().unwrap(), before);
    }

    /// A host whose store another host has since opened changes no block: it cannot record one again
    /// after the next host's recovery, refresh one, mark it told, schedule, cancel or claim its retry,
    /// nor end the next host's attempt it reads, and the store is as the next host left it. Every
    /// connection of the current host works as one.
    #[test]
    fn a_host_whose_store_another_opened_changes_no_block() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let old = Ledger::open(&path).unwrap();
        let project = old.project_add("one", "One", "/one", 0).unwrap();
        let w1 = old.member_add(&member(project.id, "w1", MemberRole::Worker, "w1"), 0).unwrap().id;
        let task = work_for(&old, w1);
        old.member_block_record(w1, Some(task), &usage_refused(10, Some(100))).unwrap();

        // The next host opens, tries again and recovers.
        let next = Ledger::open(&path).unwrap();
        let block = next.member_block(w1).unwrap().unwrap();
        let attempt = next.member_retry_claim(block.key(), RetryTrigger::Manual, 20).unwrap();
        next.member_block_recovered(&attempt).unwrap();
        let recovered = rows_of(&next.conn());
        assert!(matches!(
            old.member_block_record(w1, Some(task), &usage_refused(30, None)),
            Err(LedgerError::StaleBlock)
        ));
        assert!(matches!(old.member_block_record(w1, None, &usage_refused(30, None)), Err(LedgerError::StaleBlock)));
        assert_eq!(rows_of(&next.conn()), recovered);
        assert!(next.member_block(w1).unwrap().is_none());

        // Blocked again by the next host, an attempt of its under way: the old host reads all of it
        // and changes none of it.
        let (block, _) = next.member_block_record(w1, Some(task), &usage_refused(40, Some(200))).unwrap();
        let attempt = next.member_retry_claim(block.key(), RetryTrigger::Manual, 41).unwrap();
        let seen = old.member_block(w1).unwrap().unwrap();
        assert_eq!(seen.attempt, Some(attempt));
        let current = rows_of(&next.conn());
        let newer =
            BlockEvidence { kind: RefusalKind::Credit, heading: "Out of credit", at_ms: 50, provider_reset_ms: None };
        assert!(matches!(old.member_block_record(w1, Some(task), &newer), Err(LedgerError::StaleBlock)));
        assert!(matches!(old.member_block_mark_told(w1, seen.incident), Err(LedgerError::StaleBlock)));
        assert!(matches!(old.member_block_recovered(&attempt), Err(LedgerError::StaleBlock)));
        assert!(matches!(old.member_retry_failed(&attempt, Some(&newer)), Err(LedgerError::StaleBlock)));
        assert!(matches!(old.member_retry_schedule(seen.key(), RetryWhen::At(60)), Err(LedgerError::StaleBlock)));
        assert!(matches!(old.member_retry_cancel(seen.key()), Err(LedgerError::StaleBlock)));
        assert!(matches!(old.member_retry_claim(seen.key(), RetryTrigger::Manual, 60), Err(LedgerError::StaleBlock)));
        assert_eq!(rows_of(&next.conn()), current);

        // A connection beside the next host is of its generation: it records, tells and ends as it.
        let beside = Ledger::open_beside_its_host(&path).unwrap();
        beside.member_block_record(w1, Some(task), &newer).unwrap();
        assert!(beside.member_block_mark_told(w1, seen.incident).unwrap());
        beside.member_retry_failed(&attempt, None).unwrap();
        let held = next.member_block(w1).unwrap().unwrap();
        assert_eq!((held.kind, held.at_ms, held.told, held.attempt), (RefusalKind::Credit, 50, true, None));
    }

    /// Refusals written in any order make one incident: its latest evidence, its earliest start, each
    /// task as of its earliest refusal, and its retry for the earliest held work (then the lowest task
    /// id). A change of that work withdraws its schedule and stales every key; a refusal that leaves
    /// it as it was leaves the schedule and the key as they were.
    #[test]
    fn refusals_in_any_order_keep_the_earliest_work_and_the_latest_evidence() {
        let at = |at_ms, provider_reset_ms| BlockEvidence {
            kind: RefusalKind::Usage,
            heading: if at_ms >= 20 { "later" } else { "earlier" },
            at_ms,
            provider_reset_ms,
        };
        let (store, w1, first) = blocked_worker();
        let second = work_for(&store, w1);
        store.member_block_record(w1, Some(second), &at(20, Some(250))).unwrap();
        let (block, _) = store.member_block_record(w1, Some(first), &at(10, Some(150))).unwrap();
        assert_eq!(
            block.tasks.iter().map(|t| (t.task_id, t.interrupted_at_ms)).collect::<Vec<_>>(),
            [(first, 10), (second, 20)]
        );
        assert_eq!(
            (block.task_id, block.blocked_at_ms, block.at_ms, block.provider_reset_ms, block.heading.as_str()),
            (Some(first), 10, 20, Some(250), "later")
        );
        // At one time, the lower task id first, whichever came first.
        let (store, w1, first) = blocked_worker();
        let second = work_for(&store, w1);
        store.member_block_record(w1, Some(second), &at(10, None)).unwrap();
        let (block, _) = store.member_block_record(w1, Some(first), &at(10, None)).unwrap();
        assert_eq!(block.task_id, Some(first));

        // A schedule for the earliest work stands while a later refusal leaves that work the retry's.
        let v = store.member_retry_schedule(block.key(), RetryWhen::At(500)).unwrap();
        let third = work_for(&store, w1);
        let (later, _) = store.member_block_record(w1, Some(third), &at(30, None)).unwrap();
        assert_eq!((later.task_id, later.version, later.scheduled.map(|s| s.at_ms)), (Some(first), v, Some(500)));
        // A task found refused earlier than it was held moves before the rest, and takes the retry.
        let (earlier, _) = store.member_block_record(w1, Some(third), &at(5, None)).unwrap();
        assert_eq!(earlier.tasks.iter().map(|t| (t.task_id, t.interrupted_at_ms)).collect::<Vec<_>>()[0], (third, 5));
        assert_eq!(
            (earlier.task_id, earlier.scheduled, earlier.version, earlier.blocked_at_ms),
            (Some(third), None, v + 1, 5)
        );
        assert!(matches!(
            store.member_retry_claim(RetryKey { version: v, ..block.key() }, RetryTrigger::Scheduled, 500),
            Err(LedgerError::StaleBlock)
        ));
    }

    /// Earlier work back in hand takes the retry again, its schedule for the later work withdrawn; an
    /// attempt under way on the later work stays on it, and its end is still the one that counts.
    #[test]
    fn earlier_work_back_in_hand_takes_the_retry_and_leaves_an_attempt_where_it_was() {
        let (store, w1, first) = blocked_worker();
        let second = work_for(&store, w1);
        store.member_block_record(w1, Some(first), &usage_refused(10, None)).unwrap();
        store.member_block_record(w1, Some(second), &usage_refused(20, None)).unwrap();
        store.task_set_state(first, TaskState::Done, 21).unwrap();
        let moved_on = store.member_block(w1).unwrap().unwrap();
        assert_eq!(moved_on.task_id, Some(second));
        let v = store.member_retry_schedule(moved_on.key(), RetryWhen::At(100)).unwrap();
        store.task_set_state(first, TaskState::Working, 22).unwrap();
        let back = store.member_block(w1).unwrap().unwrap();
        assert_eq!((back.task_id, back.scheduled, back.version), (Some(first), None, v + 1));
        assert!(matches!(
            store.member_retry_claim(RetryKey { version: v, ..back.key() }, RetryTrigger::Scheduled, 100),
            Err(LedgerError::StaleBlock)
        ));

        // An attempt on the later work, under way when the earlier comes back: not rebound.
        store.task_set_state(first, TaskState::Done, 23).unwrap();
        let on_second = store.member_block(w1).unwrap().unwrap();
        let attempt = store.member_retry_claim(on_second.key(), RetryTrigger::Manual, 24).unwrap();
        assert_eq!(attempt.task_id, Some(second));
        store.task_set_state(first, TaskState::Working, 25).unwrap();
        let after = store.member_block(w1).unwrap().unwrap();
        assert_eq!((after.task_id, after.attempt), (Some(first), Some(attempt)));
        store.member_block_recovered(&attempt).unwrap();
    }

    /// A member that takes tasks and holds no work to try again on has no retry to schedule: a
    /// deadline is never carried onto work it holds later, across a restart too. A standing seat's
    /// own run is scheduled as ever, and its wake comes back after a restart.
    #[test]
    fn no_retry_is_scheduled_for_a_worker_without_work_to_try_again_on() {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let store = Ledger::open(&path).unwrap();
        let project = store.project_add("one", "One", "/one", 0).unwrap();
        let w1 = store.member_add(&member(project.id, "w1", MemberRole::Worker, "w1"), 0).unwrap().id;
        let chief = store.member_add(&member(project.id, "chief", MemberRole::Chief, "chief"), 0).unwrap().id;
        let (unbound, _) = store.member_block_record(w1, None, &usage_refused(10, Some(60))).unwrap();
        for when in [RetryWhen::At(60), RetryWhen::ProviderReset] {
            assert!(matches!(store.member_retry_schedule(unbound.key(), when), Err(LedgerError::NoRetryTarget)));
        }
        assert_eq!(store.member_block(w1).unwrap().unwrap(), unbound);
        let (seat, _) = store.member_block_record(chief, None, &usage_refused(10, Some(70))).unwrap();
        store.member_retry_schedule(seat.key(), RetryWhen::ProviderReset).unwrap();

        // Work held later has no deadline; nor has work held after its retry's work left.
        let task = work_for(&store, w1);
        let (held, _) = store.member_block_record(w1, Some(task), &usage_refused(20, Some(60))).unwrap();
        assert_eq!((held.task_id, held.scheduled), (Some(task), None));
        store.member_retry_schedule(held.key(), RetryWhen::At(60)).unwrap();
        store.task_set_assignee(task, None, 21).unwrap();
        let later = work_for(&store, w1);
        let (rebound, _) = store.member_block_record(w1, Some(later), &usage_refused(22, Some(60))).unwrap();
        assert_eq!((rebound.task_id, rebound.scheduled), (Some(later), None));
        drop(store);

        let restarted = Ledger::open(&path).unwrap();
        let due: Vec<_> = restarted.member_retries_scheduled().unwrap().into_iter().map(|b| b.member_id).collect();
        assert_eq!(due, [chief]);
        let worker = restarted.member_block(w1).unwrap().unwrap();
        assert!(matches!(
            restarted.member_retry_claim(worker.key(), RetryTrigger::Scheduled, 60),
            Err(LedgerError::StaleBlock)
        ));
        let seat = restarted.member_block(chief).unwrap().unwrap();
        assert_eq!(restarted.member_retry_claim(seat.key(), RetryTrigger::Scheduled, 70).unwrap().task_id, None);
    }

    #[test]
    fn disabling_recovery_cancels_only_automatic_deadlines_and_rejects_stale_claims() {
        let (l, id, task) = blocked_worker();
        let member = l.member(id).unwrap().unwrap();
        let refusal = usage_refused(10, Some(500));
        assert!(l.member_refused(&member, Some(task), &refusal, 10).unwrap());
        let initial = l.member_block(id).unwrap().unwrap();
        assert_eq!(initial.scheduled.unwrap().source, RetrySource::Automatic);
        let old = initial.key();
        l.project_auto_quota_recovery(1, false).unwrap();
        assert!(l.member_retry_claim(old, RetryTrigger::Scheduled, 501).is_err());
        l.project_auto_quota_recovery(1, true).unwrap();
        // A replay after re-enabling recovery must not resurrect the cancelled deadline.
        l.member_refused(&member, Some(task), &refusal, 11).unwrap();
        let current = l.member_block(id).unwrap().unwrap();
        assert!(current.scheduled.is_none());
        l.member_retry_schedule(current.key(), RetryWhen::ProviderReset).unwrap();
        l.project_auto_quota_recovery(1, false).unwrap();
        assert_eq!(l.member_block(id).unwrap().unwrap().scheduled.unwrap().source, RetrySource::Provider);
    }
}

/// A Counsel of the project's, and a round it answered that takes up an earlier one.
fn a_consensus_round(store: &Ledger, project_id: i64, pass: &str) -> (ConsensusRound, Member) {
    let counsel = store.member_add(&member(project_id, "c1", MemberRole::Counsel, pass), 1).unwrap();
    let first = store.consensus_round_add(&new_round(project_id, ConsensusRoundState::Closed), 1).unwrap();
    let new =
        NewConsensusRound { parent_round_id: Some(first.id), ..new_round(project_id, ConsensusRoundState::Active) };
    let round = store.consensus_round_add(&new, 2).unwrap();
    store.consensus_participant_set(&asked(round.id, counsel.id), 2).unwrap();
    store.consensus_entry_add(round.id, counsel.id, 1, ConsensusEntryKind::Position, "SQLite.", 3).unwrap();
    (round, counsel)
}

fn new_round<'a>(project_id: i64, state: ConsensusRoundState) -> NewConsensusRound<'a> {
    NewConsensusRound {
        project_id,
        title: "Store",
        question: "SQLite or files?",
        context: "",
        state,
        parent_round_id: None,
        origin: ConsensusOrigin::Manual,
    }
}

/// A routine that asks `counsel`, and a run of it under way.
fn a_routine_run(store: &Ledger, project_id: i64, counsel: i64) -> (Routine, RoutineRun) {
    let routine = store.routine_add(project_id, &a_routine(&[counsel]), Some(100), 5).unwrap();
    let new =
        NewConsensusRound { origin: ConsensusOrigin::Routine, ..new_round(project_id, ConsensusRoundState::Active) };
    let round = store.consensus_round_add(&new, 100).unwrap();
    store.consensus_participant_set(&asked(round.id, counsel), 100).unwrap();
    (routine.clone(), store.routine_run_add(&a_run(routine.id, Some(100), Some(round.id)), 100).unwrap())
}

fn a_routine(members: &[i64]) -> RoutineSettings {
    RoutineSettings {
        name: "Morning".to_owned(),
        prompt: "What changed?".to_owned(),
        members: members.to_vec(),
        coordinated: false,
        schedule: RoutineSchedule {
            days: vec![RoutineWeekday::Monday, RoutineWeekday::Sunday],
            times: vec!["08:00".to_owned(), "17:30".to_owned()],
            timezone: "Europe/Bucharest".to_owned(),
        },
        timeout_minutes: 45,
        enabled: true,
    }
}

/// A run under way where it has a round, else one that was missed.
fn a_run(routine_id: i64, slot_at_ms: Option<u64>, round_id: Option<i64>) -> NewRoutineRun<'static> {
    NewRoutineRun {
        routine_id,
        slot_at_ms,
        state: if round_id.is_some() { RoutineRunState::Running } else { RoutineRunState::Missed },
        coordinated: false,
        round_id,
        deadline_at_ms: round_id.map(|_| 200),
        note: None,
    }
}

/// A participant that owes a reply to what it was just asked.
fn asked(round_id: i64, member_id: i64) -> ConsensusParticipant {
    ConsensusParticipant {
        round_id,
        member_id,
        role: ConsensusParticipantRole::Targeted,
        status: ConsensusParticipantStatus::Pending,
        seen_version: 0,
        asked_kind: Some(ConsensusEntryKind::Position),
        asked_prompt: None,
        asked_message_id: Some(1),
        prompt_read: false,
        nudged: false,
        skip_told: false,
    }
}

#[test]
fn only_a_counsel_has_a_consensus_mark_and_a_project_has_one_coordinator() {
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("one", "One", "/one", 1).unwrap().id;
    let other = store.project_add("two", "Two", "/two", 1).unwrap().id;
    let add = |project, name, role, pass| store.member_add(&member(project, name, role, pass), 1).unwrap();
    let (co, c1) = (add(project, "co", MemberRole::Counsel, "p-1"), add(project, "c1", MemberRole::Counsel, "p-2"));
    let chief = add(project, "chief", MemberRole::Chief, "p-3");
    let worker = add(project, "w1", MemberRole::Worker, "p-4");
    let marks = |id| {
        let member = store.member(id).unwrap().unwrap();
        (member.is_consensus_coordinator, member.in_consensus)
    };
    let refused = |id, coordinator, in_consensus| {
        let before = marks(id);
        let why = store.member_set_consensus(id, coordinator, in_consensus).unwrap_err();
        assert!(matches!(why, LedgerError::ConsensusMember(_)), "{why:?}");
        assert_eq!(marks(id), before);
        why.to_string()
    };
    assert_eq!(marks(co.id), (false, false));
    for id in [chief.id, worker.id] {
        assert!(refused(id, true, false).contains("only a Counsel"));
        assert!(refused(id, false, true).contains("only a Counsel"));
        store.member_set_consensus(id, false, false).unwrap();
    }
    assert!(refused(co.id, true, true).contains("takes no part"));

    store.member_set_consensus(co.id, true, false).unwrap();
    store.member_set_consensus(co.id, true, false).unwrap();
    store.member_set_consensus(c1.id, false, true).unwrap();
    assert_eq!((marks(co.id), marks(c1.id)), ((true, false), (false, true)));
    assert!(refused(c1.id, true, false).contains("already has a Consensus Coordinator"));
    // The store itself holds a project to one, whoever writes the mark.
    let by_hand =
        |id: i64| store.exec("UPDATE members SET is_consensus_coordinator = 1, in_consensus = 0 WHERE id = ?1", [id]);
    assert!(by_hand(c1.id).is_err());
    // Nor does it take a mark that is no Counsel's, or both, or neither yes nor no.
    for wrong in ["in_consensus = 2", "is_consensus_coordinator = 2", "role = 'worker'"] {
        assert!(store.exec(&format!("UPDATE members SET {wrong} WHERE id = ?1"), [c1.id]).is_err(), "{wrong}");
    }
    assert!(store.exec("UPDATE members SET in_consensus = 1 WHERE id = ?1", [co.id]).is_err());
    assert!(by_hand(add(other, "chief", MemberRole::Chief, "p-7").id).is_err());
    assert!(store.exec("UPDATE members SET in_consensus = 1 WHERE id = ?1", [worker.id]).is_err());
    // Another project has its own.
    let theirs = add(other, "co", MemberRole::Counsel, "p-5");
    store.member_set_consensus(theirs.id, true, false).unwrap();

    // One that left holds the place no more, and comes back with neither mark.
    store.member_leave(co.id, 5).unwrap();
    assert!(store.member_set_consensus(co.id, true, false).is_err());
    store.member_set_consensus(c1.id, true, false).unwrap();
    assert_eq!(add(project, "co", MemberRole::Counsel, "p-6").id, co.id);
    assert_eq!((marks(co.id), marks(c1.id)), ((false, false), (true, false)));
}

#[test]
fn a_routine_keeps_what_it_is_set_to_and_whom_it_asks() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    let [project, other] = ["one", "two"].map(|slug| store.project_add(slug, slug, "/one", 1).unwrap().id);
    let counsels =
        ["c1", "c2"].map(|name| store.member_add(&member(project, name, MemberRole::Counsel, name), 1).unwrap().id);
    let mut routine = store.routine_add(project, &a_routine(&[counsels[1], counsels[0]]), Some(100), 5).unwrap();
    assert_eq!(routine.settings, a_routine(&counsels), "whom it asks reads back in the team's order");
    assert_eq!((routine.next_run_at_ms, &routine.paused_reason), (Some(100), &None));

    routine.settings = RoutineSettings {
        name: "Evening".to_owned(),
        coordinated: true,
        schedule: RoutineSchedule { days: RoutineWeekday::ALL.to_vec(), ..routine.settings.schedule },
        enabled: false,
        ..a_routine(&counsels[..1])
    };
    routine.paused_reason = Some("@c2 was stopped".to_owned());
    routine.next_run_at_ms = None;
    store.routine_update(&routine, 6).unwrap();
    drop(store);
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.routines(project).unwrap(), [routine.clone()]);
    assert!(store.routines(other).unwrap().is_empty());
    // The store holds one that is on to no reason for being off, and asks nobody twice.
    assert!(store.exec("UPDATE project_routines SET enabled = 1", []).is_err());
    assert!(store.routine_add(project, &a_routine(&[counsels[0], counsels[0]]), None, 7).is_err());
    assert_eq!(store.routines(project).unwrap().len(), 1, "a routine is written down whole or not at all");
    store.routine_remove(routine.id).unwrap();
    assert_eq!(store.routine(routine.id).unwrap(), None);
}

/// One with no schedule reads back so. It is never on, has no next run, and is nothing half a schedule.
#[test]
fn a_routine_on_demand_has_nothing_of_a_schedule() {
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("p", "P", "/p", 1).unwrap().id;
    let counsel = store.member_add(&member(project, "c1", MemberRole::Counsel, "p-1"), 2).unwrap().id;
    let settings = RoutineSettings { schedule: RoutineSchedule::on_demand(), enabled: false, ..a_routine(&[counsel]) };
    let mut routine = store.routine_add(project, &settings, None, 5).unwrap();
    assert_eq!((&routine.settings, routine.next_run_at_ms), (&settings, None));
    assert!(store.routines_scheduled().unwrap().is_empty());

    let only = |times: &[&str], timezone: &str| RoutineSchedule {
        times: times.iter().map(|&time| time.to_owned()).collect(),
        timezone: timezone.to_owned(),
        ..RoutineSchedule::on_demand()
    };
    for refused in [
        RoutineSettings { enabled: true, ..settings.clone() },
        RoutineSettings { schedule: only(&["08:00"], ""), ..settings.clone() },
        RoutineSettings { schedule: only(&[], "UTC"), ..settings.clone() },
    ] {
        assert!(store.routine_add(project, &refused, None, 6).is_err(), "{refused:?}");
    }
    assert!(store.routine_add(project, &settings, Some(100), 6).is_err());

    // It takes a schedule, and gives it up again.
    for settings in [a_routine(&[counsel]), settings] {
        routine.next_run_at_ms = settings.enabled.then_some(100);
        routine.settings = settings;
        store.routine_update(&routine, 7).unwrap();
        assert_eq!(store.routine(routine.id).unwrap(), Some(routine.clone()));
    }
}

#[test]
fn a_time_of_a_routine_has_one_run_and_one_by_hand_has_none() {
    use RoutineRunState::{Done, NoReply};

    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("one", "One", "/one", 1).unwrap().id;
    let counsel = store.member_add(&member(project, "c1", MemberRole::Counsel, "p-1"), 1).unwrap().id;
    let (routine, mut run) = a_routine_run(&store, project, counsel);
    assert_eq!((run.state, run.round, run.asked, run.answered), (RoutineRunState::Running, Some(1), 1, 0));
    let round = run.round_id.unwrap();
    assert_eq!(store.routine_run_of_round(round).unwrap(), Some(run.clone()));
    assert!(store.routine_run_add(&a_run(routine.id, Some(100), None), 101).is_err(), "one run to a time");
    for _ in 0..2 {
        store.routine_run_add(&a_run(routine.id, None, None), 101).unwrap();
    }

    // What came in time counts, once for each Counsel; what came after the end does not.
    for at in [110, 111, 130] {
        store.consensus_entry_add(round, counsel, 1, ConsensusEntryKind::Position, "Fine.", at).unwrap();
    }
    assert_eq!(store.routine_run_of_round(round).unwrap().unwrap().answered, 1);
    (run.state, run.ended_at_ms, run.note) = (NoReply, Some(105), Some("It timed out.".to_owned()));
    store.routine_run_update(&run).unwrap();
    assert_eq!(store.routine_run_of_round(round).unwrap(), Some(run.clone()));
    assert!(store.routine_runs_open().unwrap().is_empty());
    // One that ended is under way no more, nor the other way round.
    run.ended_at_ms = None;
    assert!(store.routine_run_update(&RoutineRun { state: Done, ..run }).is_err());

    let ids = |before, limit| -> Vec<i64> {
        store.routine_runs(routine.id, before, limit).unwrap().iter().map(|run| run.id).collect()
    };
    let all = ids(None, 10);
    assert_eq!(all.len(), 3);
    assert_eq!((ids(None, 2), ids(Some(all[1]), 2)), (all[..2].to_vec(), all[2..].to_vec()));
    // Its rounds outlive it.
    store.routine_remove(routine.id).unwrap();
    assert!(store.routine_runs(routine.id, None, 10).unwrap().is_empty());
    assert!(store.consensus_round(round).unwrap().is_some());
}

#[test]
fn routines_that_are_on_wait_in_line_while_their_project_is_open() {
    let store = Ledger::in_memory().unwrap();
    let [open, closed, archived] =
        ["open", "closed", "archived"].map(|slug| store.project_add(slug, slug, "/one", 1).unwrap().id);
    let add = |project: i64, enabled, next| {
        let pass = format!("p-{project}-{next:?}");
        let c = store.member_add(&NewMember { name: &pass, ..member(project, "", MemberRole::Counsel, &pass) }, 1);
        let settings = RoutineSettings { enabled, ..a_routine(&[c.unwrap().id]) };
        store.routine_add(project, &settings, next, 5).unwrap().id
    };
    let (late, soon, _off) = (add(open, true, Some(300)), add(open, true, Some(200)), add(open, false, None));
    let of_closed = add(closed, true, Some(100));
    add(archived, true, Some(100));
    let scheduled = || store.routines_scheduled().unwrap().iter().map(|routine| routine.id).collect::<Vec<_>>();
    assert_eq!(scheduled().len(), 4);
    store.project_set_closed_at(closed, Some(6)).unwrap();
    store.project_set_archived(archived, Some(6)).unwrap();
    assert_eq!(store.project(closed).unwrap().unwrap().closed_at_ms, Some(6));
    assert_eq!(scheduled(), [soon, late]);
    store.project_set_closed_at(closed, None).unwrap();
    assert_eq!(scheduled(), [of_closed, soon, late]);
}

#[test]
fn a_routine_asks_for_a_look_when_the_board_turned_it_off_or_its_last_run_brought_nothing() {
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("one", "One", "/one", 1).unwrap().id;
    let counsel = store.member_add(&member(project, "c1", MemberRole::Counsel, "p-1"), 1).unwrap().id;
    let mut routine = store.routine_add(project, &a_routine(&[counsel]), Some(100), 5).unwrap();
    assert_eq!(store.routines_attention(project).unwrap(), 0);
    for (state, looks) in [
        (RoutineRunState::NoReply, 1),
        (RoutineRunState::Done, 0),
        (RoutineRunState::Skipped, 1),
        (RoutineRunState::Missed, 0),
        (RoutineRunState::Partial, 0),
        (RoutineRunState::Cancelled, 0),
    ] {
        store.routine_run_add(&NewRoutineRun { state, ..a_run(routine.id, None, None) }, 101).unwrap();
        assert_eq!(store.routines_attention(project).unwrap(), looks, "{state:?}");
    }
    routine.settings.enabled = false;
    store.routine_update(&routine, 6).unwrap();
    assert_eq!(store.routines_attention(project).unwrap(), 0, "the person turned it off");
    routine.paused_reason = Some("No Counsel is left".to_owned());
    store.routine_update(&routine, 6).unwrap();
    assert_eq!(store.routines_attention(project).unwrap(), 1);
}

/// What is written down while a run is under way does not take its place, nor once it ended after that.
#[test]
fn the_last_run_is_the_one_under_way_else_the_one_that_ended_last() {
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("one", "One", "/one", 1).unwrap().id;
    let counsel = store.member_add(&member(project, "c1", MemberRole::Counsel, "p-1"), 1).unwrap().id;
    let (routine, mut run) = a_routine_run(&store, project, counsel);
    let last = || store.routine_last_run(routine.id).unwrap().unwrap();
    let missed = |at| store.routine_run_add(&a_run(routine.id, Some(at), None), at).unwrap();
    missed(110);
    assert_eq!((last(), store.routines_attention(project).unwrap()), (run.clone(), 0));
    (run.state, run.ended_at_ms) = (RoutineRunState::NoReply, Some(120));
    store.routine_run_update(&run).unwrap();
    assert_eq!((last(), store.routines_attention(project).unwrap()), (run, 1));
    // Of two that ended at once, the one written down last.
    missed(119);
    let after = missed(120);
    assert_eq!((last(), store.routines_attention(project).unwrap()), (after, 0));
    let never = store.routine_add(project, &a_routine(&[counsel]), None, 130).unwrap();
    assert_eq!(store.routine_last_run(never.id).unwrap(), None);
}

/// One of each origin at a time, and only the Coordinator's own are listed, counted and found.
#[test]
fn a_routines_round_is_active_beside_the_coordinators_and_in_no_list() {
    use ConsensusOrigin::{Manual, Routine};
    use ConsensusRoundState::Active;

    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("one", "One", "/one", 1).unwrap().id;
    let of = |origin| NewConsensusRound { origin, ..new_round(project, Active) };
    let [routine, manual] = [Routine, Manual].map(|origin| store.consensus_round_add(&of(origin), 10).unwrap());
    assert_eq!((routine.number, manual.number), (1, 2), "they share their numbers");
    for origin in [Manual, Routine] {
        assert!(matches!(store.consensus_round_add(&of(origin), 11), Err(LedgerError::ConsensusRoundActive)));
    }
    assert_eq!(store.consensus_round_active_of(project, Manual).unwrap(), Some(manual.clone()));
    assert_eq!(store.consensus_round_active_of(project, Routine).unwrap(), Some(routine.clone()));
    assert_eq!(store.consensus_rounds_active(project).unwrap(), [routine.clone(), manual.clone()]);

    let only = std::slice::from_ref(&manual);
    assert_eq!(store.consensus_rounds(project).unwrap(), only);
    assert_eq!(store.consensus_rounds_recent(project, 10).unwrap(), only);
    assert_eq!(store.consensus_rounds_count(project).unwrap(), 1);
    for query in [None, Some("store"), Some("1")] {
        let (found, total, _) =
            store.consensus_rounds_search(project, ConsensusReader::Person, query, None, None).unwrap();
        let numbers: Vec<u32> = found.iter().map(|round| round.number).collect();
        assert_eq!((numbers, total), if query == Some("1") { (vec![], 0) } else { (vec![2], 1) }, "{query:?}");
    }
    assert_eq!(store.consensus_round_numbered(project, 1).unwrap(), Some(routine));
}

#[test]
fn a_project_has_one_active_round_and_numbers_each_in_turn() {
    use ConsensusRoundState::{Active, Closed, Noted, Superseded};

    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    let project = store.project_add("one", "One", "/one", 1).unwrap().id;
    let other = store.project_add("two", "Two", "/two", 1).unwrap().id;
    let mut a = store.consensus_round_add(&new_round(project, Active), 10).unwrap();
    assert_eq!((a.number, a.version, a.followup_count, a.state), (1, 1, 0, Active));
    assert_eq!((a.opened_at_ms, &a.synthesis, a.closed_at_ms, a.created_at_ms), (None, &None, None, 10));

    // Another topic is noted beside it, and cannot be active while it is.
    let mut b = store.consensus_round_add(&new_round(project, Noted), 11).unwrap();
    assert_eq!((b.number, b.state), (2, Noted));
    let second = store.consensus_round_add(&new_round(project, Active), 12).unwrap_err();
    assert!(matches!(second, LedgerError::ConsensusRoundActive), "{second:?}");
    b.state = Active;
    assert!(matches!(store.consensus_round_update(&b, 12), Err(LedgerError::ConsensusRoundActive)));
    assert_eq!(store.consensus_round_active_of(project, ConsensusOrigin::Manual).unwrap(), Some(a.clone()));
    // Each project has its own numbers and its own active round.
    assert_eq!(store.consensus_round_add(&new_round(other, Active), 12).unwrap().number, 1);

    // Leaving one for the other is one change.
    a.state = Superseded;
    a.closed_at_ms = Some(20);
    b.parent_round_id = Some(a.id);
    store
        .atomic(|| {
            store.consensus_round_update(&a, 20)?;
            store.consensus_round_update(&b, 20)
        })
        .unwrap();
    // An amendment, the opening and the close are kept over a restart.
    b = ConsensusRound {
        context: "It is one file.".to_owned(),
        version: 2,
        followup_count: 1,
        opened_at_ms: Some(30),
        last_delivered_entry_id: 7,
        synthesis: Some("SQLite, 3 of 3.".to_owned()),
        state: Closed,
        closed_at_ms: Some(31),
        ..b
    };
    store.consensus_round_update(&b, 31).unwrap();
    drop(store);
    let store = Ledger::open(&path).unwrap();
    let (a, b) = (ConsensusRound { updated_at_ms: 20, ..a }, ConsensusRound { updated_at_ms: 31, ..b });
    assert_eq!(store.consensus_rounds(project).unwrap(), [a, b.clone()]);
    assert_eq!(store.consensus_round_numbered(project, 2).unwrap(), Some(b));
    assert_eq!(store.consensus_round_numbered(project, 3).unwrap(), None);
    assert_eq!(store.consensus_round_active_of(project, ConsensusOrigin::Manual).unwrap(), None);
    assert_eq!(store.consensus_round_add(&new_round(project, Active), 40).unwrap().number, 3);
    assert!(store.exec("UPDATE consensus_rounds SET state = 'open'", []).is_err());
}

#[test]
fn a_round_keeps_who_took_part_as_it_started_and_what_they_wrote() {
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("one", "One", "/one", 1).unwrap().id;
    let (round, c1) = a_consensus_round(&store, project, "p-1");
    let c2 = store.member_add(&member(project, "c2", MemberRole::Counsel, "p-2"), 1).unwrap();
    let watches = ConsensusParticipant {
        role: ConsensusParticipantRole::Observer,
        status: ConsensusParticipantStatus::Observer,
        asked_kind: None,
        asked_message_id: None,
        ..asked(round.id, c2.id)
    };
    store.consensus_participant_set(&watches, 3).unwrap();
    let answered = ConsensusParticipant {
        status: ConsensusParticipantStatus::Answered,
        seen_version: 1,
        asked_kind: Some(ConsensusEntryKind::Verification),
        asked_prompt: Some("Files lock.".to_owned()),
        asked_message_id: Some(9),
        prompt_read: true,
        nudged: true,
        skip_told: true,
        ..asked(round.id, c1.id)
    };
    store.consensus_participant_set(&answered, 4).unwrap();
    assert_eq!(store.consensus_participants(round.id).unwrap(), [answered.clone(), watches]);
    assert_eq!(store.consensus_participant(round.id, c1.id).unwrap(), Some(answered));

    // One that joins the group later takes no part in it, and can write nothing on it.
    let late = store.member_add(&member(project, "c3", MemberRole::Counsel, "p-3"), 5).unwrap();
    store.member_set_consensus(late.id, false, true).unwrap();
    assert_eq!(store.consensus_participant(round.id, late.id).unwrap(), None);
    let write = |member, version, kind, body| store.consensus_entry_add(round.id, member, version, kind, body, 6);
    assert!(write(late.id, 1, ConsensusEntryKind::Position, "Me too.").is_err());
    write(c1.id, 1, ConsensusEntryKind::Clarification, "How large?").unwrap();
    let last = write(c1.id, 2, ConsensusEntryKind::Followup, "Still SQLite.").unwrap();
    let entries = store.consensus_entries(round.id).unwrap();
    assert_eq!(
        entries.iter().map(|one| (one.version, one.kind, one.body.as_str())).collect::<Vec<_>>(),
        [
            (1, ConsensusEntryKind::Position, "SQLite."),
            (1, ConsensusEntryKind::Clarification, "How large?"),
            (2, ConsensusEntryKind::Followup, "Still SQLite."),
        ]
    );
    assert_eq!(entries.last(), Some(&last));

    // Leaving the team takes nothing off a round.
    store.member_leave(c1.id, 7).unwrap();
    assert_eq!(store.consensus_entries(round.id).unwrap(), entries);
    assert_eq!(store.consensus_participants(round.id).unwrap().len(), 2);
}

/// A project with `titles` as noted topics, in turn from number 1.
fn noted_topics(store: &Ledger, titles: &[&str]) -> (i64, Vec<ConsensusRound>) {
    let project = store.project_add("one", "One", "/one", 1).unwrap().id;
    let note = |(at, &title): (usize, &&str)| {
        let new = NewConsensusRound { title, ..new_round(project, ConsensusRoundState::Noted) };
        store.consensus_round_add(&new, at as u64).unwrap()
    };
    (project, titles.iter().enumerate().map(note).collect())
}

#[test]
fn the_last_rounds_have_the_active_one_among_them_however_old() {
    let store = Ledger::in_memory().unwrap();
    let (project, rounds) = noted_topics(&store, &["Topic"; 12]);
    let recent = || -> Vec<u32> {
        store.consensus_rounds_recent(project, 10).unwrap().into_iter().map(|round| round.number).collect()
    };
    assert_eq!(recent(), [12, 11, 10, 9, 8, 7, 6, 5, 4, 3]);
    let started = ConsensusRound { state: ConsensusRoundState::Active, ..rounds[0].clone() };
    store.consensus_round_update(&started, 20).unwrap();
    assert_eq!(recent(), [1, 12, 11, 10, 9, 8, 7, 6, 5, 4]);
    assert_eq!(store.consensus_rounds_count(project).unwrap(), 12);
    assert_eq!(store.consensus_rounds_count(project + 1).unwrap(), 0);
}

#[test]
fn a_search_brings_rounds_by_page_number_and_words() {
    let store = Ledger::in_memory().unwrap();
    let titles = ["Store", "Backups", "100% offline", "snake_case", r"C:\temp", "snakeXcase", "Round 2 again"];
    let (project, mut rounds) = noted_topics(&store, &titles);
    let other = store.project_add("two", "Two", "/two", 1).unwrap().id;
    store.consensus_round_add(&new_round(other, ConsensusRoundState::Noted), 1).unwrap();
    let find = |query: &str, before, limit| {
        let person = ConsensusReader::Person;
        let (found, total, more) = store.consensus_rounds_search(project, person, Some(query), before, limit).unwrap();
        (found.into_iter().map(|round| round.number).collect::<Vec<_>>(), total, more)
    };

    // Nothing asked of it: every round, a page at a time. The total is that of all pages.
    assert_eq!(find("  ", None, None), (vec![7, 6, 5, 4, 3, 2, 1], 7, false));
    assert_eq!(find("", None, Some(3)), (vec![7, 6, 5], 7, true));
    assert_eq!(find("", Some(5), Some(3)), (vec![4, 3, 2], 7, true));
    assert_eq!(find("", Some(2), Some(3)), (vec![1], 7, false));
    assert_eq!(find("", Some(1), Some(3)), (vec![], 7, false));
    assert_eq!(find("", None, Some(0)).0.len(), 1);

    // A number names its round, which comes before those that have it in their words.
    assert_eq!(find("2", None, None), (vec![2, 7], 2, false));
    assert_eq!(find("2", Some(2), None), (vec![], 2, false));
    assert_eq!(find(" #2 ", None, None), (vec![2], 1, false));
    assert_eq!(find("#99", None, None), (vec![], 0, false));

    // What stands for anything in a pattern stands for itself here.
    assert_eq!(find("100%", None, None).0, [3]);
    assert_eq!(find("%", None, None).0, [3]);
    assert_eq!(find("SNAKE_case", None, None).0, [4]);
    assert_eq!(find(r"c:\t", None, None).0, [5]);
    assert_eq!(find("' OR 1=1 --", None, None).0, Vec::<u32>::new());

    // Each word is found somewhere in the round, whichever of its texts that is.
    let counsel = store.member_add(&member(project, "c1", MemberRole::Counsel, "p-1"), 1).unwrap();
    let round = ConsensusRound {
        question: "Which engine?".to_owned(),
        context: "It runs on Windows.".to_owned(),
        synthesis: Some("Agreed by all.".to_owned()),
        ..rounds.remove(0)
    };
    store.consensus_round_update(&round, 9).unwrap();
    store.consensus_participant_set(&asked(round.id, counsel.id), 9).unwrap();
    store.consensus_entry_add(round.id, counsel.id, 1, ConsensusEntryKind::Position, "WAL mode.", 9).unwrap();
    assert_eq!(find("store ENGINE windows agreed wal", None, None), (vec![1], 1, false));
    assert_eq!(find("store engine postgres", None, None), (vec![], 0, false));
    // No more than eight words are looked for.
    assert_eq!(find("wal wal wal wal wal wal wal wal postgres", None, None).0, [1]);
    let (found, ..) = store.consensus_rounds_search(project, ConsensusReader::Person, Some("wal"), None, None).unwrap();
    let found = &found[0];
    assert_eq!((found.title.as_str(), found.state, found.version), ("Store", ConsensusRoundState::Noted, 1));
    assert_eq!((found.targeted_count, found.answered_count, found.has_synthesis), (1, 0, true));
    assert_eq!((found.created_at_ms, found.updated_at_ms), (0, 9));

    for _ in 0..60 {
        store.consensus_round_add(&new_round(project, ConsensusRoundState::Noted), 10).unwrap();
    }
    assert_eq!([None, Some(1_000)].map(|limit| find("", None, limit).0.len()), [20, 50]);
}

/// The round a search names by its number leads the first page alone. The pages after it give it no
/// place of its own, and none leaves out a round.
#[test]
fn a_round_found_by_its_number_leads_the_first_page_alone() {
    let store = Ledger::in_memory().unwrap();
    let (project, _) = noted_topics(&store, &["Store", "Backups", "Part 2", "Take 2", "Phase 2", "Version 2"]);
    // Every page, each asked for from the last round of the one before.
    let pages = |limit| {
        let (mut pages, mut before) = (Vec::new(), None);
        loop {
            let person = ConsensusReader::Person;
            let (found, total, more) =
                store.consensus_rounds_search(project, person, Some("2"), before, Some(limit)).unwrap();
            assert_eq!(total, 5);
            before = found.last().map(|round| round.number);
            pages.push(found.into_iter().map(|round| round.number).collect::<Vec<_>>());
            if !more {
                return pages;
            }
        }
    };
    assert_eq!(pages(2), [[2, 6], [5, 4], [3, 2]], "it comes again in its place by number");
    assert_eq!(pages(1), [[6], [5], [4], [3], [2]], "alone on a page, it would hide those above it");
}

/// Letters beyond A to Z are found in either case as well, in a store on disk as in one in memory.
#[test]
fn a_search_takes_upper_and_lower_case_as_the_same() {
    let tmp = tempfile::tempdir().unwrap();
    for store in [Ledger::in_memory().unwrap(), Ledger::open(&tmp.path().join("board.sqlite3")).unwrap()] {
        let titles = ["Ședință", "ȘEDINȚĂ de luni", "Sedan", "ȚARĂ 50%_x"];
        let (project, rounds) = noted_topics(&store, &titles);
        let find = |query: &str| {
            let person = ConsensusReader::Person;
            let (found, ..) = store.consensus_rounds_search(project, person, Some(query), None, None).unwrap();
            found.into_iter().map(|round| round.number).collect::<Vec<_>>()
        };
        for query in ["ședință", "ȘEDINȚĂ", "Ședință"] {
            assert_eq!(find(query), [2, 1], "{query}");
        }
        assert_eq!(find("LUNI ședință"), [2]);
        assert_eq!(find("țară 50%_X"), [4]);
        assert_eq!(find("ț%ă"), Vec::<u32>::new());

        // A round without a synthesis is passed over, not an error.
        assert_eq!(find("închisă"), Vec::<u32>::new());
        let closed = ConsensusRound { synthesis: Some("ÎNCHISĂ.".to_owned()), ..rounds[2].clone() };
        store.consensus_round_update(&closed, 9).unwrap();
        assert_eq!(find("închisă"), [3]);
    }
}

#[test]
fn a_project_has_a_workspace_of_its_name_which_threads_join_and_the_last_one_takes_with_it() {
    let store = Ledger::in_memory().unwrap();
    let workspaces = || -> Vec<(i64, String)> {
        store.many("SELECT id, name FROM workspaces ORDER BY id", [], |row| Ok(Ok((row.get(0)?, row.get(1)?)))).unwrap()
    };
    let said = |id: i64| store.project(id).unwrap().unwrap().said();
    let other = store.project_add("other", "Other", "/work", 1).unwrap();
    let main = store.project_add("app", "App", "/work", 2).unwrap();
    assert_eq!((main.workspace_name.as_str(), &main.forked_from), ("App", &None));

    // Renaming the sole thread changes only the thread's name, leaving its workspace untouched.
    store.project_rename(main.id, "Custom").unwrap();
    let main_after = store.project(main.id).unwrap().unwrap();
    assert_eq!((main_after.workspace_name.as_str(), main_after.name.as_str()), ("App", "Custom"));
    assert_eq!((workspaces()[1].1.as_str(), said(main.id).as_str()), ("App", "App / Custom"));

    // Renaming the workspace updates the workspace name without overwriting the custom thread name.
    assert_eq!(store.workspace_rename(main.workspace_id, "Site").unwrap(), [main.id]);
    let main_after_ws = store.project(main.id).unwrap().unwrap();
    assert_eq!((main_after_ws.workspace_name.as_str(), main_after_ws.name.as_str()), ("Site", "Custom"));
    assert_eq!((workspaces()[1].1.as_str(), said(main.id).as_str()), ("Site", "Site / Custom"));

    let thread = |slug, name, source: Option<i64>| {
        store.project_thread_add(source.unwrap_or(main.id), source.is_some(), slug, name, 3).unwrap()
    };
    let untouched = thread("site-main", "Site", None);
    let billing = thread("site-billing", "Billing", None);
    let fork = thread("site-fork", "Fork", Some(billing.id));
    assert_eq!((billing.forked_from.as_deref(), fork.forked_from.as_deref()), (None, Some("site-billing")));
    assert_eq!((billing.workspace_id, billing.said().as_str()), (main.workspace_id, "Site / Billing"));
    assert_eq!(store.project(fork.id).unwrap(), Some(fork.clone()));
    assert_eq!(workspaces().len(), 2, "a thread makes no workspace");

    // A thread is renamed alone; renaming the workspace updates only threads that still matched the old workspace name.
    store.project_rename(billing.id, "Money").unwrap();
    assert_eq!(said(billing.id), "Site / Money");
    assert_eq!(
        store.workspace_rename(main.workspace_id, "Shop").unwrap(),
        [main.id, untouched.id, billing.id, fork.id]
    );
    assert_eq!(
        [main.id, untouched.id, billing.id, fork.id].map(said),
        ["Shop / Custom", "Shop", "Shop / Money", "Shop / Fork"]
    );
    assert_eq!(said(other.id), "Other");
    assert_eq!(store.workspace_rename(99, "Nobody's").unwrap(), Vec::<i64>::new());

    // Any thread can go, the first and a fork's source too. Even once alone again, renaming the thread keeps the
    // workspace name; the last thread removed takes the workspace with it.
    store.project_remove(main.id).unwrap();
    store.project_remove(untouched.id).unwrap();
    store.project_remove(billing.id).unwrap();
    assert_eq!(store.project(fork.id).unwrap().unwrap().forked_from, None);
    assert_eq!(said(fork.id), "Shop / Fork");
    store.project_rename(fork.id, "Alone").unwrap();
    assert_eq!(workspaces(), [(other.workspace_id, "Other".to_owned()), (main.workspace_id, "Shop".to_owned())]);
    assert_eq!(said(fork.id), "Shop / Alone");
    store.project_remove(fork.id).unwrap();
    assert_eq!(workspaces(), [(other.workspace_id, "Other".to_owned())]);
    assert!(store.project_thread_add(main.id, false, "late", "Late", 4).is_err());

    // A sole untouched thread whose name still matches its workspace name updates with workspace_rename.
    assert_eq!(store.workspace_rename(other.workspace_id, "Renamed").unwrap(), [other.id]);
    assert_eq!((workspaces()[0].1.as_str(), said(other.id).as_str()), ("Renamed", "Renamed"));
}

/// Two threads of one workspace: a source with a history in its memory, specs and routines, and the
/// fork made of it. Another project comes first, so that no id is the same as a number.
fn a_forked_thread(store: &Ledger) -> (Project, Project) {
    use cf_proto::{
        MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic, NativeSpecPriority,
        NativeSpecStatus,
    };
    let remember = |project_id: i64, author: Option<i64>, task: Option<i64>, supersedes_id: Option<i64>| {
        let summary = format!("by {author:?} on {task:?} for {supersedes_id:?}");
        store
            .memory_add(&NewMemoryRecord {
                project_id,
                author_id: author,
                author_name: "w1",
                author_role: "worker",
                created_at_ms: 20,
                origin: MemoryOrigin::Save,
                scope: if task.is_some() { MemoryScope::Task } else { MemoryScope::Project },
                source_task_id: task,
                kind: MemoryKind::Finding,
                topic: MemoryTopic::Risk,
                summary: Some(&summary),
                limitation: MemoryLimitation::Partial,
                basis: MemoryBasis::Observed,
                task_outcome: task.map(|_| TaskOutcome::Success),
                attempt: None,
                verdict: None,
                supersedes_id,
            })
            .unwrap()
    };
    let spec = |project_id: i64, slug: &str, status| {
        store
            .spec_create(&NewProjectSpec {
                project_id,
                slug,
                title: slug,
                status,
                priority: NativeSpecPriority::High,
                objective: "It holds",
                body_md: "# Body",
                milestones_json: "[]",
                criteria: &["First", "Second"].map(|text| SpecCriterionInputRow { seq: None, text: text.to_owned() }),
                now_ms: 25,
            })
            .unwrap()
            .id
    };
    let other = store.project_add("other", "Other", "/work", 1).unwrap().id;
    remember(other, None, None, None);
    spec(other, "store", NativeSpecStatus::Active);

    let source = store.project_add("app", "App", "/work", 2).unwrap();
    let hire = |project_id: i64, name: &str, role| {
        store.member_add(&member(project_id, name, role, &format!("p-{project_id}-{name}")), 3).unwrap().id
    };
    let [w1, c1, c2] = [("w1", MemberRole::Worker), ("c1", MemberRole::Counsel), ("c2", MemberRole::Counsel)]
        .map(|(name, role)| hire(source.id, name, role));
    let [linked, cancelled, deleted, loose] =
        ["Linked", "Cancelled", "Deleted", "Loose"].map(|title| store.task_add(source.id, title, "", 4).unwrap().id);
    let gone = remember(source.id, Some(w1), None, None);
    let old = remember(source.id, Some(w1), Some(linked), None);
    remember(source.id, Some(w1), Some(linked), Some(old.id));
    let by_hand = remember(source.id, None, None, None);
    remember(source.id, Some(w1), Some(cancelled), None);
    let of_deleted = remember(source.id, Some(w1), Some(deleted), None);
    let withdrawn = remember(source.id, Some(w1), Some(linked), None);
    let both = remember(source.id, Some(w1), Some(linked), None);
    remember(source.id, Some(w1), Some(loose), None);
    store.memory_withdraw(source.id, withdrawn.id, 30, "chief", "chief").unwrap();
    // The numbers have a gap.
    store.exec("DELETE FROM project_memory WHERE id = ?1", [gone.id]).unwrap();

    let active = spec(source.id, "store", NativeSpecStatus::Active);
    spec(source.id, "resting", NativeSpecStatus::Paused);
    store.spec_criterion_set_accepted(source.id, active, 1, true, Some("chief"), 31).unwrap();
    for task in [linked, cancelled, deleted] {
        store.spec_link_task(source.id, active, task).unwrap();
    }
    for record in [&by_hand, &of_deleted, &both] {
        store.spec_link_memory(source.id, active, record.seq).unwrap();
    }
    for task in [cancelled, deleted] {
        store.task_set_state(task, TaskState::Cancelled, 32).unwrap();
    }
    store.task_delete(deleted, 33).unwrap();

    store.routine_add(source.id, &a_routine(&[c1, c2]), Some(100), 5).unwrap();
    let mut paused = store.routine_add(source.id, &a_routine(&[c2]), Some(100), 5).unwrap();
    paused.settings.enabled = false;
    paused.next_run_at_ms = None;
    paused.paused_reason = Some("@c2 left".to_owned());
    store.routine_update(&paused, 6).unwrap();
    let by_hand = RoutineSettings {
        schedule: RoutineSchedule::on_demand(),
        enabled: false,
        coordinated: true,
        ..a_routine(&[c1])
    };
    let by_hand = store.routine_add(source.id, &by_hand, None, 5).unwrap();
    store.routine_run_add(&a_run(by_hand.id, None, None), 7).unwrap();
    store.member_leave(c2, 8).unwrap();

    let fork = store.project_thread_add(source.id, true, "app-fork", "Fork", 40).unwrap();
    let members =
        HashMap::from([(w1, hire(fork.id, "w1", MemberRole::Worker)), (c1, hire(fork.id, "c1", MemberRole::Counsel))]);
    store.routines_clone_project(source.id, fork.id, &members, 41).unwrap();
    (source, fork)
}

/// The memory of a project as it reads, without the ids, authors and tasks that are the thread's own.
fn memory_read(store: &Ledger, project_id: i64) -> Vec<MemoryRecord> {
    let own = |record: MemoryRecord| MemoryRecord {
        project_id: None,
        thread: String::new(),
        author_id: None,
        source_task_id: None,
        ..record
    };
    store.memory_list_project(project_id).unwrap().into_iter().map(own).collect()
}

/// Its specs as they read: each with its criteria and the numbers of the memory it shows.
fn specs_read(store: &Ledger, project_id: i64) -> Vec<(ProjectSpec, Vec<SpecCriterion>, Vec<i64>)> {
    let specs = store.specs_list(project_id, None).unwrap().into_iter();
    specs
        .map(|spec| {
            let criteria = store.spec_criteria_list(project_id, spec.id).unwrap().into_iter();
            let shown = store.spec_current_memory(project_id, spec.id).unwrap();
            (
                spec.clone(),
                criteria.map(|criterion| SpecCriterion { id: 0, spec_id: 0, ..criterion }).collect(),
                shown.iter().map(|entry| entry.record.seq).collect(),
            )
        })
        .collect()
}

#[test]
fn the_threads_of_a_store_read_and_write_the_same_memory_and_specs() {
    let store = Ledger::in_memory().unwrap();
    let (source, fork) = a_forked_thread(&store);
    let stranger = store.project_add("stranger", "Stranger", "/work", 50).unwrap();
    assert_eq!(store.memory_list_project(fork.id).unwrap(), store.memory_list_project(source.id).unwrap());
    assert_eq!(specs_read(&store, fork.id), specs_read(&store, source.id));
    assert!(
        store.memory_list_project(stranger.id).unwrap().is_empty()
            && store.specs_list(stranger.id, None).unwrap().is_empty()
    );
    // Each comes first in what its own thread is given without asking.
    let record = |project_id, supersedes_id| {
        store
            .memory_add(&NewMemoryRecord {
                project_id,
                author_id: None,
                author_name: "you",
                author_role: "person",
                created_at_ms: 60,
                origin: cf_proto::MemoryOrigin::Save,
                scope: cf_proto::MemoryScope::Project,
                source_task_id: None,
                kind: cf_proto::MemoryKind::Decision,
                topic: cf_proto::MemoryTopic::Choice,
                summary: Some("Said since"),
                limitation: cf_proto::MemoryLimitation::Partial,
                basis: cf_proto::MemoryBasis::Observed,
                task_outcome: None,
                attempt: None,
                verdict: None,
                supersedes_id,
            })
            .unwrap()
    };
    let (ours, theirs) = (record(source.id, None), record(fork.id, None));
    assert_eq!((ours.seq, theirs.seq, ours.thread.as_str(), theirs.thread.as_str()), (10, 11, "App", "Fork"));
    let task = |project| store.task_add(project, "Work", "", 61).unwrap().id;
    for (project, all, beside_a_spec) in [(source.id, [10, 4], [10, 11]), (fork.id, [11, 10], [11, 10])] {
        let seqs = |rows: Vec<MemoryRecord>| rows.iter().map(|row| row.seq).take(2).collect::<Vec<_>>();
        assert_eq!(seqs(store.memory_current_for_project(project, 20).unwrap()), all);
        assert_eq!(seqs(store.task_context_memory(project, task(project), true).unwrap()), beside_a_spec);
    }
    // A sibling's entry is replaced and withdrawn from here; a task is linked from its own thread alone.
    let replaced = record(source.id, Some(theirs.id));
    assert_eq!(store.memory_get_by_seq(fork.id, 11).unwrap().unwrap().superseded_by_seq, Some(replaced.seq));
    store.memory_withdraw(fork.id, replaced.id, 62, "chief", "chief").unwrap();
    let spec = store.spec_get_by_slug(fork.id, "resting").unwrap().unwrap();
    let of_fork = task(fork.id);
    assert!(store.spec_link_task(source.id, spec.id, of_fork).is_err());
    assert!(store.spec_link_task(fork.id, spec.id, of_fork).unwrap());
    assert!(!store.spec_unlink_task(source.id, spec.id, of_fork).unwrap());
    assert_eq!(
        (store.spec_task_ids(source.id, spec.id).unwrap(), store.spec_task_ids(fork.id, spec.id).unwrap()),
        (vec![], vec![of_fork])
    );
    assert_eq!(store.project_paused_spec_tasks(source.id).unwrap().len(), 0);
    assert_eq!(store.project_task_blocked_by_paused_spec(fork.id, of_fork).unwrap(), ["resting"]);
    assert!(store.spec_link_task(stranger.id, spec.id, task(stranger.id)).is_err());
    // An update counts, a status and an acceptance do not.
    let updated = store
        .spec_update(fork.id, spec.id, &UpdateProjectSpec { title: Some("Rest"), now_ms: 63, ..Default::default() })
        .unwrap()
        .unwrap();
    assert_eq!((spec.revision, updated.revision), (1, 2));
    store.spec_set_status(source.id, spec.id, cf_proto::NativeSpecStatus::Active, 64).unwrap();
    store.spec_criterion_set_accepted(source.id, spec.id, 1, true, Some("chief"), 65).unwrap();
    assert_eq!(store.spec_get(fork.id, spec.id).unwrap().unwrap().revision, 2);
    // Who shares them, each itself first, and what is still open of a spec in the others. An archived thread
    // is in neither.
    let threads = |of: i64| store.threads_of_store(of).unwrap().iter().map(|one| one.id).collect::<Vec<_>>();
    assert_eq!((threads(source.id), threads(fork.id)), (vec![source.id, fork.id], vec![fork.id, source.id]));
    assert_eq!(threads(stranger.id), [stranger.id]);
    let elsewhere =
        || [source.id, fork.id, stranger.id].map(|of| store.spec_open_tasks_elsewhere(of, spec.id).unwrap());
    assert_eq!(elsewhere(), [1, 0, 0]);
    store.project_set_archived(fork.id, Some(66)).unwrap();
    assert_eq!((threads(source.id), elsewhere()), (vec![source.id], [0, 0, 0]));
    // Archived, it keeps the store all the same: what they share goes with the last of both.
    let keeps = |of: i64| store.store_has_other_threads(of).unwrap();
    assert_eq!([source.id, fork.id, stranger.id].map(keeps), [true, true, false]);
    store.project_remove(source.id).unwrap();
    assert!(!keeps(fork.id));
}

#[test]
fn a_forks_routines_are_off_and_ask_the_members_it_has() {
    let store = Ledger::in_memory().unwrap();
    let (source, fork) = a_forked_thread(&store);
    let c1 = store.member_by_name(fork.id, "c1").unwrap().unwrap().id;
    let [morning, paused, by_hand]: [Routine; 3] = store.routines(fork.id).unwrap().try_into().unwrap();
    let off = |members: &[i64]| RoutineSettings { enabled: false, ..a_routine(members) };
    assert_eq!(morning.settings, off(&[c1]), "the one that left is not asked");
    assert_eq!(paused.settings, off(&[]));
    let on_demand = RoutineSettings { schedule: RoutineSchedule::on_demand(), coordinated: true, ..off(&[c1]) };
    assert_eq!(by_hand.settings, on_demand);
    for routine in [&morning, &paused, &by_hand] {
        assert_eq!((routine.next_run_at_ms, &routine.paused_reason), (None, &None));
        assert_eq!(store.routine_last_run(routine.id).unwrap(), None);
    }
    // Only the source's runs by itself, as before.
    let scheduled = store.routines_scheduled().unwrap();
    assert_eq!(scheduled.iter().map(|routine| routine.project_id).collect::<Vec<_>>(), [source.id]);
}

/// A thread goes with its tasks and team, and the others of its store read its memory and specs on as they
/// did: who wrote each entry, and in which thread; nothing of a cancelled task; and under a spec all that was
/// shown there. The last one takes them with it.
#[test]
fn a_thread_removed_leaves_its_memory_and_specs_to_the_others_of_its_store() {
    let store = Ledger::in_memory().unwrap();
    let (source, fork) = a_forked_thread(&store);
    let read = || (memory_read(&store, fork.id), specs_read(&store, fork.id), store.routines(fork.id).unwrap());
    let before = read();
    assert_eq!((before.0.len(), before.1.len(), before.2.len()), (8, 2, 3));
    assert_eq!(before.1.iter().find(|(spec, ..)| spec.slug == "store").unwrap().2, [3, 4, 8]);
    assert!(store.exec("DELETE FROM projects WHERE id = ?1", [source.id]).is_err(), "named by what is in it");

    store.project_remove(source.id).unwrap();
    assert_eq!(read(), before);
    let left = store.memory_list_project(fork.id).unwrap();
    assert!(left
        .iter()
        .all(|m| m.thread == "App" && (m.project_id, m.author_id, m.source_task_id) == (None, None, None)));
    assert_eq!(store.project(fork.id).unwrap(), Some(Project { forked_from: None, ..fork.clone() }));
    assert!(!store.conn().prepare("PRAGMA foreign_key_check").unwrap().exists([]).unwrap());
    // The next thread is given the id of the one removed, and nothing of it.
    store.exec("DELETE FROM project_routines WHERE project_id = ?1", [fork.id]).unwrap();
    store.project_remove(fork.id).unwrap();
    let left = rows_of(&store.conn());
    assert_eq!(
        ["projects", "workspaces", "project_stores", "project_memory", "project_specs"].map(|table| left[table].len()),
        [1; 5]
    );
    assert!(left["project_routines"].is_empty() && left["members"].is_empty());
    let next = store.project_add("next", "Next", "/work", 70).unwrap();
    assert_eq!(next.id, source.id);
    assert!(
        store.memory_list_project(next.id).unwrap().is_empty() && store.specs_list(next.id, None).unwrap().is_empty()
    );
}

#[test]
fn a_switch_replaces_the_unread_hand_over_of_a_switch_and_leaves_that_of_a_fork() {
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("demo", "Demo", "/work", 1).unwrap().id;
    let chief = store.member_add(&member(project, "chief", MemberRole::Chief, "p-1"), 1).unwrap().id;
    let hand_over = |subject_member_id| {
        let new = NewMessage {
            project_id: project,
            to: Party::Member(chief),
            from: Party::Board,
            task_id: None,
            kind: MessageKind::Handover,
            body: "Where it stands",
            reply_to: None,
            subject_member_id,
        };
        store.message_add(&new, 2).unwrap().id
    };
    let (of_a_fork, of_a_switch) = (hand_over(None), hand_over(Some(chief)));
    store.handovers_supersede(chief).unwrap();
    assert_eq!(store.unread_for_member(chief).unwrap().iter().map(|m| m.id).collect::<Vec<_>>(), [of_a_fork]);
    assert!(store.message(of_a_switch).unwrap().unwrap().withheld.is_some());
}

/// A conversation its harness had not named yet names none, and hides none of the others.
#[test]
fn a_nameless_conversation_hides_no_known_name() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("p", "P", "/work/p", 1).unwrap();
    let chief = ledger.member_add(&member(project.id, "chief", MemberRole::Chief, "p-chief"), 2).unwrap();
    ledger.conversation_set(chief.id, None, "codex", "live", 3).unwrap();
    ledger
        .conn()
        .execute(
            "INSERT INTO earlier_conversations (member_id, harness, name, ended_at_ms) VALUES (?1, 'codex', NULL, 4)",
            [chief.id],
        )
        .unwrap();
    assert_eq!(ledger.known_conversation_names("codex").unwrap(), ["live".to_owned()].into());
}

/// What a fork keeps of its source's conversations: told as any other, by a name no harness is asked for, and
/// whole once the source is gone.
#[test]
fn a_frozen_conversation_is_told_and_never_looked_for() {
    let ledger = Ledger::in_memory().unwrap();
    ledger.project_add("decoy", "Decoy", "/work/d", 1).unwrap();
    let source = ledger.project_add("p", "P", "/work/p", 1).unwrap();
    let fork = ledger.project_thread_add(source.id, true, "p-fork", "Fork", 9).unwrap();
    assert_eq!((fork.store_id, fork.store_id == fork.id), (source.store_id, false));
    let of = |project: i64| {
        ledger.member_add(&member(project, "chief", MemberRole::Chief, &format!("p-{project}")), 2).unwrap()
    };
    let (was, now) = (of(source.id), of(fork.id));
    let line = |who, text: &str, at_ms| SaidLine { id: 0, who, text: text.to_owned(), at_ms: Some(at_ms) };
    let lines =
        [line(Sayer::Person, "Ship it?", 3), line(Sayer::Agent, "Shipped.", 4), line(Sayer::Chief, "And now?", 5)];
    let copy = |member_id, conversation| {
        let copy =
            SaidCopy { member_id, harness: "pi", conversation, lines: Some(&lines), from_start: true, missing: None };
        ledger.said_copy(&copy, 9).unwrap()
    };
    ledger.conversation_set(was.id, None, "pi", "live-of-source", 3).unwrap();
    ledger.conversation_set(now.id, None, "pi", "live-of-fork", 9).unwrap();
    let kept = EarlierConversation {
        harness: "pi".to_owned(),
        name: Some("fork:3:1".to_owned()),
        model: Some("Model One".to_owned()),
        effort: None,
        began_at_ms: Some(3),
        ended_at_ms: 9,
        cut: false,
        task_id: None,
        origin_thread: Some("P".to_owned()),
    };
    ledger.earlier_conversation_add(now.id, &kept).unwrap();
    assert_eq!((copy(now.id, "fork:3:1"), copy(now.id, "live-of-fork"), copy(was.id, "live-of-source")), (3, 3, 3));
    type Told = Vec<(String, bool, Vec<(Sayer, String)>)>;
    let told = |member_id| -> Told {
        let said = ledger.said_of(member_id).unwrap();
        said.into_iter()
            .map(|one| {
                (one.conversation, one.frozen, one.lines.into_iter().map(|line| (line.who, line.text)).collect())
            })
            .collect()
    };
    let words: Vec<(Sayer, String)> = lines.iter().map(|line| (line.who, line.text.clone())).collect();
    let of_fork = [("fork:3:1".to_owned(), true, words.clone()), ("live-of-fork".to_owned(), false, words.clone())];
    assert_eq!(told(now.id), of_fork);
    assert_eq!(told(was.id), [("live-of-source".to_owned(), false, words)]);
    let names = ledger.known_conversation_names("pi").unwrap();
    assert_eq!(names, ["live-of-source".to_owned(), "live-of-fork".to_owned()].into());
    ledger.project_remove(source.id).unwrap();
    assert_eq!(told(now.id), of_fork);
    assert_eq!(ledger.history_earlier_conversations(now.id).unwrap(), [kept]);
    assert_eq!(ledger.project(fork.id).unwrap().unwrap().forked_from, None);
}
