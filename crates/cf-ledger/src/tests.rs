use super::*;
use crate::schema::{KEPT_FROM, UPGRADES};
use rusqlite::Connection;

mod independent;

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
fn a_features_tasks_are_read_oldest_first_and_its_members_unread_on_a_task_are_read_at_once() {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
    let other = ledger.project_add("other", "Other", "/work/other", 1).unwrap();
    let lead = ledger.member_add(&member(project.id, "lead1", MemberRole::Lead, "pass-l"), 1).unwrap();
    let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1).unwrap();
    let feature = ledger.task_add(project.id, "Feature", "", 2).unwrap();
    let first = ledger.task_add(project.id, "First", "", 2).unwrap();
    let loose = ledger.task_add(project.id, "Loose", "", 2).unwrap();
    let second = ledger.task_add(project.id, "Second", "", 2).unwrap();
    let elsewhere = ledger.task_add(other.id, "Elsewhere", "", 2).unwrap();
    for task in [second.id, first.id, elsewhere.id] {
        ledger.task_set_parent_feature(task, Some(feature.id)).unwrap();
    }
    ledger.task_set_state(second.id, TaskState::Finished, 3).unwrap();
    // Every state, oldest first, in its own project only.
    let of_feature: Vec<i64> =
        ledger.tasks_of_feature(project.id, feature.id).unwrap().iter().map(|task| task.id).collect();
    assert_eq!(of_feature, [first.id, second.id]);
    assert!(ledger.tasks_of_feature(project.id, loose.id).unwrap().is_empty());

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
    let to_lead = to(Party::Member(lead.id), Some(first.id));
    let to_person = to(Party::Person, Some(first.id));
    let other_task = to(Party::Member(worker.id), Some(loose.id));
    ledger.mark_task_messages_read_by_members(first.id, 9).unwrap();
    let read_at = |id: i64| ledger.message(id).unwrap().unwrap().read_at_ms;
    assert_eq!((read_at(to_worker), read_at(to_lead)), (Some(9), Some(9)));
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

    // A store of layout 27 said one at a time; this one holds both, each in hand.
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
fn a_store_of_an_earlier_layout_is_not_opened_and_says_what_to_do() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    drop(Ledger::open(&path).unwrap());
    Connection::open(&path).unwrap().pragma_update(None, "user_version", 17).unwrap();
    let refused = Ledger::open(&path).err().expect("an earlier layout was opened");
    assert!(matches!(refused, LedgerError::Older { found: 17, known: SCHEMA_VERSION }));
    assert!(refused.to_string().contains("move it away and a new one is made"), "{refused}");
}

/// A store made new at a kept layout, with a project, a member and two tasks waiting in
/// line for it (the later-written one first in line), as that layout wrote them.
fn a_store_of_layout(path: &std::path::Path, version: i64) {
    a_store_of_layout_file(path, version, &version.to_string());
}

/// As [`a_store_of_layout`], from the kept layout file `layouts/<file>.sql`.
fn a_store_of_layout_file(path: &std::path::Path, version: i64, file: &str) {
    let layout = std::fs::read_to_string(format!("{}/layouts/{file}.sql", env!("CARGO_MANIFEST_DIR"))).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(&format!("BEGIN; {layout} PRAGMA user_version = {version}; COMMIT;")).unwrap();
    conn.execute_batch(
        "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'kept', 'Kept', '/work/kept', 1);
         INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms) VALUES (1, 1, 'w1', 'worker', 'pi', '[]', 'p-1', 1);
         INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms) VALUES
           (1, 1, 'In hand', '', 'working', 1, 1, 1),
           (2, 1, 'Written first', '', 'lined', 1, 2, 2),
           (3, 1, 'Written second', '', 'lined', 1, 3, 3);
         INSERT INTO messages (project_id, to_member, task_id, kind, body, created_at_ms) VALUES (1, 1, 1, 'task', 'T-1: In hand', 1);",
    )
    .unwrap();
}

type QuotaHolds = std::collections::BTreeSet<(i64, i64, String)>;

fn raw_quota_holds(conn: &Connection) -> QuotaHolds {
    conn.prepare("SELECT member_id, until_ms, reason FROM member_cooldowns")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn seed_quota_holds(conn: &Connection) -> (QuotaHolds, QuotaHolds, QuotaHolds) {
    let fixture: std::collections::BTreeMap<String, Vec<String>> =
        serde_json::from_str(include_str!("../tests/fixtures/quota-holds.json")).unwrap();
    let mut id = 0_i64;
    let mut group = |key: &str, count| {
        assert_eq!(fixture[key].len(), count);
        let mut rows = QuotaHolds::new();
        for reason in &fixture[key] {
            id += 1;
            // Keep the worker with work in hand and in line stopped on a history row.
            if id == 1 {
                conn.execute("UPDATE members SET stopped = 1 WHERE id = ?1", [id]).unwrap();
            } else {
                conn.execute(
                    "INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
                     VALUES (?1, 1, ?2, 'worker', 'pi', '[]', ?3, 1)",
                    rusqlite::params![id, format!("w{id}"), format!("p-{id}")],
                )
                .unwrap();
            }
            let until = 4_000_000_000_000_i64 + id;
            conn.execute(
                "INSERT INTO member_cooldowns (member_id, until_ms, reason) VALUES (?1, ?2, ?3)",
                rusqlite::params![id, until, reason],
            )
            .unwrap();
            rows.insert((id, until, reason.clone()));
        }
        rows
    };
    (group("keep_history", 26), group("keep_active", 62), group("delete_manual", 9))
}

/// Layout 39 removed the rests of a manual switch; layout 47 those a build before layout 38 wrote
/// for a refusal, history that held nothing back since. Every other rest stays as it was.
#[test]
fn quota_holds_legacy_upgrade_removes_manual_switches_and_refusal_history_across_reopens() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 37);
    let conn = Connection::open(&path).unwrap();
    let (history, active, manual) = seed_quota_holds(&conn);
    let kept = active.clone();
    let seeded: QuotaHolds = history.union(&active).chain(&manual).cloned().collect();
    assert_eq!(seeded.iter().map(|row| &row.2).collect::<std::collections::HashSet<_>>().len(), 97);
    assert_eq!(raw_quota_holds(&conn), seeded);
    drop(conn);

    let mut differences = Vec::new();
    for pass in ["upgrade", "first reopen", "second reopen"] {
        let store = Ledger::open(&path).unwrap();
        assert_eq!(
            store.conn().query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(),
            SCHEMA_VERSION
        );
        assert!(store.member(1).unwrap().unwrap().stopped);
        assert_eq!(store.open_task_of(1).unwrap().unwrap().id, 1);
        assert_eq!(store.lined_for(1).unwrap().iter().map(|task| task.id).collect::<Vec<_>>(), [2, 3]);
        assert_eq!(store.unread_for_member(1).unwrap().len(), 1);
        let rows = raw_quota_holds(&store.conn());
        if rows != kept {
            let missing: Vec<_> = kept.difference(&rows).map(|row| row.0).collect();
            let unexpected: Vec<_> = rows.difference(&kept).map(|row| row.0).collect();
            differences.push((pass, missing, unexpected));
        }
    }
    assert!(differences.is_empty(), "(open, missing ids, unexpected ids): {differences:?}");
}

#[test]
fn quota_holds_legacy_38_and_operative_reads_preserve_all_other_state() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 38);
    let conn = Connection::open(&path).unwrap();
    let (history, active, manual) = seed_quota_holds(&conn);
    let kept = active.clone();
    assert_eq!(raw_quota_holds(&conn), history.union(&active).chain(&manual).cloned().collect());
    conn.execute_batch(
        "UPDATE tasks SET lined_seq = 5 - id WHERE state = 'lined';
         INSERT INTO pending_handoffs VALUES (1, 1, 2, 'old stage', 12);
         INSERT INTO operation_receipts VALUES ('scope', 'op', 'digest', 'old reply', 13);",
    )
    .unwrap();
    drop(conn);
    let permissions = std::fs::metadata(&path).unwrap().permissions();
    for open in 1..=3 {
        let store = Ledger::open(&path).unwrap();
        assert_eq!(store.host_open(), open);
        assert_eq!(std::fs::metadata(&path).unwrap().permissions(), permissions);
        assert_eq!(raw_quota_holds(&store.conn()), kept);
        for (id, until, reason) in &kept {
            let rest = store.member_cooldown_active(*id, 0).unwrap().unwrap();
            assert_eq!((rest.reason.as_str(), rest.until_ms), (reason.as_str(), *until as u64));
        }
        for (id, _, _) in history.iter().chain(&manual) {
            assert!(store.member_cooldown_active(*id, 0).unwrap().is_none());
        }
        let worker = store.member_by_pass("p-1").unwrap().unwrap();
        assert!(worker.stopped);
        assert_eq!(store.open_task_of(1).unwrap().unwrap().title, "In hand");
        assert_eq!(store.lined_for(1).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), [3, 2]);
        assert_eq!(store.unread_for_member(1).unwrap()[0].body, "T-1: In hand");
        // A stage written before stop protection was the board's own move: gone, its task kept.
        assert!(store.pending_handoff_get(1).unwrap().is_none());
        assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
        let receipt = store.operation_receipt_get("scope", "op").unwrap().unwrap();
        assert_eq!(receipt.request_digest, "digest");
        assert_eq!(receipt.reply_json, "old reply");
        assert_eq!((receipt.created_at_ms, receipt.pending_stage), (13, None));
    }
}

/// Only the complete spellings of a refusal's rest are history; a rest for anything else holds its
/// member out of new work until it ends, and the earliest one holding back lined work wakes it.
#[test]
fn quota_holds_mixed_wakes_expiry_and_exact_durations() {
    for history in [
        "quota reached: ",
        "Fable limit reached · routing pause 60 min · provider reset about 68 h 0 min after refusal",
        "account out of credit",
    ] {
        assert!(crate::migrate::quota_history(history), "{history:?}");
    }
    assert!(!crate::migrate::quota_history("Fable limit reached · routing pause 60 min"));
    for duration in ["+1 h 0", "0 h +1", " 1 h 0", "1 h  0", "1 h 0 ", "0 h 01", "-1 h 2", "1 h 2\n"] {
        let reason = format!("quota reached; resets in about {duration} min: provider");
        assert!(!crate::migrate::quota_history(&reason), "{duration:?}");
    }
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("one", "One", "/one", 0).unwrap();
    let other = store.project_add("two", "Two", "/two", 0).unwrap();
    let task = store.task_add(project.id, "lined", "", 0).unwrap();
    store.task_set_state(task.id, TaskState::Lined, 0).unwrap();
    for (id, reason) in [(5, "model unavailable or moved"), (6, "repeated harness errors"), (7, "unknown")] {
        assert!(!crate::migrate::quota_history(reason));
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

/// The tables, their columns and the indexes of a store, as SQLite describes them.
fn layout_of(conn: &Connection) -> Vec<String> {
    let mut said = Vec::new();
    let names: Vec<(String, String)> = conn
        .prepare("SELECT type, name FROM sqlite_master WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name")
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    for (kind, name) in names {
        if kind == "table" {
            let columns: Vec<String> = conn
                .prepare(&format!("PRAGMA table_info({name})"))
                .unwrap()
                .query_map([], |row| {
                    Ok(format!(
                        "{}:{}:{}:{:?}:{}",
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, i64>(5)?
                    ))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            said.push(format!("table {name} {}", columns.join(" ")));
            // What its keys point at and what it holds unique, which its columns do not say.
            let mut keys: Vec<String> = conn
                .prepare(&format!("PRAGMA foreign_key_list({name})"))
                .unwrap()
                .query_map([], |row| {
                    Ok(format!(
                        "key {}:{}({:?}):{}:{}",
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, Option<String>>(4)?,
                        row.get::<_, String>(5)?,
                        row.get::<_, String>(6)?
                    ))
                })
                .unwrap()
                .map(Result::unwrap)
                .collect();
            keys.sort();
            let mut constraints: Vec<String> = conn
                .prepare(&format!("PRAGMA index_list({name})"))
                .unwrap()
                .query_map([], |row| Ok((row.get::<_, String>(1)?, row.get::<_, String>(3)?)))
                .unwrap()
                .map(Result::unwrap)
                .filter(|(_, origin)| origin != "c")
                .map(|(index, origin)| {
                    let columns: Vec<String> = conn
                        .prepare(&format!("PRAGMA index_info({index})"))
                        .unwrap()
                        .query_map([], |row| row.get::<_, String>(2))
                        .unwrap()
                        .map(Result::unwrap)
                        .collect();
                    format!("{origin}({})", columns.join(","))
                })
                .collect();
            constraints.sort();
            said.push(format!("table {name} {} {}", keys.join(" "), constraints.join(" ")));
        } else {
            let sql: Option<String> =
                conn.query_row("SELECT sql FROM sqlite_master WHERE name = ?1", [&name], |row| row.get(0)).unwrap();
            said.push(format!(
                "{kind} {name} {}",
                sql.unwrap_or_default().split_whitespace().collect::<Vec<_>>().join(" ")
            ));
        }
    }
    said
}

#[test]
fn a_store_of_a_kept_layout_is_brought_up_whole_without_leaving_a_backup() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 21);
    let store = Ledger::open(&path).unwrap();
    // What it held is there, read as this layout reads it.
    assert_eq!(store.projects().unwrap().len(), 1);
    assert_eq!(store.members(1).unwrap()[0].name, "w1");
    // A worker of a layout that had no tiers is a standard one.
    assert_eq!(store.members(1).unwrap()[0].tier, Some(Tier::Standard));
    assert_eq!(store.open_task_of(1).unwrap().map(|t| t.id), Some(1));
    assert_eq!(store.unread_for_member(1).unwrap().len(), 1);
    // Tasks that were in line keep the order they had: the store then knew only the
    // order they were written in.
    assert_eq!(store.next_in_line(1).unwrap().map(|t| t.id), Some(2));
    drop(store);
    // No backup of the store as it was is left beside it.
    assert!(!tmp.path().join("board.sqlite3.layout-21").exists());
    // Opened again, it is the current layout, and nothing is brought up twice.
    let again = Connection::open(&path).unwrap();
    assert_eq!(again.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
    drop(again);
    drop(Ledger::open(&path).unwrap());
}

/// A board made by the build before this one is of layout 27, whose store says a member holds
/// one task at a time: brought up, it takes a worker's second open task beside the first.
#[test]
fn a_store_of_layout_27_brought_up_takes_a_workers_second_open_task_beside_the_first() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 27);
    // As layout 27 had it: w1 holds T-1, and the store itself refuses it another.
    let old = Connection::open(&path).unwrap();
    old.execute_batch("UPDATE tasks SET state = 'backlog', assignee = NULL WHERE id IN (2, 3);").unwrap();
    assert!(old.execute_batch("UPDATE tasks SET state = 'queued', assignee = 1 WHERE id = 2;").is_err());
    drop(old);
    let store = Ledger::open(&path).unwrap();
    store.task_set_assignee(2, Some(1), 5).unwrap();
    store.task_set_state(2, TaskState::Queued, 5).unwrap();
    let open: Vec<i64> = store.open_tasks_of(1).unwrap().iter().map(|task| task.id).collect();
    assert_eq!(open, [1, 2]);
}

/// The owner's installed build is of layout 28, where several members may share a role and
/// tier: brought up, every member keeps who it is and gets its role as its list of roles,
/// none is a backup or has left, two that share a slot are both there, and its tasks and
/// messages are as they were.
#[test]
fn a_store_of_layout_28_brought_up_keeps_its_team_and_two_members_of_one_slot_as_they_were() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 28);
    let old = Connection::open(&path).unwrap();
    old.execute_batch(
        "UPDATE members SET tier = 'standard' WHERE id = 1;
         INSERT INTO members (id, project_id, name, role, harness, model, args, pass, created_at_ms, tier, effort, model_name)
           VALUES (2, 1, 'w2', 'worker', 'codex', 'gpt-x', '[]', 'p-2', 2, 'standard', 'high', 'gpt-x'),
                  (3, 1, 'lead1', 'lead', 'pi', NULL, '[]', 'p-3', 3, NULL, NULL, NULL),
                  (4, 1, 'r1', 'reviewer', 'pi', NULL, '[\"--x\"]', 'p-4', 4, 'complex', NULL, NULL);
         INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms, given_by, route_role, route_tier, first_given_to)
           VALUES (4, 1, 'By tier', 'As said.', 'queued', 2, 4, 4, 3, 'worker', 'standard', 2),
                  (5, 1, 'Waits', '', 'lined', NULL, 5, 5, 3, 'reviewer', 'light', 0);
         INSERT INTO messages (project_id, to_member, from_member, task_id, kind, body, created_at_ms) VALUES (1, 2, 3, 4, 'task', 'T-4: By tier', 4);",
    )
    .unwrap();
    drop(old);
    let store = Ledger::open(&path).unwrap();
    let members = store.members(1).unwrap();
    let shown: Vec<String> =
        members.iter().map(|m| format!("{} {:?} {:?} {:?}", m.name, m.role, m.roles, m.tier)).collect();
    assert_eq!(
        shown,
        [
            "w1 Worker [Worker] Some(Standard)",
            "w2 Worker [Worker] Some(Standard)",
            "lead1 Lead [Lead] None",
            "r1 Reviewer [Reviewer] Some(Complex)",
        ]
    );
    assert!(members.iter().all(|m| !m.left), "nobody has left");
    let w2 = &members[1];
    assert_eq!(
        (w2.harness.as_str(), w2.model.as_deref(), w2.effort.as_deref(), w2.pass.as_str()),
        ("codex", Some("gpt-x"), Some("high"), "p-2")
    );
    assert_eq!(members[3].args, ["--x"]);
    // Its tasks as they were: the one given by tier to w2, the one waiting for a light reviewer.
    let by_tier = store.task(4).unwrap().unwrap();
    assert_eq!(
        (by_tier.state, by_tier.assignee, by_tier.given_by, by_tier.first_given_to),
        (TaskState::Queued, Some(2), Some(3), Some(2))
    );
    assert_eq!(by_tier.route, Some(Route { role: MemberRole::Worker, tier: Some(Tier::Standard), asked: None }));
    let waits = store.task(5).unwrap().unwrap();
    assert_eq!(
        (waits.state, waits.assignee, waits.route.map(|r| (r.role, r.tier))),
        (TaskState::Lined, None, Some((MemberRole::Reviewer, Some(Tier::Light))))
    );
    assert_eq!(store.unread_for_member(2).unwrap().iter().map(|m| m.task_id).collect::<Vec<_>>(), [Some(4)]);
    assert_eq!(store.tasks(1).unwrap().len(), 5);
}

#[test]
fn every_kept_layout_brought_up_is_the_layout_a_new_store_has() {
    let tmp = tempfile::tempdir().unwrap();
    let fresh = Ledger::in_memory().unwrap();
    let want = layout_of(&fresh.conn());
    assert_eq!(
        UPGRADES.len(),
        usize::try_from(SCHEMA_VERSION - KEPT_FROM).unwrap(),
        "one upgrade a layout since the first kept"
    );
    for version in KEPT_FROM..SCHEMA_VERSION {
        let path = tmp.path().join(format!("board-{version}.sqlite3"));
        a_store_of_layout(&path, version);
        // Beside w1, whose own hands are off, a Chief whose own hands are on (`SC-01`), in the
        // layouts that had them: up to 42.
        let chief = if version < 43 {
            "INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, own_hands)
             VALUES (2, 1, 'chief', 'chief', 'pi', '[]', 'p-2', 2, 1)"
        } else {
            "INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
             VALUES (2, 1, 'chief', 'chief', 'pi', '[]', 'p-2', 2)"
        };
        Connection::open(&path).unwrap().execute(chief, []).unwrap();
        let store = Ledger::open(&path).unwrap();
        assert_eq!(layout_of(&store.conn()), want, "layout {version} brought up");
        let team: Vec<_> = store.members(1).unwrap().into_iter().map(|m| (m.name, m.role, m.pass)).collect();
        let was = |name: &str, role, pass: &str| (name.to_owned(), role, pass.to_owned());
        assert_eq!(
            team,
            [was("w1", MemberRole::Worker, "p-1"), was("chief", MemberRole::Chief, "p-2")],
            "layout {version} brought up"
        );
        assert_eq!(store.tasks(1).unwrap().len(), 3, "layout {version} brought up");
    }
    // Layout 26 as its second build made it.
    let path = tmp.path().join("board-26-e930be0.sqlite3");
    a_store_of_layout_file(&path, 26, "26-e930be0");
    let store = Ledger::open(&path).unwrap();
    assert_eq!(layout_of(&store.conn()), want, "layout 26 of e930be0 brought up");
}

/// Every row of every table, the store's counters (`sqlite_sequence`) with them, in rowid order:
/// all but `host_generation`, which each open moves on.
fn rows_of(conn: &Connection) -> Vec<(String, Vec<Vec<rusqlite::types::Value>>)> {
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name != 'host_generation' ORDER BY name")
        .unwrap()
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    tables
        .into_iter()
        .map(|table| {
            let mut rows = conn.prepare(&format!("SELECT * FROM {table} ORDER BY rowid")).unwrap();
            let width = rows.column_count();
            let rows = rows
                .query_map([], |row| (0..width).map(|at| row.get(at)).collect())
                .unwrap()
                .map(Result::unwrap)
                .collect();
            (table, rows)
        })
        .collect()
}

/// Two boards with a row in every table layout 39 has, as it and the layouts after it take them. A
/// Chief's own hands are on, and off in the other; both as every layout before 43 kept them.
/// Written with foreign keys on, so that every row points at one there. What an open of the store
/// sets right (guarded hand-overs, pending receipts) is left out: it is not the upgrade's.
const A_ROW_IN_EVERY_TABLE: &str = r#"
    PRAGMA foreign_keys = ON;
    BEGIN;
    INSERT INTO projects (id, slug, name, dir, created_at_ms, description, specs_on, specs_folder, specs_variant) VALUES
      (1, 'alpha', 'Alpha', '/work/shared', 10, 'The first board', 1, 'design', 'tdd'),
      (4, 'beta', 'Beta', '/work/beta', 11, NULL, NULL, NULL, NULL);
    INSERT INTO members (id, project_id, name, role, harness, model, args, pass, created_at_ms, stopped, own_hands,
                         tier, effort, model_name, roles, backup_of, left_at_ms) VALUES
      (1, 1, 'chief', 'chief', 'claude', 'opus', '[]', 'p-chief', 20, 0, 1, NULL, 'high', 'Opus', '["chief"]', NULL, NULL),
      (2, 1, 'w1', 'worker', 'pi', NULL, '["--x"]', 'p-w1', 21, 0, 0, 'standard', NULL, NULL, '["worker"]', NULL, NULL),
      (3, 1, 'w1-backup', 'worker', 'codex', NULL, '[]', 'p-w1-backup', 22, 0, 0, 'standard', NULL, NULL, '[]', 2, NULL),
      (4, 1, 'lead1', 'lead', 'pi', NULL, '[]', 'p-lead1', 23, 1, 0, NULL, NULL, NULL, '["lead"]', NULL, 30),
      (5, 1, 'counsel', 'counsel', 'pi', NULL, '[]', 'p-counsel', 24, 0, 0, NULL, NULL, NULL, '["counsel"]', NULL, NULL),
      (6, 4, 'chief', 'chief', 'pi', NULL, '[]', 'p-beta-chief', 25, 0, 0, NULL, NULL, NULL, '["chief"]', NULL, NULL);
    INSERT INTO tasks (id, project_id, title, brief, state, assignee, result, nudged, created_at_ms, updated_at_ms, told,
                       said, given_by, checked, checked_by, lined_seq, first_given_to, route_role, route_tier,
                       route_asked, parent_feature_id, continue_from_task_id) VALUES
      (1, 1, 'Feature', 'Build it', 'working', 4, NULL, 0, 40, 41, 0, NULL, 1, NULL, 0, 0, 4, 'lead', NULL, NULL, NULL, NULL),
      (2, 1, 'Part one', 'Do one', 'finished', 2, 'done', 1, 42, 43, 1, 'said so', 4, 'verified', 1, 0, 2, 'worker',
       'standard', 'complex', 1, NULL),
      (3, 1, 'Part two', 'Do two', 'lined', 2, NULL, 0, 44, 44, 0, NULL, 4, NULL, 0, 7, 2, 'worker', 'standard', NULL, 1, 2),
      (5, 4, 'Beta task', 'Elsewhere', 'working', 6, NULL, 0, 45, 45, 0, NULL, 0, NULL, 0, 0, 6, NULL, NULL, NULL, NULL, NULL);
    INSERT INTO task_dependencies (task_id, needs_task_id) VALUES (3, 2);
    INSERT INTO messages (id, project_id, to_member, from_member, from_board, task_id, kind, body, reply_to, created_at_ms,
                          read_at_ms, said_unreached, withheld, revision) VALUES
      (1, 1, 1, NULL, 0, NULL, 'note', 'From the person.', NULL, 50, 51, 0, 0, 0),
      (2, 1, 2, 4, 0, 2, 'task', 'T-2: Part one', NULL, 52, 53, 0, 0, 0),
      (3, 1, 4, 2, 0, 2, 'question', 'How?', 2, 54, NULL, 1, 0, 0),
      (4, 1, 1, 5, 0, NULL, 'note', 'A draft for the Chief.', NULL, 55, NULL, 0, 3, 1),
      (5, 1, 1, 2, 0, NULL, 'result', 'T-9: Deleted under alpha.30', NULL, 57, 58, 0, 0, 0),
      (7, 4, 6, NULL, 1, 5, 'task', 'T-5: Beta task', NULL, 56, NULL, 0, 0, 0);
    INSERT INTO conversations (member_id, task_id, harness, name, began_at_ms, launched_model, launched_effort,
                               launched_at_ms) VALUES
      (1, 0, 'claude', 'conv-chief', 60, 'opus', 'high', 61),
      (2, 2, 'pi', 'conv-w1-t2', 62, NULL, NULL, NULL),
      (6, 0, 'pi', 'conv-beta-chief', 63, NULL, NULL, NULL);
    INSERT INTO earlier_conversations (id, member_id, harness, name, model, effort, began_at_ms, ended_at_ms, cut,
                                       task_id) VALUES
      (1, 1, 'codex', 'old-chief', 'gpt', 'medium', 10, 59, 1, NULL),
      (2, 4, 'pi', 'old-lead', NULL, NULL, 11, 58, 0, 1);
    INSERT INTO turns_under_way (member_id, began_at_ms, read_message, cut_by) VALUES (1, 70, 1, 0);
    INSERT INTO switches (member_id, harness, model, effort, model_name, asked_at_ms, swap, why, skip_history) VALUES
      (4, 'claude', 'sonnet', 'low', 'Sonnet', 71, 1, 'quota', 0);
    INSERT INTO member_processes (member_id, boot, pid, unique_id, version, closed, terminal) VALUES
      (1, 'boot-1', 4242, 99, 1, 0, 7);
    INSERT INTO said (id, member_id, harness, conversation, place, who, text, at_ms, copied_at_ms) VALUES
      (1, 1, 'claude', 'conv-chief', 0, 'person', 'Build it.', 72, 73),
      (2, 1, 'claude', 'conv-chief', NULL, 'agent', 'On it.', NULL, 74);
    INSERT INTO said_copies (member_id, harness, conversation, copied_at_ms, missing) VALUES
      (1, 'claude', 'conv-chief', 74, NULL);
    INSERT INTO stop_protections (id, member_id, task_id, pane_id, run_gen, host_open, stage_id, proven_at_ms) VALUES
      (1, 2, 3, 'pane-1', 3, 0, 1, 80);
    INSERT INTO pending_handoffs (stage_id, task_id, from_member, to_member, why, created_at_ms, after_turn, asked_by,
                                  protection_id, guarded, blocked) VALUES
      (1, 3, 2, 3, 'quota', 81, 1, NULL, 1, 0, 0);
    INSERT INTO operation_receipts (caller_scope, op_id, request_digest, reply_json, interrupted_json, created_at_ms,
                                    state, stage_id) VALUES
      ('person', 'op-1', 'digest', '{"ok":true}', NULL, 82, 'final', NULL);
    INSERT INTO refusals (member_id, task_id, kind, heading, at_ms, provider_reset_ms, coverage, held_why, why_task_id,
                          to_member_id, moved_by, told, stage_id) VALUES
      (2, 3, 'usage', 'Limit reached', 83, 90, 'held', 'no_backup', NULL, NULL, NULL, 0, NULL),
      (2, NULL, 'credit', 'Out of credit', 84, NULL, 'swapped', NULL, NULL, 3, 0, 1, NULL);
    INSERT INTO member_cooldowns (member_id, until_ms, reason) VALUES (3, 999, 'quota reached: provider');
    INSERT INTO run_grants (token, member_id, task_id, run_gen, created_at_ms, revoked_at_ms) VALUES
      ('grant-w1', 2, 2, 3, 85, NULL),
      ('grant-beta', 6, 5, 1, 86, 87);
    INSERT INTO app_settings (key, value) VALUES
      ('specs', '{"on":true,"folder":null,"variant":null}'),
      ('global_rules', '{"v":1,"all":"Be brief."}');
    COMMIT;"#;

/// Rows of a store before layout 42, as that layout has them: no task's outcome said, no
/// process's task known, and none said to be left alone.
fn as_layout_42(
    mut rows: Vec<(String, Vec<Vec<rusqlite::types::Value>>)>,
) -> Vec<(String, Vec<Vec<rusqlite::types::Value>>)> {
    use rusqlite::types::Value;
    for (table, rows) in &mut rows {
        let new: &[Value] = match table.as_str() {
            "tasks" => &[Value::Null],
            "member_processes" => &[Value::Null, Value::Integer(0)],
            _ => &[],
        };
        rows.iter_mut().for_each(|row| row.extend_from_slice(new));
    }
    rows
}

/// Rows of a store before layout 43, as that layout has them: no `own_hands` of a member.
fn as_layout_43(
    mut rows: Vec<(String, Vec<Vec<rusqlite::types::Value>>)>,
) -> Vec<(String, Vec<Vec<rusqlite::types::Value>>)> {
    // Where `members.own_hands` was among the columns of every layout from 21 to 42.
    const OWN_HANDS: usize = 10;
    let (_, members) = rows.iter_mut().find(|(table, _)| table == "members").unwrap();
    for member in members {
        member.remove(OWN_HANDS);
    }
    rows
}

/// Rows of a store before layout 44, as that layout has them: no project archived.
fn as_layout_44(
    mut rows: Vec<(String, Vec<Vec<rusqlite::types::Value>>)>,
) -> Vec<(String, Vec<Vec<rusqlite::types::Value>>)> {
    let (_, projects) = rows.iter_mut().find(|(table, _)| table == "projects").unwrap();
    projects.iter_mut().for_each(|project| project.push(rusqlite::types::Value::Null));
    rows
}

/// Rows of a store before layout 45, as that layout has them: pre-upgrade tasks have `blind = NULL`,
/// pre-upgrade messages have `subject_member_id = NULL`, and `project_memory` / `task_checks` begin empty.
fn as_layout_45(
    mut rows: Vec<(String, Vec<Vec<rusqlite::types::Value>>)>,
) -> Vec<(String, Vec<Vec<rusqlite::types::Value>>)> {
    let (_, tasks) = rows.iter_mut().find(|(table, _)| table == "tasks").unwrap();
    tasks.iter_mut().for_each(|task| task.push(rusqlite::types::Value::Null));
    let (_, messages) = rows.iter_mut().find(|(table, _)| table == "messages").unwrap();
    messages.iter_mut().for_each(|msg| msg.push(rusqlite::types::Value::Null));
    rows.push(("project_memory".to_owned(), Vec::new()));
    rows.push(("task_checks".to_owned(), Vec::new()));
    rows.sort_by(|(one, _), (other, _)| one.cmp(other));
    rows
}

/// Rows of a store before layout 46, as that layout has them: existing `project_memory` rows gain
/// `(source_cancelled = 0, withdrawn_at_ms = NULL, withdrawn_by_name = NULL, withdrawn_by_role = NULL)`
/// and the four Native Specs tables begin empty.
fn as_layout_46(
    mut rows: Vec<(String, Vec<Vec<rusqlite::types::Value>>)>,
) -> Vec<(String, Vec<Vec<rusqlite::types::Value>>)> {
    use rusqlite::types::Value;
    if let Some((_, memory_rows)) = rows.iter_mut().find(|(table, _)| table == "project_memory") {
        for row in memory_rows {
            row.extend_from_slice(&[Value::Integer(0), Value::Null, Value::Null, Value::Null]);
        }
    }
    for table in ["project_specs", "spec_criteria", "spec_memory_links", "spec_task_links"] {
        rows.push((table.to_owned(), Vec::new()));
    }
    rows.sort_by(|(one, _), (other, _)| one.cmp(other));
    rows
}

/// Check the departure time of the only retired fixture member separately from the fixed rows.
fn retirement_rows(conn: &Connection) -> Vec<(String, Vec<Vec<rusqlite::types::Value>>)> {
    use rusqlite::types::Value;
    let mut rows = rows_of(conn);
    for (_, members) in rows.iter_mut().filter(|(table, _)| table == "members") {
        for member in members.iter_mut().filter(|row| row[2] == Value::Text("w1-backup".into())) {
            assert!(matches!(member[14], Value::Integer(ms) if ms > 0));
            member[14] = Value::Integer(-1);
        }
    }
    rows
}

/// Rows of a store before layout 47, as that layout has them (`upgrades/47.sql`): a backup is a
/// departed member, with its member's roles and tier, and no member names another as its own;
/// each member on the team whose exhaustion was unresolved is blocked as of its latest refusal
/// (held, moving, blocked or moved on it; a seat exchange on the backup still that seat's), with
/// its work still in hand; moves and exchanges are kept as provenance, and refusals are gone; the
/// board's own stages are gone, their pending replies finished as interrupted; the person is told
/// once of each exchange asked for and not made, and no exchange is kept; and a rest a build before
/// layout 38 wrote for a refusal is gone.
fn as_layout_47(
    mut rows: Vec<(String, Vec<Vec<rusqlite::types::Value>>)>,
) -> Vec<(String, Vec<Vec<rusqlite::types::Value>>)> {
    use rusqlite::types::Value;
    let table = |rows: &[(String, Vec<Vec<Value>>)], name: &str| -> Vec<Vec<Value>> {
        rows.iter().find(|(table, _)| table == name).map(|(_, rows)| rows.clone()).unwrap_or_default()
    };
    let int = |value: &Value| match value {
        Value::Integer(n) => Some(*n),
        _ => None,
    };
    let text = |value: &Value| match value {
        Value::Text(text) => text.clone(),
        _ => String::new(),
    };
    // members: id 0, role 3, tier 10, roles 13, backup_of 14, left_at_ms 15. tasks: id 0, state 4,
    // assignee 5. refusals: member_id 0, task_id 1, kind 2, heading 3, at_ms 4, provider_reset_ms 5,
    // coverage 6, held_why 7, to_member_id 9, moved_by 10, told 11.
    let members = table(&rows, "members");
    let tasks = table(&rows, "tasks");
    let mut refusals = table(&rows, "refusals");
    refusals.sort_by_key(|r| (int(&r[4]), int(&r[0]), int(&r[1])));
    let on_team = |member: i64| {
        members.iter().any(|m| int(&m[0]) == Some(member) && m[14] == Value::Null && m[15] == Value::Null)
    };
    let state_of = |task: &Value, member: i64| {
        let held = tasks.iter().find(|t| t[0] == *task && int(&t[5]) == Some(member))?;
        Some(text(&held[4]))
    };
    let coverage = |r: &Vec<Value>| text(&r[6]);
    let active = |r: &Vec<Value>| ["held", "moving", "blocked"].contains(&coverage(r).as_str());
    let provenance: Vec<Vec<Value>> = refusals
        .iter()
        .filter(|r| ["moved", "swapped"].contains(&coverage(r).as_str()))
        .enumerate()
        .map(|(at, r)| {
            let mut row = vec![Value::Integer(at as i64 + 1)];
            row.extend_from_slice(&r[0..6]);
            row.extend([r[6].clone(), r[9].clone(), r[10].clone(), Value::Null]);
            row
        })
        .collect();
    // Each member's exhaustion: (member, at_ms, task_id, its refusal, told).
    let mut exhaustion: Vec<(i64, Vec<Value>, Value)> = Vec::new();
    for r in &refusals {
        let member = match coverage(r).as_str() {
            "swapped" => match members.iter().find(|b| b[0] == r[9] && b[14] == r[0]) {
                Some(secondary) => int(&secondary[0]).unwrap(),
                None => continue,
            },
            _ => int(&r[0]).unwrap(),
        };
        let told = if coverage(r) == "swapped" { Value::Integer(0) } else { r[11].clone() };
        if on_team(member) {
            exhaustion.push((member, r.clone(), told));
        }
    }
    let mut blocked: Vec<i64> = exhaustion.iter().map(|(member, ..)| *member).collect();
    blocked.sort_unstable();
    blocked.dedup();
    let mut blocks = Vec::new();
    let mut held = Vec::new();
    for (at, member) in blocked.iter().enumerate() {
        let incident = at as i64 + 1;
        let own: Vec<_> = exhaustion.iter().filter(|(m, ..)| m == member).collect();
        let latest = own.iter().max_by_key(|(_, r, _)| (int(&r[4]), int(&r[1]))).unwrap();
        let first = own.iter().filter_map(|(_, r, _)| int(&r[4])).min().unwrap();
        let told = own.iter().filter_map(|(.., told)| int(told)).max().unwrap();
        let mut work: Vec<(i64, i64, Value, bool)> = Vec::new();
        for (_, r, _) in own.iter().filter(|(_, r, _)| active(r)) {
            let Some(state) = state_of(&r[1], *member) else { continue };
            if !["queued", "working", "waiting", "done"].contains(&state.as_str()) {
                continue;
            }
            let unmade = text(&r[7]) == "move_not_committed" || coverage(r) != "held";
            work.push((
                int(&r[4]).unwrap(),
                int(&r[1]).unwrap(),
                if unmade { r[9].clone() } else { Value::Null },
                state != "done",
            ));
        }
        work.sort_by_key(|(at, task, ..)| (*at, *task));
        let target =
            work.iter().find(|(.., eligible)| *eligible).map_or(Value::Null, |(_, task, ..)| Value::Integer(*task));
        let r = &latest.1;
        blocks.push(vec![
            Value::Integer(incident),
            Value::Integer(*member),
            r[2].clone(),
            r[3].clone(),
            Value::Integer(first),
            r[4].clone(),
            r[5].clone(),
            Value::Integer(told),
            target,
            Value::Integer(0),
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
            Value::Null,
        ]);
        for (at, task, unmade, _) in work {
            held.push(vec![Value::Integer(incident), Value::Integer(task), Value::Integer(at), unmade]);
        }
    }
    let stages = table(&rows, "pending_handoffs");
    // stage_id 0, asked_by 7, guarded 9.
    let boards: Vec<Value> =
        stages.iter().filter(|h| h[7] == Value::Null || int(&h[9]) == Some(0)).map(|h| h[0].clone()).collect();
    for (name, rows) in &mut rows {
        match name.as_str() {
            "projects" => rows.iter_mut().for_each(|p| p.push(Value::Integer(1))),
            "members" => {
                let primaries = rows.clone();
                for member in rows.iter_mut() {
                    if let Some(of) = primaries.iter().find(|m| m[0] == member[14]) {
                        member[3] = of[3].clone();
                        member[10] = of[10].clone();
                        member[13] = of[13].clone();
                        // A variable migration timestamp is matched by retirement_rows.
                        if member[15] == Value::Null {
                            member[15] = Value::Integer(-1);
                        }
                    }
                    member.remove(14);
                }
            }
            "switches" => {
                // swap 6, why 7: the fixtures hold no exchange asked for and not made.
                assert!(rows.iter().all(|switch| int(&switch[6]) == Some(0) || switch[7] != Value::Null));
                rows.retain(|switch| int(&switch[6]) == Some(0) && switch[7] == Value::Null);
                rows.iter_mut().for_each(|switch| {
                    switch.drain(6..8);
                });
            }
            "pending_handoffs" => {
                rows.retain(|h| !boards.contains(&h[0]));
                rows.iter_mut().for_each(|h| {
                    h.remove(9);
                });
            }
            "operation_receipts" => {
                // reply_json 3, interrupted_json 4, state 6, stage_id 7.
                for receipt in rows.iter_mut().filter(|r| boards.contains(&r[7])) {
                    receipt[3] = receipt[4].clone();
                    receipt[4] = Value::Null;
                    receipt[6] = Value::Text("final".to_owned());
                    receipt[7] = Value::Null;
                }
            }
            "member_cooldowns" => rows.retain(|rest| !crate::migrate::quota_history(&text(&rest[2]))),
            // The upgrade's inserts count what they wrote, none too.
            "sqlite_sequence" => {
                rows.push(vec![Value::Text("refusal_provenance".to_owned()), Value::Integer(provenance.len() as i64)]);
                rows.push(vec![Value::Text("member_blocks".to_owned()), Value::Integer(blocks.len() as i64)]);
                if !rows.iter().any(|row| row[0] == Value::Text("messages".to_owned())) {
                    rows.push(vec![Value::Text("messages".to_owned()), Value::Integer(0)]);
                }
            }
            _ => {}
        }
    }
    rows.retain(|(table, _)| table != "refusals");
    rows.push(("member_blocks".to_owned(), blocks));
    rows.push(("member_block_tasks".to_owned(), held));
    rows.push(("refusal_provenance".to_owned(), provenance));
    rows.sort_by(|(one, _), (other, _)| one.cmp(other));
    rows
}

/// A store of layout 39 (alpha.30) with rows in every table, brought up: each row is there
/// as it was, ids, keys and counters with it; every child still points at `projects`; and the
/// folder of a project may hold another, while a short name stays its project's own (`MPSF-01`).
#[test]
fn a_populated_store_of_layout_39_brought_up_keeps_every_row_and_lets_projects_share_a_folder() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(concat!(include_str!("../layouts/39.sql"), "PRAGMA user_version = 39;")).unwrap();
    conn.execute_batch(A_ROW_IN_EVERY_TABLE).unwrap();
    let before = rows_of(&conn);
    let empty: Vec<&str> = before.iter().filter(|(_, rows)| rows.is_empty()).map(|(table, _)| table.as_str()).collect();
    assert!(empty.is_empty(), "every table holds a row before: {empty:?}");
    drop(conn);

    let store = Ledger::open(&path).unwrap();
    {
        let conn = store.conn();
        let pragma = |name: &str| conn.query_row(&format!("PRAGMA {name}"), [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!((pragma("user_version"), pragma("foreign_keys")), (SCHEMA_VERSION, 1));
        assert_eq!(SCHEMA_VERSION, 47);
        assert_eq!(conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
        assert_eq!(integrity, "ok");
        // Each with the task it was about once deleted (`archived_task_id`) last: none, as no
        // task of these was deleted since layout 40 began. One deleted before (m-5, `T-9:`
        // in its text) is not guessed.
        let mut kept = before.clone();
        for (table, rows) in &mut kept {
            if table == "messages" || table == "earlier_conversations" {
                rows.iter_mut().for_each(|row| row.push(rusqlite::types::Value::Null));
            }
        }
        kept = as_layout_47(as_layout_46(as_layout_45(as_layout_44(as_layout_43(as_layout_42(kept))))));
        // `reminders` came with layout 41: no reminder stood before it.
        kept.push(("reminders".to_owned(), Vec::new()));
        kept.sort_by(|(one, _), (other, _)| one.cmp(other));
        assert_eq!(retirement_rows(&conn), kept, "every row, its id and its every value kept");
        assert_eq!(layout_of(&conn), layout_of(&Ledger::in_memory().unwrap().conn()));
        // Every child points at `projects`, and nothing in the store names the table it was
        // made again as.
        for child in ["members", "tasks", "messages"] {
            let parents: Vec<(String, String)> = conn
                .prepare(&format!("PRAGMA foreign_key_list({child})"))
                .unwrap()
                .query_map([], |row| Ok((row.get(2)?, row.get(3)?)))
                .unwrap()
                .map(Result::unwrap)
                .collect();
            assert!(parents.contains(&("projects".to_owned(), "project_id".to_owned())), "{child}: {parents:?}");
        }
        let named: i64 = conn
            .query_row("SELECT COUNT(*) FROM sqlite_master WHERE sql LIKE '%projects_new%'", [], |row| row.get(0))
            .unwrap();
        assert_eq!(named, 0);
        // The table is the one a new store makes, constraints and all: as SQLite wrote it, but for
        // where a column added since (`archived_at_ms`, layout 44) puts its spaces.
        let made = |conn: &Connection| -> String {
            let sql: String =
                conn.query_row("SELECT sql FROM sqlite_master WHERE name = 'projects'", [], |row| row.get(0)).unwrap();
            let words = sql.replace('"', "").split_whitespace().collect::<Vec<_>>().join(" ");
            words.replace(" ,", ",").replace("( ", "(").replace(" )", ")")
        };
        assert_eq!(made(&conn), made(&Ledger::in_memory().unwrap().conn()));
        assert!(conn.execute("UPDATE projects SET specs_variant = 'bogus' WHERE id = 4", []).is_err());
    }
    assert_eq!(store.host_open(), 1);
    let health = inspect_readonly(&path).unwrap();
    assert_eq!((health.schema_version, health.integrity_ok, health.projects_count), (SCHEMA_VERSION, true, 2));

    // A board of one project reads as it did: its team without the member that left.
    let alpha = store.project_by_slug("alpha").unwrap().unwrap();
    assert_eq!(
        (alpha.id, alpha.dir.as_str(), alpha.description.as_deref()),
        (1, "/work/shared", Some("The first board"))
    );
    assert_eq!((alpha.specs_on, alpha.specs_folder.as_deref()), (Some(true), Some("design")));
    assert_eq!(
        store.members(1).unwrap().iter().map(|m| (m.id, m.name.as_str())).collect::<Vec<_>>(),
        [(1, "chief"), (2, "w1"), (5, "counsel")]
    );
    assert!(store.member_by_pass("p-w1-backup").unwrap().is_none());
    assert!(store.member(3).unwrap().unwrap().left);
    // w1's refusal holding its work blocks it; its lined task is in no one's hand, so not held.
    let block = store.member_block(2).unwrap().unwrap();
    assert_eq!((block.incident, block.kind, block.heading.as_str()), (1, RefusalKind::Usage, "Limit reached"));
    assert_eq!((block.task_id, block.provider_reset_ms, block.scheduled, block.attempt), (None, Some(90), None, None));
    assert!(block.tasks.is_empty());
    // The exchange remains in history, but there is no block on a departed member.
    assert!(store.member_block(3).unwrap().is_none());
    let provenance = store.refusal_provenance_in_project(1).unwrap();
    assert_eq!(provenance.len(), 1);
    assert_eq!(
        (provenance[0].member_id, provenance[0].resolution, provenance[0].to_member_id),
        (2, Resolution::Swapped, Some(3))
    );
    assert_eq!(store.tasks(1).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), [1, 2, 3]);
    let part_two = store.task(3).unwrap().unwrap();
    assert_eq!((part_two.parent_feature_id, part_two.continue_from_task_id), (Some(1), Some(2)));
    assert_eq!(store.task_dependencies_of(3).unwrap(), [2]);
    let question = store.messages_of(1).unwrap().into_iter().find(|m| m.id == 3).unwrap();
    assert_eq!(question.reply_to, Some(2));
    assert_eq!(store.history_message(5).unwrap().unwrap().task_id, None, "no task guessed from its text");
    assert_eq!(store.earlier_conversations(4).unwrap().len(), 1);
    assert_eq!(store.app_specs().unwrap(), cf_proto::AppSpecs { on: true, folder: None, variant: None });
    assert_eq!(store.global_rules().unwrap().all, "Be brief.");

    // A task deleted now keeps what was about it for its history (`archived_task_id`): T-2's
    // messages, and the lead's earlier conversation of T-1; read raw, they are of no task.
    store.task_delete(2, 200).unwrap();
    store.task_delete(1, 200).unwrap();
    for id in [2, 3] {
        assert_eq!(store.history_message(id).unwrap().unwrap().task_id, Some(2), "m-{id}");
        assert_eq!(store.message(id).unwrap().unwrap().task_id, None, "m-{id}");
    }
    assert_eq!(store.history_page(1, Some(2), None, 10).unwrap().iter().map(|m| m.id).collect::<Vec<_>>(), [3, 2]);
    assert_eq!(store.history_message(5).unwrap().unwrap().task_id, None, "still none guessed");
    assert_eq!(store.history_earlier_conversations(4).unwrap()[0].task_id, Some(1));
    assert_eq!(store.earlier_conversations(4).unwrap()[0].task_id, None);
    {
        let conn = store.conn();
        assert_eq!(conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
    }

    // The folder of a project now holds another, with its own short name and a Chief of the
    // same name; a short name is still its project's alone.
    let twin = store.project_add("alpha-2", "Alpha again", "/work/shared", 100).unwrap();
    assert_eq!((twin.id, twin.dir.as_str()), (5, "/work/shared"));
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
    // Taking one board away leaves the other in its folder, and the third, as they were.
    store.project_remove(1).unwrap();
    assert_eq!(store.projects().unwrap().iter().map(|p| p.id).collect::<Vec<_>>(), [4, 5]);
    assert_eq!(store.members(twin.id).unwrap(), std::slice::from_ref(&twin_chief));
    assert_eq!(
        store.tasks(twin.id).unwrap().iter().map(|t| (t.id, t.title.as_str())).collect::<Vec<_>>(),
        [(twin_task.id, "Twin task")]
    );
    assert_eq!(store.messages_of(twin.id).unwrap(), std::slice::from_ref(&twin_note));
    assert_eq!(store.unread_for_member(twin_chief.id).unwrap(), [twin_note]);
    assert_eq!(store.members(4).unwrap().iter().map(|m| m.pass.as_str()).collect::<Vec<_>>(), ["p-beta-chief"]);
    assert_eq!(store.tasks(4).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), [5]);
    assert_eq!(store.messages_of(4).unwrap().iter().map(|m| m.id).collect::<Vec<_>>(), [7]);
    let conn = store.conn();
    let column = |sql: &str| -> Vec<String> {
        conn.prepare(sql).unwrap().query_map([], |row| row.get(0)).unwrap().map(Result::unwrap).collect()
    };
    for table in ["members", "tasks", "messages"] {
        assert!(column(&format!("SELECT id FROM {table} WHERE project_id = 1")).is_empty(), "{table}");
    }
    // What hung off its members and tasks went with them.
    assert_eq!(column("SELECT token FROM run_grants"), ["grant-beta"]);
    assert_eq!(column("SELECT name FROM conversations"), ["conv-beta-chief"]);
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

/// A store whose row points at none is not brought up: the open is refused, naming the row, and
/// the store stays of its layout as it was. Once the row is put right, it is brought up.
#[test]
fn a_store_whose_row_points_at_none_is_not_brought_up_and_stays_as_it_was() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 39);
    let conn = Connection::open(&path).unwrap();
    // Written past the keys, as no build of the board writes it.
    conn.execute_batch(
        "PRAGMA foreign_keys = OFF;
         INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
           VALUES (9, 99, 'lost', 'worker', 'pi', '[]', 'p-lost', 1);",
    )
    .unwrap();
    drop(conn);
    match Ledger::open(&path).err() {
        Some(LedgerError::Unknown(why)) => assert!(why.contains("members row 9 → projects"), "{why}"),
        other => panic!("{other:?}"),
    }
    let conn = Connection::open(&path).unwrap();
    assert_eq!(conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), 39);
    let made_again: i64 = conn
        .query_row("SELECT COUNT(*) FROM sqlite_master WHERE sql LIKE '%projects_new%'", [], |row| row.get(0))
        .unwrap();
    assert_eq!(made_again, 0);
    // Its folder is still one project's alone, as layout 39 has it.
    assert!(conn
        .execute("INSERT INTO projects (slug, name, dir, created_at_ms) VALUES ('twin', 'Twin', '/work/kept', 2)", [])
        .is_err());
    conn.execute("DELETE FROM members WHERE id = 9", []).unwrap();
    drop(conn);
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.project_add("twin", "Twin", "/work/kept", 2).unwrap().dir, "/work/kept");
}

/// A store of either build of layout 26, with messages of every kind it could hold: none
/// needed approval, one approved, one waiting for approval, one declined, and (the second
/// build) a hand-over a later Switch replaced. Brought up, each is there as it was written;
/// what waited is brought, what was declined or replaced is kept and never brought.
#[test]
fn a_store_of_either_build_of_layout_26_is_brought_up_with_its_messages_intact() {
    for (file, replaced) in [("26", false), ("26-e930be0", true)] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        a_store_of_layout_file(&path, 26, file);
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms) VALUES (2, 1, 'lead1', 'lead', 'pi', '[]', 'p-2', 1);
             INSERT INTO messages (project_id, to_member, from_member, task_id, kind, body, created_at_ms, approval) VALUES
               (1, 2, NULL, NULL, 'note', 'From the person.', 2, 0),
               (1, 1, 2, 1, 'task', 'Approved, and brought.', 3, 2),
               (1, 1, 2, 2, 'task', 'Waiting for approval.', 4, 1),
               (1, 1, 2, 3, 'task', 'Declined.', 5, 3);",
        )
        .unwrap();
        if replaced {
            conn.execute_batch(
                "INSERT INTO messages (project_id, to_member, from_board, kind, body, created_at_ms, superseded) VALUES
                   (1, 2, 1, 'handover', 'A hand-over replaced.', 6, 1);",
            )
            .unwrap();
        }
        let before: Vec<(i64, String)> = conn
            .prepare("SELECT id, body FROM messages ORDER BY id")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        drop(conn);
        let store = Ledger::open(&path).unwrap();
        let after: Vec<Message> = store.messages_of(1).unwrap();
        assert_eq!(after.iter().map(|m| (m.id, m.body.clone())).collect::<Vec<_>>(), before, "{file}");
        let withheld = |body: &str| after.iter().find(|m| m.body == body).unwrap().withheld;
        assert_eq!(withheld("Approved, and brought."), None, "{file}");
        assert_eq!(withheld("Waiting for approval."), None, "{file}");
        assert_eq!(withheld("Declined."), Some(Withheld::Declined), "{file}");
        if replaced {
            assert_eq!(withheld("A hand-over replaced."), Some(Withheld::Replaced));
        }
        // What waited is now brought to its member; what was declined is not.
        let unread: Vec<String> = store.unread_for_member(1).unwrap().into_iter().map(|m| m.body).collect();
        assert!(
            unread.contains(&"Waiting for approval.".to_owned()) && !unread.contains(&"Declined.".to_owned()),
            "{file}: {unread:?}"
        );
    }
}

#[test]
fn a_store_from_a_newer_consensflow_is_not_opened() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    drop(Ledger::open(&path).unwrap());
    for newer in [SCHEMA_VERSION + 1, 99] {
        Connection::open(&path).unwrap().pragma_update(None, "user_version", newer).unwrap();
        let refused = Ledger::open(&path).err().expect("a store of a newer layout was opened");
        assert!(matches!(refused, LedgerError::Newer { found, known: SCHEMA_VERSION } if found == newer));
    }
}

fn said(who: Sayer, text: &str, at_ms: Option<u64>) -> SaidLine {
    SaidLine { id: 0, who, text: text.to_owned(), at_ms }
}

/// A store with a lead, and a copy of its conversation `c1` on pi.
fn a_lead() -> (Ledger, i64) {
    let ledger = Ledger::in_memory().unwrap();
    let project = ledger.project_add("demo", "Demo", "/work/demo", 1).unwrap();
    let lead = ledger.member_add(&member(project.id, "lead1", MemberRole::Lead, "pass-l"), 1).unwrap();
    (ledger, lead.id)
}

fn copy<'a>(member_id: i64, lines: Option<&'a [SaidLine]>, from_start: bool, missing: Option<&'a str>) -> SaidCopy<'a> {
    SaidCopy { member_id, harness: "pi", conversation: "c1", lines, from_start, missing }
}

fn words(ledger: &Ledger, member_id: i64) -> Vec<String> {
    ledger.said_of(member_id).unwrap().iter().flat_map(|one| one.lines.iter().map(|line| line.text.clone())).collect()
}

#[test]
fn a_conversation_copied_again_keeps_each_line_once_a_line_said_twice_twice_and_a_reply_that_grew_grown() {
    let (ledger, lead) = a_lead();
    let first = [
        said(Sayer::Person, "Shall we call it quill?", None),
        said(Sayer::Agent, "Yes", None),
        said(Sayer::Person, "yes", None),
        said(Sayer::Person, "yes", None),
        said(Sayer::Agent, "Quill it is, with", Some(5)),
    ];
    assert_eq!(ledger.said_copy(&copy(lead, Some(&first), true, None), 10).unwrap(), 5);
    assert_eq!(ledger.said_copy(&copy(lead, Some(&first), true, None), 11).unwrap(), 0, "nothing new, nothing doubled");
    let mut grown = first.to_vec();
    grown[4].text = "Quill it is, with tests first.".to_owned();
    grown.push(said(Sayer::Person, "Good.", Some(6)));
    assert_eq!(ledger.said_copy(&copy(lead, Some(&grown), true, None), 12).unwrap(), 2);
    assert_eq!(
        words(&ledger, lead),
        ["Shall we call it quill?", "Yes", "yes", "yes", "Quill it is, with tests first.", "Good."]
    );
    let kept = ledger.said_of(lead).unwrap();
    assert_eq!((kept.len(), kept[0].copied_at_ms, kept[0].missing.as_deref()), (1, Some(12), None));
    assert_eq!(kept[0].lines[5].who, Sayer::Person);
}

#[test]
fn a_record_rewritten_or_shortened_keeps_what_was_copied_of_it_and_adds_what_it_says_now_after() {
    let (ledger, lead) = a_lead();
    let first = [said(Sayer::Person, "We decided: Postgres.", Some(1)), said(Sayer::Agent, "Noted.", Some(2))];
    ledger.said_copy(&copy(lead, Some(&first), true, None), 10).unwrap();
    // The harness rewrote its record (a conversation taken up again): a different second line.
    let rewritten = [
        said(Sayer::Person, "We decided: Postgres.", Some(1)),
        said(Sayer::Summary, "The person chose Postgres.", Some(3)),
    ];
    assert_eq!(ledger.said_copy(&copy(lead, Some(&rewritten), true, None), 11).unwrap(), 1);
    assert_eq!(words(&ledger, lead), ["We decided: Postgres.", "Noted.", "The person chose Postgres."]);
    // Shortened to its first line: nothing is lost, and a line at a freed place is new.
    ledger.said_copy(&copy(lead, Some(&rewritten[..1]), true, None), 12).unwrap();
    let after = [said(Sayer::Person, "We decided: Postgres.", Some(1)), said(Sayer::Agent, "Again.", Some(4))];
    assert_eq!(ledger.said_copy(&copy(lead, Some(&after), true, None), 13).unwrap(), 1);
    assert_eq!(words(&ledger, lead), ["We decided: Postgres.", "Noted.", "The person chose Postgres.", "Again."]);
}

/// The agent's tool calls and its reasoning are kept as such, an unreadable reasoning with
/// no words; a line whose kind a later build added is read past by this one.
#[test]
fn a_tool_call_and_reasoning_are_kept_as_such_and_a_kind_unknown_here_is_read_past() {
    let (ledger, lead) = a_lead();
    let lines = [
        said(Sayer::Person, "Read the notes.", Some(1)),
        said(Sayer::Reasoning, "", Some(2)),
        said(Sayer::Reasoning, "Read them first.", Some(3)),
        said(Sayer::Tool, "Read file_path: notes.txt", Some(4)),
        said(Sayer::Agent, "Read.", Some(5)),
    ];
    assert_eq!(ledger.said_copy(&copy(lead, Some(&lines), true, None), 10).unwrap(), 5);
    let stored = ledger.said_of(lead).unwrap();
    assert!(stored[0].lines.iter().all(|l| l.id > 0), "durable SQLite row ids populated");
    let stripped: Vec<SaidLine> = stored[0].lines.iter().map(|l| SaidLine { id: 0, ..l.clone() }).collect();
    assert_eq!(stripped, lines);
    assert_eq!(ledger.said_copy(&copy(lead, Some(&lines), true, None), 11).unwrap(), 0);
    ledger
        .conn()
        .execute(
            "INSERT INTO said (member_id, harness, conversation, place, who, text, at_ms, copied_at_ms)
             VALUES (?1, 'pi', 'c1', 5, 'a-later-kind', 'x', 6, 12)",
            [lead],
        )
        .unwrap();
    let after: Vec<SaidLine> =
        ledger.said_of(lead).unwrap()[0].lines.iter().map(|l| SaidLine { id: 0, ..l.clone() }).collect();
    assert_eq!(after, lines);
}

/// A harness that rewrites one reply in place (Muse Code keeps a message's latest words at
/// its first place), or puts a line in before others: the old words are kept once, and the
/// lines after it, the same, are not kept twice.
#[test]
fn a_reply_rewritten_in_the_middle_keeps_its_old_words_once_and_the_lines_after_it_once() {
    let (ledger, lead) = a_lead();
    let first = [
        said(Sayer::Person, "Pick a name.", Some(1)),
        said(Sayer::Agent, "Quill, I think.", Some(2)),
        said(Sayer::Person, "Agreed.", Some(3)),
        said(Sayer::Agent, "Done.", Some(4)),
    ];
    ledger.said_copy(&copy(lead, Some(&first), true, None), 10).unwrap();
    let mut rewritten = first.clone();
    rewritten[1] = said(Sayer::Agent, "Plume.", Some(5));
    assert_eq!(ledger.said_copy(&copy(lead, Some(&rewritten), true, None), 11).unwrap(), 1);
    assert_eq!(words(&ledger, lead), ["Pick a name.", "Quill, I think.", "Agreed.", "Done.", "Plume."]);
    // Copied again, nothing changes; a line put in before the others moves them, and they
    // are still kept once.
    assert_eq!(ledger.said_copy(&copy(lead, Some(&rewritten), true, None), 12).unwrap(), 0);
    let mut put_in = rewritten.to_vec();
    put_in.insert(1, said(Sayer::Summary, "The person wants a name.", Some(6)));
    assert_eq!(ledger.said_copy(&copy(lead, Some(&put_in), true, None), 13).unwrap(), 1);
    assert_eq!(
        words(&ledger, lead),
        ["Pick a name.", "Quill, I think.", "Agreed.", "Done.", "Plume.", "The person wants a name."]
    );
    assert_eq!(ledger.said_copy(&copy(lead, Some(&put_in), true, None), 14).unwrap(), 0);
}

/// A line an earlier build kept with a value masked (`BFR-09`), that the record still says, is
/// healed in place, its id and order kept; one that says something else, or is another's, or of
/// another time, is not, and is kept as it was beside the new one.
#[test]
fn a_line_kept_masked_by_an_earlier_build_is_healed_in_place_where_the_record_still_says_it() {
    let (ledger, lead) = a_lead();
    let first = [
        said(Sayer::Person, "Keep commit [masked], not 749471d.", Some(1)),
        said(Sayer::Agent, "Its id is [masked]; key [masked] gone.", Some(2)),
        said(Sayer::Agent, "Done.", Some(3)),
    ];
    ledger.said_copy(&copy(lead, Some(&first), true, None), 10).unwrap();
    let ids = |ledger: &Ledger| ledger.said_of(lead).unwrap()[0].lines.iter().map(|l| l.id).collect::<Vec<_>>();
    let before = ids(&ledger);
    let now = [
        said(Sayer::Person, "Keep commit 749471d0c3d2e1f4a5b6c7d8e9f0a1b2c3d4e5f6, not 749471d.", Some(1)),
        said(Sayer::Agent, "Its id is 019a7c2e-4b1d-7f3a; key sk-live-abc gone.", Some(2)),
        said(Sayer::Agent, "Done.", Some(3)),
    ];
    assert_eq!(ledger.said_copy(&copy(lead, Some(&now), true, None), 11).unwrap(), 2);
    assert_eq!(ids(&ledger), before, "healed in place: same rows, same order");
    let texts: Vec<String> = now.iter().map(|line| line.text.clone()).collect();
    assert_eq!(words(&ledger, lead), texts);
    assert_eq!(ledger.said_copy(&copy(lead, Some(&now), true, None), 12).unwrap(), 0);

    // Not healed: other words around the mask, another sayer, another time.
    for (kept, read) in [
        (
            said(Sayer::Person, "Keep [masked] now.", Some(1)),
            said(Sayer::Person, "Drop 749471d0c3d2e1f4a5b6c7d8e9f0a1b2c3d4e5f6 now.", Some(1)),
        ),
        (said(Sayer::Person, "Keep [masked] now.", Some(1)), said(Sayer::Agent, "Keep abc now.", Some(1))),
        (said(Sayer::Person, "Keep [masked] now.", Some(1)), said(Sayer::Person, "Keep abc now.", Some(9))),
    ] {
        let (ledger, lead) = a_lead();
        ledger.said_copy(&copy(lead, Some(std::slice::from_ref(&kept)), true, None), 10).unwrap();
        assert_eq!(ledger.said_copy(&copy(lead, Some(std::slice::from_ref(&read)), true, None), 11).unwrap(), 1);
        assert_eq!(words(&ledger, lead), [kept.text.clone(), read.text.clone()], "{read:?}");
    }
}

/// A line kept masked by an earlier build is healed in place, its id and order kept, though a
/// line before it changed its form and set the rest apart (`BFR-09`): a tool call's argument
/// kept cut short, then a person's line that names a commit. The tool call's old form is kept
/// beside its new one; the person's line is not added again at the end.
#[test]
fn a_line_kept_masked_after_a_line_that_changed_its_form_is_healed_in_place_and_not_added_again() {
    let (ledger, lead) = a_lead();
    let sha = "749471d0c3d2e1f4a5b6c7d8e9f0a1b2c3d4e5f6";
    let first = [
        said(Sayer::Tool, "Bash command: git show [masked] --stat…", Some(1)),
        said(Sayer::Person, "Ship [masked].", Some(2)),
        said(Sayer::Agent, "Done.", Some(3)),
    ];
    ledger.said_copy(&copy(lead, Some(&first), true, None), 10).unwrap();
    let ids = |ledger: &Ledger| ledger.said_of(lead).unwrap()[0].lines.iter().map(|l| l.id).collect::<Vec<_>>();
    let before = ids(&ledger);
    let now = [
        said(Sayer::Tool, &format!("Bash command: git show {sha} --stat --format=%H"), Some(1)),
        said(Sayer::Person, &format!("Ship {sha}."), Some(2)),
        said(Sayer::Agent, "Done.", Some(3)),
    ];
    // The tool call's new form added; the person's line healed.
    assert_eq!(ledger.said_copy(&copy(lead, Some(&now), true, None), 11).unwrap(), 2);
    let after = ids(&ledger);
    assert_eq!(after[..3], before[..], "the rows kept, in their order");
    assert_eq!(after.len(), 4);
    assert_eq!(
        words(&ledger, lead),
        [first[0].text.clone(), now[1].text.clone(), now[2].text.clone(), now[0].text.clone()]
    );
    assert_eq!(ledger.said_copy(&copy(lead, Some(&now), true, None), 12).unwrap(), 0);
    assert_eq!(ids(&ledger), after);
}

#[test]
fn a_record_read_only_at_its_end_adds_the_lines_not_kept_yet_and_says_what_is_missing() {
    let (ledger, lead) = a_lead();
    let start = [said(Sayer::Person, "First.", Some(1)), said(Sayer::Agent, "One.", Some(2))];
    ledger.said_copy(&copy(lead, Some(&start), true, None), 10).unwrap();
    let end = [said(Sayer::Agent, "One.", Some(2)), said(Sayer::Person, "Then.", Some(3))];
    let why = "its record is larger than 64 MiB: only its last 64 MiB was read";
    assert_eq!(ledger.said_copy(&copy(lead, Some(&end), false, Some(why)), 11).unwrap(), 1);
    assert_eq!(words(&ledger, lead), ["First.", "One.", "Then."]);
    assert_eq!(ledger.said_of(lead).unwrap()[0].missing.as_deref(), Some(why));
}

#[test]
fn a_record_that_cannot_be_read_leaves_what_was_copied_and_says_why() {
    let (ledger, lead) = a_lead();
    let lines = [said(Sayer::Person, "Keep this.", Some(1))];
    ledger.said_copy(&copy(lead, Some(&lines), true, None), 10).unwrap();
    let why = "its record was not found under /home/me/.pi/agent/sessions";
    assert_eq!(ledger.said_copy(&copy(lead, None, true, Some(why)), 11).unwrap(), 0);
    let kept = ledger.said_of(lead).unwrap();
    assert_eq!(
        (words(&ledger, lead), kept[0].missing.as_deref(), kept[0].copied_at_ms),
        (vec!["Keep this.".to_owned()], Some(why), Some(11))
    );
    // A conversation of which nothing could ever be read is there, with why.
    let never = SaidCopy {
        conversation: "c2",
        lines: None,
        missing: Some("no record of devin's is read"),
        ..copy(lead, None, true, None)
    };
    ledger.said_copy(&never, 12).unwrap();
    let both = ledger.said_of(lead).unwrap();
    assert_eq!(
        both.iter().map(|one| (one.conversation.as_str(), one.lines.len())).collect::<Vec<_>>(),
        [("c1", 1), ("c2", 0)]
    );
}

/// The owner's next build brings his board up from layout 29: what was said starts empty, and
/// is copied from then on.
#[test]
fn a_store_of_layout_29_brought_up_keeps_its_team_and_copies_what_its_coordinators_say() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 29);
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.members(1).unwrap()[0].name, "w1");
    assert_eq!(store.said_of(1).unwrap(), []);
    let lines = [said(Sayer::Person, "Decided.", Some(1))];
    assert_eq!(store.said_copy(&copy(1, Some(&lines), true, None), 2).unwrap(), 1);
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
fn layout_31_tables_and_pragmas_work() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 30);
    let store = Ledger::open(&path).unwrap();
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

    // Parent feature & dependencies
    store.task_set_parent_feature(2, Some(1)).unwrap();
    assert_eq!(store.task(2).unwrap().unwrap().parent_feature_id, Some(1));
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
}

#[test]
fn layout_31_upgrades_to_32_flattening_multi_role_members_and_archiving_task_conversations() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 31);
    {
        let conn = Connection::open(&path).unwrap();
        // Legacy two-role member holding a task under its second role (`reviewer`), plus a backup.
        conn.execute_batch(
            "UPDATE members SET tier = 'standard', roles = '[\"worker\",\"reviewer\"]' WHERE id = 1;
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, tier, roles, backup_of)
               VALUES (2, 1, 'w1-backup', 'worker', 'pi', '[]', 'p-2', 2, 'standard', '[]', 1);
             UPDATE tasks SET route_role = 'reviewer', route_tier = 'standard' WHERE id = 1;",
        )
        .unwrap();
    }
    let store = Ledger::open(&path).unwrap();
    let w1 = store.member(1).unwrap().unwrap();
    assert_eq!(w1.role, MemberRole::Worker);
    assert_eq!(w1.roles, vec![MemberRole::Worker], "multi-role flattened to primary role");
    assert_eq!(w1.slots(), vec![(MemberRole::Worker, Some(Tier::Standard))]);
    assert!(w1.holds(MemberRole::Worker, Some(Tier::Standard)));
    assert!(!w1.holds(MemberRole::Reviewer, Some(Tier::Standard)));
    // Task held under its former second role stays intact and assigned to w1.
    let t1 = store.task(1).unwrap().unwrap();
    assert_eq!(t1.assignee, Some(1));
    assert_eq!(t1.route.map(|r| r.role), Some(MemberRole::Reviewer));
    // The historical role survives removal, without an active slot.
    let backup = store.member(2).unwrap().unwrap();
    assert_eq!(backup.roles, vec![MemberRole::Worker]);
    assert!(backup.left && backup.slots().is_empty());

    // Task conversation archiving & lookup for `--after` and Worker History (`A2-04`).
    store.conversation_set(1, Some(1), "codex", "sess-t1", 100).unwrap();
    store.conversation_launched(1, Some(1), Some("gpt-5.4"), Some("high"), 100).unwrap();
    store.conversation_archive_for_task(1, 250, false).unwrap();
    assert_eq!(store.conversation_of(1, Some(1)).unwrap(), None);
    assert_eq!(store.earlier_conversation_for_task(1, 1, "codex").unwrap().as_deref(), Some("sess-t1"));
    assert_eq!(store.earlier_conversation_for_task(1, 1, "claude").unwrap(), None);
    let earlier = store.earlier_conversations(1).unwrap();
    assert_eq!(earlier.len(), 1);
    assert_eq!(earlier[0].task_id, Some(1));
    assert_eq!(earlier[0].model.as_deref(), Some("gpt-5.4"));
    assert_eq!(earlier[0].effort.as_deref(), Some("high"));

    // Task `continue_from_task_id` round-trips cleanly.
    store.task_set_continue_from(2, Some(1)).unwrap();
    assert_eq!(store.task(2).unwrap().unwrap().continue_from_task_id, Some(1));
    assert_eq!(store.tasks_continuing_from(1, 1).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), vec![2]);
}

#[test]
fn a_store_of_layout_33_upgrades_cleanly_to_34() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 33);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "-- Project 1 (has active Chief): lead with own_hands=1, backup lead, counsel draft -> lead, stale named_role, pending switch.
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, own_hands)
               VALUES (2, 1, 'chief', 'chief', 'claude', '[]', 'p-chief', 2, 1);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, own_hands)
               VALUES (3, 1, 'lead1', 'lead', 'claude', '[]', 'p-lead1', 3, 1);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, backup_of)
               VALUES (4, 1, 'lead1-backup', 'lead', 'codex', '[]', 'p-lead1-bk', 4, 3);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
               VALUES (5, 1, 'counsel', 'counsel', 'pi', '[]', 'p-counsel', 5);
             UPDATE tasks SET route_role = 'worker', route_tier = NULL WHERE id = 1;
             UPDATE tasks SET route_role = 'worker', route_tier = 'standard' WHERE id = 2;
             INSERT INTO messages (id, project_id, to_member, from_member, kind, body, created_at_ms, withheld)
               VALUES (10, 1, 3, 5, 'note', 'Check auth edge case.', 10, 3);
             INSERT INTO messages (id, project_id, to_member, from_member, kind, body, created_at_ms, withheld)
               VALUES (11, 1, 3, 5, 'note', 'Already delivered.', 11, 0);
             INSERT INTO switches (member_id, harness, model, effort, model_name, asked_at_ms)
               VALUES (2, 'codex', 'gpt-5', 'high', 'GPT-5', 20);
             -- Project 2 (legacy Chief-less): pending Counsel -> Lead draft stays untouched.
             INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (2, 'solo', 'Solo', '/work/solo', 1);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, own_hands)
               VALUES (20, 2, 'lead-solo', 'lead', 'claude', '[]', 'p-ls', 1, 1);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
               VALUES (21, 2, 'counsel-solo', 'counsel', 'pi', '[]', 'p-cs', 2);
             INSERT INTO messages (id, project_id, to_member, from_member, kind, body, created_at_ms, withheld)
               VALUES (20, 2, 20, 21, 'note', 'Keep pending without chief.', 20, 3);",
        )
        .unwrap();
    }
    let store = Ledger::open(&path).unwrap();
    let chief = store.member(2).unwrap().unwrap();
    let lead1 = store.member(3).unwrap().unwrap();
    let lead1_bk = store.member(4).unwrap().unwrap();
    assert!(chief.standing() && lead1.standing());
    // Its former backup is a Lead of its own since layout 47: a standing seat, holding the lead role.
    assert!(lead1_bk.standing(), "a former Lead backup is a Lead of its own");
    assert_eq!((lead1_bk.roles.as_slice(), lead1_bk.tier), ([MemberRole::Lead].as_slice(), None));
    // Legacy tier-less route_role (named_role) cleared; tiered route preserved.
    assert_eq!(store.task(1).unwrap().unwrap().route, None);
    assert_eq!(
        store.task(2).unwrap().unwrap().route,
        Some(Route { role: MemberRole::Worker, tier: Some(Tier::Standard), asked: None })
    );
    // Pending Counsel -> Lead draft moved to active Chief with prefix; delivered note untouched.
    let moved = store.message(10).unwrap().unwrap();
    assert_eq!(moved.to, Party::Member(2));
    assert_eq!(moved.withheld, Some(cf_proto::Withheld::Pending));
    assert_eq!(moved.body, "Written for @lead1: Check auth edge case.");
    let delivered = store.message(11).unwrap().unwrap();
    assert_eq!(delivered.to, Party::Member(3));
    assert_eq!(delivered.body, "Already delivered.");
    // Chief-less project keeps its pending draft untouched (refused on approve in engine).
    let solo_draft = store.message(20).unwrap().unwrap();
    assert_eq!(solo_draft.to, Party::Member(20));
    assert_eq!(solo_draft.withheld, Some(cf_proto::Withheld::Pending));
    // A person's waiting Switch is kept, and one set now round-trips whole.
    assert!(store.switch_of(2).unwrap().is_some());
    let switch = Switch {
        harness: "codex".into(),
        model: Some("gpt-5".into()),
        effort: None,
        model_name: None,
        asked_at_ms: 99,
        skip_history: false,
    };
    store.switch_set(3, &switch).unwrap();
    assert_eq!(store.switch_of(3).unwrap(), Some(switch));
    // Tier-less route (Lead) round-trips and appears in waiting_for_a_slot.
    let feat = store.task_add(1, "Feature X", "Build X", 50).unwrap();
    store.task_set_route(feat.id, Some(Route { role: MemberRole::Lead, tier: None, asked: None })).unwrap();
    store.task_line_up(feat.id, 50).unwrap();
    let waiting = store.waiting_for_a_slot(1).unwrap();
    assert_eq!(waiting.len(), 1);
    assert_eq!(waiting[0].route, Some(Route { role: MemberRole::Lead, tier: None, asked: None }));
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
fn the_pagination_and_receipt_indexes_are_on_a_new_store_and_on_one_brought_up_from_34() {
    let want = [
        "index messages_of_project CREATE INDEX messages_of_project ON messages (project_id, id)",
        "index messages_of_project_task CREATE INDEX messages_of_project_task ON messages \
         (project_id, coalesce(task_id, archived_task_id), id)",
        "index operation_receipts_created_at CREATE INDEX operation_receipts_created_at ON operation_receipts (created_at_ms)",
    ];
    let fresh = Ledger::in_memory().unwrap();
    let fresh_layout = layout_of(&fresh.conn());
    for index in want {
        assert!(fresh_layout.iter().any(|line| line == index), "new store lacks {index}");
    }
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 34);
    let store = Ledger::open(&path).unwrap();
    let brought_up = layout_of(&store.conn());
    for index in want {
        assert!(brought_up.iter().any(|line| line == index), "layout 34 brought up lacks {index}");
    }
    assert_eq!(brought_up, fresh_layout, "layout 34 brought up is the layout a new store has");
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
        "DELETE FROM project_specs WHERE project_id = ?1",
        "UPDATE project_memory SET supersedes_id = NULL WHERE project_id = ?1",
        "DELETE FROM project_memory WHERE project_id = ?1",
        "UPDATE messages SET reply_to = NULL WHERE project_id = ?1",
        "DELETE FROM messages WHERE project_id = ?1",
        "DELETE FROM earlier_conversations WHERE member_id IN (SELECT id FROM members WHERE project_id = ?1)",
        "UPDATE tasks SET parent_feature_id = NULL, continue_from_task_id = NULL WHERE project_id = ?1",
        "DELETE FROM tasks WHERE project_id = ?1",
        "DELETE FROM members WHERE project_id = ?1",
        "DELETE FROM projects WHERE id = ?1",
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

/// Layout 36 -> 37: a Switch waiting in a store of layout 36 is brought up with `skip_history`
/// off (it writes its hand-over, as it was asked to), and a Switch set afterwards keeps either.
#[test]
fn a_store_of_layout_36_upgrades_to_37_with_a_waiting_switch_writing_its_handover() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 36);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
               VALUES (2, 1, 'chief', 'chief', 'claude', '[]', 'p-chief', 2);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
               VALUES (3, 1, 'lead1', 'lead', 'claude', '[]', 'p-lead1', 3);
             INSERT INTO switches (member_id, harness, model, effort, model_name, asked_at_ms, swap, why)
               VALUES (2, 'codex', 'gpt-5', 'high', 'GPT-5', 20, 0, NULL);",
        )
        .unwrap();
    }
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.conn().query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
    let waiting = store.switch_of(2).unwrap().unwrap();
    assert_eq!(
        waiting,
        Switch {
            harness: "codex".into(),
            model: Some("gpt-5".into()),
            effort: Some("high".into()),
            model_name: Some("GPT-5".into()),
            asked_at_ms: 20,
            skip_history: false,
        }
    );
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
    let lead = ledger.member_add(&member(project.id, "lead1", MemberRole::Lead, "pass-l"), 1).unwrap();
    let worker = ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w"), 1).unwrap();
    let gone = ledger.task_add(project.id, "Gone", "Do.", 2).unwrap();
    let other = ledger.task_add(project.id, "Other", "Do.", 2).unwrap();
    let put = |task_id: Option<i64>, kind: MessageKind, body: &str, reply_to: Option<i64>| {
        let (to, from) = match kind {
            MessageKind::Answer => (Party::Member(worker.id), Party::Member(lead.id)),
            _ => (Party::Member(lead.id), Party::Member(worker.id)),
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
        (None, "Which file?", Some(9), None, Party::Member(lead.id))
    );
    for id in [open.id, answered.id] {
        assert!(ledger.question_closed(id).unwrap(), "m-{id}");
    }
    for id in [elsewhere.id, taskless.id] {
        assert!(!ledger.question_closed(id).unwrap(), "m-{id}");
    }
    assert_eq!((after(answered.id).task_id, after(answered.id).withheld), (None, None));
    assert!(ledger.question_answered(answered.id).unwrap() && !ledger.question_answered(open.id).unwrap());
    let still: Vec<i64> = ledger.unanswered_questions_to(lead.id).unwrap().iter().map(|m| m.id).collect();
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

fn stored_global_rules(ledger: &Ledger) -> serde_json::Value {
    let raw: String = ledger
        .one("SELECT value FROM app_settings WHERE key = 'global_rules'", [], |row| Ok(Ok(row.get(0)?)))
        .unwrap()
        .expect("a global_rules row");
    serde_json::from_str(&raw).unwrap()
}

fn role_rules(role: MemberRole, text: &str) -> cf_proto::RoleRules {
    cf_proto::RoleRules { role, text: text.to_owned() }
}

/// Global rules live in the `app_settings` row `'global_rules'`: no migration of their own (they
/// came at schema 37; 38 adds only `messages.revision`, `T-606`; 40 only lets projects share a
/// folder, `MPSF-01`; 41 only keeps reminders, `CID-05`; 43 only drops `members.own_hands`,
/// `SC-01`; 44 only lets a project be archived), empty until written, kept across the store being
/// opened again, empty blocks left out of the row, and read back in canonical form.
#[test]
fn global_rules_read_empty_until_written_and_back_in_role_order() {
    assert_eq!(crate::schema::SCHEMA_VERSION, 47);
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    {
        let ledger = Ledger::open(&path).unwrap();
        assert_eq!(ledger.global_rules().unwrap(), cf_proto::GlobalRules::default());
        let specs = cf_proto::AppSpecs { on: true, folder: None, variant: None };
        ledger.app_specs_set(&specs).unwrap();
        let roles = [
            role_rules(MemberRole::Designer, "Draw it flat."),
            role_rules(MemberRole::Worker, ""),
            role_rules(MemberRole::Chief, "Plan first."),
        ];
        let saved = ledger.global_rules_patch(Some("Answer in English."), &roles).unwrap();
        assert_eq!(saved, ledger.global_rules().unwrap());
        assert_eq!(
            stored_global_rules(&ledger),
            serde_json::json!({
                "v": 1,
                "all": "Answer in English.",
                "roles": { "chief": "Plan first.", "designer": "Draw it flat." }
            })
        );
        assert_eq!(ledger.app_specs().unwrap(), specs, "the specs row is its own");
    }
    let ledger = Ledger::open(&path).unwrap();
    let read = ledger.global_rules().unwrap();
    assert_eq!(
        read,
        cf_proto::GlobalRules {
            all: "Answer in English.".to_owned(),
            roles: vec![
                role_rules(MemberRole::Chief, "Plan first."),
                role_rules(MemberRole::Designer, "Draw it flat.")
            ],
        }
    );
    // Cleared, the row holds its version alone and reads empty.
    let cleared = [role_rules(MemberRole::Chief, ""), role_rules(MemberRole::Designer, "")];
    assert!(ledger.global_rules_patch(Some(""), &cleared).unwrap().is_empty());
    assert_eq!(stored_global_rules(&ledger), serde_json::json!({ "v": 1 }));
    assert!(ledger.global_rules().unwrap().is_empty());
}

/// A row a later build wrote (another version, a role this build does not know, a block that is
/// not text, a field it does not have) is read for what this build knows, in `MemberRole::ALL`
/// order, never refused. Only a row that is not JSON at all is.
#[test]
fn global_rules_skip_what_this_build_does_not_know() {
    let ledger = Ledger::in_memory().unwrap();
    let later = r#"{"v":2,"all":"Be brief.","later":true,"roles":{"worker":"Test it.","wizard":"Cast.","tester":"","chief":"Plan.","counsel":7,"designer":"Draw.","lead":"Delegate."}}"#;
    ledger.exec("INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)", [later]).unwrap();
    assert_eq!(
        ledger.global_rules().unwrap(),
        cf_proto::GlobalRules {
            all: "Be brief.".to_owned(),
            roles: vec![
                role_rules(MemberRole::Chief, "Plan."),
                role_rules(MemberRole::Lead, "Delegate."),
                role_rules(MemberRole::Worker, "Test it."),
                role_rules(MemberRole::Designer, "Draw."),
            ],
        }
    );
    ledger.exec("UPDATE app_settings SET value = '{\"v\":1}' WHERE key = 'global_rules'", []).unwrap();
    assert!(ledger.global_rules().unwrap().is_empty());
    ledger.exec("UPDATE app_settings SET value = 'not json' WHERE key = 'global_rules'", []).unwrap();
    assert!(ledger.global_rules().is_err());
}

/// A save changes only the blocks it gives: a row a later build wrote keeps its `v`, its other
/// fields and the roles this build does not know, and a role this build knows that the save
/// does not name keeps its block (T-443 #3).
#[test]
fn a_global_rules_save_keeps_what_it_does_not_change_of_a_later_builds_row() {
    let ledger = Ledger::in_memory().unwrap();
    let later = r#"{"v":2,"all":"Be brief.","later":{"x":[1,2]},"roles":{"worker":"Test it.","wizard":"Cast."}}"#;
    ledger.exec("INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)", [later]).unwrap();

    let saved = ledger.global_rules_patch(Some("Answer in English."), &[]).unwrap();
    assert_eq!(
        saved,
        cf_proto::GlobalRules {
            all: "Answer in English.".to_owned(),
            roles: vec![role_rules(MemberRole::Worker, "Test it.")],
        }
    );
    assert_eq!(
        stored_global_rules(&ledger),
        serde_json::json!({
            "v": 2,
            "all": "Answer in English.",
            "later": { "x": [1, 2] },
            "roles": { "worker": "Test it.", "wizard": "Cast." }
        })
    );
    // A role's block set and another cleared: the unknown role stays, and so does all else.
    let saved = ledger
        .global_rules_patch(None, &[role_rules(MemberRole::Chief, "Plan."), role_rules(MemberRole::Worker, "")])
        .unwrap();
    assert_eq!(saved.roles, [role_rules(MemberRole::Chief, "Plan.")]);
    assert_eq!(
        stored_global_rules(&ledger),
        serde_json::json!({
            "v": 2,
            "all": "Answer in English.",
            "later": { "x": [1, 2] },
            "roles": { "chief": "Plan.", "wizard": "Cast." }
        })
    );
    // A row this build cannot patch in place is refused, and left as it is.
    ledger.exec("UPDATE app_settings SET value = '[1]' WHERE key = 'global_rules'", []).unwrap();
    assert!(ledger.global_rules_patch(Some("x"), &[]).is_err());
    assert_eq!(stored_global_rules(&ledger), serde_json::json!([1]));
}

/// A store of layout 37 brought up to 38 (`T-606`): every message keeps its body and its state,
/// at revision 0, a draft waiting for approval among them; only a draft that still waits is
/// written again, by its own Counsel, to its own Chief, in its own project; and the person's
/// approval releases it only as of the revision reviewed.
#[test]
fn a_store_of_layout_37_brought_up_keeps_its_drafts_and_binds_approval_to_a_revision() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 37);
    {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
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
    }
    let store = Ledger::open(&path).unwrap();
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
    Reservation { caller_scope: "lead", op_id, request_digest: "digest", interrupted_json: "blocked" }
}

#[test]
fn staged_move_replacement_and_receipts_are_one_atomic_change() {
    let ledger = Ledger::in_memory().unwrap();
    let run = quota_work(&ledger);
    ledger.protect_stop(&run).unwrap();
    let x = HandoffRequest {
        asked_by: Party::Member(3),
        reservation: Some(quota_reservation("X")),
        ..quota_request(HandoffRun::Join(&run))
    };
    let y = HandoffRequest { reservation: Some(quota_reservation("Y")), ..x };
    let receipt = |id| ledger.operation_receipt_get("lead", id).unwrap().unwrap();
    let first = ledger.pending_handoff_stage(x, None, None, 100).unwrap();
    assert_eq!(ledger.operation_receipts_prune(1000).unwrap(), 0);
    assert_eq!(receipt("X").pending_stage, Some(first));
    assert!(receipt("X").reply_json.is_empty());
    assert!(matches!(
        ledger.operation_receipt_put("lead", "X", "digest", "wrong", 101),
        Err(LedgerError::ReceiptExists)
    ));
    assert!(matches!(
        ledger.operation_receipt_put("lead", "X", "other", "wrong", 101),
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
    assert!(ledger.operation_receipt_get("lead", "Y").unwrap().is_none());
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

/// The board makes no move of its own: a stage asked by no one is refused and writes nothing.
#[test]
fn the_board_stages_no_move_of_its_own() {
    let ledger = Ledger::in_memory().unwrap();
    let run = quota_work(&ledger);
    for asked in [HandoffRun::Begin(&run), HandoffRun::AfterTurn, HandoffRun::AwaitTurn(&run)] {
        let board = HandoffRequest { asked_by: Party::Board, ..quota_request(asked) };
        assert!(matches!(ledger.pending_handoff_stage(board, None, None, 100), Err(LedgerError::StaleHandoff)));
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
            let receipt = store.operation_receipt_get("lead", "X").unwrap().unwrap();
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
        assert_eq!(store.operation_receipt_get("lead", "X").unwrap().unwrap().reply_json, "blocked");
        let y = store.operation_receipt_get("lead", "Y").unwrap().unwrap();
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
        assert_eq!(beside.operation_receipt_get("lead", "X").unwrap().unwrap().pending_stage, Some(stage));
        assert_eq!(beside.member_block(1).unwrap().unwrap().attempt, Some(attempt));
    }
    assert!(host.record_stop_proof(&run, 110).unwrap());
    drop(host);

    let next = Ledger::open(&path).unwrap();
    assert_eq!(next.host_open(), run.host_open + 1);
    assert_eq!(generation(&next), run.host_open + 1);
    assert!(next.pending_handoff_get(1).unwrap().unwrap().blocked);
    let receipt = next.operation_receipt_get("lead", "X").unwrap().unwrap();
    assert_eq!((receipt.pending_stage, receipt.reply_json.as_str()), (None, "blocked"));
    assert_eq!(next.member_block(1).unwrap().unwrap().attempt, None);
    drop(next);

    let kept = tmp.path().join("kept.sqlite3");
    a_store_of_layout(&kept, 38);
    let refused = Ledger::open_beside_its_host(&kept).err().expect("a store of another layout was opened");
    assert!(matches!(refused, LedgerError::Older { found: 38, known: SCHEMA_VERSION }));
    let left = Connection::open(&kept).unwrap();
    assert_eq!(left.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), 38);
    Connection::open(&path).unwrap().pragma_update(None, "user_version", SCHEMA_VERSION + 1).unwrap();
    let newer = Ledger::open_beside_its_host(&path).err().expect("a store of a newer layout was opened");
    assert!(matches!(newer, LedgerError::Newer { found, known: SCHEMA_VERSION } if found == SCHEMA_VERSION + 1));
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
    assert!(store.operation_receipt_get("lead", "X").unwrap().is_none());
    assert!(store.stop_unproven(1, Some(1)).unwrap());
    assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
    let replace = HandoffRequest { to_member: 3, run: HandoffRun::Join(&run), ..request };
    store.pending_handoff_stage(replace, None, None, 104).unwrap();
    store.task_delete(1, 105).unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    assert!(store.operation_receipt_get("lead", "X").unwrap().is_none());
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
    for upgrade in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        if upgrade {
            Connection::open(&path)
                .unwrap()
                .execute_batch(concat!(include_str!("../layouts/38.sql"), "PRAGMA user_version = 38;"))
                .unwrap();
        }
        let store = Ledger::open(&path).unwrap();
        let run = quota_work(&store);
        let guard = store.protect_stop(&run).unwrap();
        let x = HandoffRequest { reservation: Some(quota_reservation("X")), ..quota_request(HandoffRun::Join(&run)) };
        let old = store.pending_handoff_stage(x, None, None, 100).unwrap();
        store.pending_handoff_finish(1, old, HandoffOutcome::Blocked, Some("blocked"), 101).unwrap();
        let receipt_x = store.operation_receipt_get("lead", "X").unwrap().unwrap();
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
        assert_eq!(store.operation_receipt_get("lead", "X").unwrap().unwrap(), receipt_x);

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
        let receipt_y = store.operation_receipt_get("lead", "Y").unwrap().unwrap();
        assert_eq!(receipt_y.reply_json, reply);
        assert!(receipt_y.pending_stage.is_none());
        assert_eq!(store.operation_receipt_get("lead", "X").unwrap().unwrap(), receipt_x);
    }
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

/// One reminder stands for a member and task, in a new store and in one of layout 40 brought up:
/// a second for the same key writes nothing and hears of the standing one, and it outlives the
/// host. Cleared, another may be written.
#[test]
fn one_reminder_stands_for_a_member_and_task_until_it_is_cleared() {
    let tmp = tempfile::tempdir().unwrap();
    let (fresh, upgraded) = (tmp.path().join("fresh.sqlite3"), tmp.path().join("upgraded.sqlite3"));
    a_store_of_layout(&upgraded, 40);
    {
        let ledger = Ledger::open(&fresh).unwrap();
        let project = ledger.project_add("kept", "Kept", "/work/kept", 1).unwrap();
        assert_eq!(ledger.member_add(&member(project.id, "w1", MemberRole::Worker, "p-1"), 1).unwrap().id, 1);
    }
    for path in [fresh, upgraded] {
        let ledger = Ledger::open(&path).unwrap();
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

/// A store of layout 41 with finished, checked and open tasks and a member's processes, brought
/// up to 42 (`TO-01`, `PPN-01`): every row is as it was, and what its tasks' outcomes and its
/// processes' tasks were is not guessed. Finished and checked tasks still release what needs them.
#[test]
fn a_populated_store_of_layout_41_brought_up_keeps_every_row_and_reads_finished_as_success() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 41);
    let before = {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "INSERT INTO tasks (id, project_id, title, brief, state, assignee, result, checked, created_at_ms, updated_at_ms) VALUES
               (11, 1, 'Finished', 'b', 'finished', 1, 'BLOCKED at push', NULL, 5, 6),
               (12, 1, 'Checked', 'b', 'checked', 1, 'done', 'ran it', 5, 7),
               (13, 1, 'Reported', 'b', 'done', 1, 'done', NULL, 5, 8),
               (14, 1, 'Held', 'b', 'lined', NULL, NULL, NULL, 5, 9);
             INSERT INTO task_dependencies (task_id, needs_task_id) VALUES (14, 11), (14, 12), (14, 13);
             INSERT INTO member_processes (member_id, boot, pid, unique_id, version, closed, terminal) VALUES
               (1, 'boot', 101, 1, 1, 0, 1), (1, 'boot', 102, 2, 3, 1, 9);",
        )
        .unwrap();
        rows_of(&conn)
    };

    let store = Ledger::open(&path).unwrap();
    assert_eq!(
        rows_of(&store.conn()),
        as_layout_47(as_layout_46(as_layout_45(as_layout_44(as_layout_43(as_layout_42(before))))))
    );
    assert_eq!(store.conn().query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
    for (id, satisfies) in [(11, true), (12, true), (13, false), (14, false)] {
        let task = store.task(id).unwrap().unwrap();
        // Never read out of the result's words (T-11's says `BLOCKED`).
        assert_eq!((task.outcome, task.effective_outcome()), (None, TaskOutcome::Success), "T-{id}");
        assert_eq!(task.satisfies_need(), satisfies, "T-{id}");
    }
    assert_eq!(store.task_dependencies_unfinished(14).unwrap(), [13]);
    let seen: Vec<_> = store
        .member_processes(1)
        .unwrap()
        .into_iter()
        .map(|row| (row.unique, row.pid, row.version, row.closed, row.terminal, row.task_id, row.left_alone_said))
        .collect();
    assert_eq!(seen, [(1, 101, 1, Closed::No, 1, None, false), (2, 102, 3, Closed::ByAHost, 9, None, false)]);

    // What the columns may hold is the same in a store brought up and in a new one, which its
    // columns as SQLite lists them (`layout_of`) do not say.
    let fresh = Ledger::in_memory().unwrap();
    let project = fresh.project_add("demo", "Demo", "/demo", 1).unwrap();
    let w1 = fresh.member_add(&member(project.id, "w1", MemberRole::Worker, "pass-w1"), 1).unwrap();
    fresh.task_add(project.id, "One", "b", 1).unwrap();
    fresh.member_processes_set_left_alone_said(w1.id, "boot", &[(101, 1, 1, 0, None)]).unwrap();
    for (which, store) in [("brought up", &store), ("new", &fresh)] {
        let conn = store.conn();
        for refused in [
            "UPDATE tasks SET outcome = 'done'",
            "UPDATE member_processes SET left_alone_said = 2",
            "UPDATE member_processes SET left_alone_said = NULL",
        ] {
            assert!(conn.execute(refused, []).is_err(), "{which}: {refused}");
        }
        assert!(conn.execute("UPDATE tasks SET outcome = 'partial'", []).unwrap() > 0, "{which}");
    }
    // Its finished and checked tasks, now said to have come out in part, hold what needs them.
    assert_eq!(store.task_dependencies_unfinished(14).unwrap(), [11, 12, 13]);
}

/// `TO-01`: only a finished or checked task that came out a success releases what needs it, by
/// the store's rule and by the task's own, after the store is opened again too. A correction to
/// a success releases it, and an outcome said of a task not finished yet does not.
#[test]
fn only_a_finished_success_releases_what_needs_it() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let outcomes = [None, Some(TaskOutcome::Success), Some(TaskOutcome::Partial), Some(TaskOutcome::Blocked)];
    let states = [TaskState::Working, TaskState::Done, TaskState::Finished, TaskState::Checked, TaskState::Cancelled];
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
                let over = matches!(state, TaskState::Finished | TaskState::Checked);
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
    assert_eq!(held_by_outcome.len(), 4);
    assert_eq!(store.task_dependencies_unfinished(dependent).unwrap(), unmet);
    // Corrected, or no longer said: each is met.
    for (id, outcome) in held_by_outcome.drain(..).zip([Some(TaskOutcome::Success), None].into_iter().cycle()) {
        store.task_set_outcome(id, outcome, 5).unwrap();
        unmet.retain(|need| *need != id);
        assert_eq!(store.task_dependencies_unfinished(dependent).unwrap(), unmet);
    }
}

/// A store of layout 42 (alpha.32) with rows in every table, of members whose own hands were on
/// and of members whose own hands were off, brought up to 43 (`SC-01`): the setting is gone, and
/// every other value of every row is as it was. Opened again, nothing more changes.
#[test]
fn a_populated_store_of_layout_42_brought_up_loses_own_hands_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let before = {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(concat!(include_str!("../layouts/42.sql"), "PRAGMA user_version = 42;")).unwrap();
        conn.execute_batch(A_ROW_IN_EVERY_TABLE).unwrap();
        // What the layouts since 39 added, filled as well.
        conn.execute_batch(
            "UPDATE tasks SET outcome = 'partial' WHERE id = 2;
             UPDATE messages SET archived_task_id = 9 WHERE id = 5;
             UPDATE earlier_conversations SET archived_task_id = 9 WHERE id = 1;
             UPDATE member_processes SET task_id = 2, left_alone_said = 1;
             INSERT INTO reminders (member_id, task_id, head, run_gen, thread, sent_at_ms) VALUES (2, 3, 2, 3, 'thread', 88);",
        )
        .unwrap();
        let own_hands = |on: i64| -> i64 {
            conn.query_row("SELECT COUNT(*) FROM members WHERE own_hands = ?1", [on], |row| row.get(0)).unwrap()
        };
        assert_eq!((own_hands(1), own_hands(0)), (1, 5));
        rows_of(&conn)
    };
    let empty: Vec<&str> = before.iter().filter(|(_, rows)| rows.is_empty()).map(|(table, _)| table.as_str()).collect();
    assert!(empty.is_empty(), "every table holds a row before: {empty:?}");

    let kept = as_layout_47(as_layout_46(as_layout_45(as_layout_44(as_layout_43(before)))));
    for _ in 0..2 {
        let store = Ledger::open(&path).unwrap();
        let conn = store.conn();
        assert_eq!(retirement_rows(&conn), kept, "every row, its id and its every other value kept");
        assert_eq!(layout_of(&conn), layout_of(&Ledger::in_memory().unwrap().conn()));
        assert_eq!(conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
        drop(conn);
        // Who is who, read as this layout reads it: the Chief whose own hands were on and the one
        // whose were off, only the worker remains in its slot;
        // the lead that left is on neither team.
        let team = |project: i64| -> Vec<(i64, String, MemberRole, Vec<MemberRole>)> {
            let members = store.members(project).unwrap().into_iter();
            members.map(|m| (m.id, m.name, m.role, m.roles)).collect()
        };
        let one = |id, name: &str, role| (id, name.to_owned(), role, vec![role]);
        assert_eq!(
            team(1),
            [
                one(1, "chief", MemberRole::Chief),
                one(2, "w1", MemberRole::Worker),
                one(5, "counsel", MemberRole::Counsel),
            ]
        );
        assert_eq!(team(4), [one(6, "chief", MemberRole::Chief)]);
        assert_eq!(store.chief(1).unwrap().unwrap().effort.as_deref(), Some("high"));
        assert_eq!(store.member(2).unwrap().unwrap().tier, Some(Tier::Standard));
        assert_eq!(store.global_rules().unwrap().all, "Be brief.");
    }
    let health = inspect_readonly(&path).unwrap();
    assert_eq!((health.schema_version, health.integrity_ok, health.projects_count), (SCHEMA_VERSION, true, 2));
}

/// A store of layout 43 (alpha.33) with rows in every table, brought up to 44: every row is as it
/// was, and no project is archived; opened again, nothing more changes. Its rows are written at
/// layout 42 and brought to 43 by that layout's own upgrade, as every store of 43 kept from before
/// was (`every_kept_layout_brought_up_is_the_layout_a_new_store_has` shows the layout is 43's).
#[test]
fn a_populated_store_of_layout_43_brought_up_keeps_every_row_unarchived() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let before = {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(concat!(include_str!("../layouts/42.sql"), "PRAGMA user_version = 42;")).unwrap();
        conn.execute_batch(A_ROW_IN_EVERY_TABLE).unwrap();
        conn.execute_batch(
            "INSERT INTO reminders (member_id, task_id, head, run_gen, thread, sent_at_ms) VALUES (2, 3, 2, 3, 'thread', 88);",
        )
        .unwrap();
        conn.execute_batch(concat!(include_str!("../upgrades/43.sql"), "PRAGMA user_version = 43;")).unwrap();
        rows_of(&conn)
    };
    let empty: Vec<&str> = before.iter().filter(|(_, rows)| rows.is_empty()).map(|(table, _)| table.as_str()).collect();
    assert!(empty.is_empty(), "every table holds a row before: {empty:?}");

    let kept = as_layout_47(as_layout_46(as_layout_45(as_layout_44(before))));
    for _ in 0..2 {
        let store = Ledger::open(&path).unwrap();
        let conn = store.conn();
        assert_eq!(conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
        assert_eq!(retirement_rows(&conn), kept, "every row, its id and its every value kept");
        assert_eq!(layout_of(&conn), layout_of(&Ledger::in_memory().unwrap().conn()));
        assert_eq!(conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
        drop(conn);
        let projects: Vec<_> = store.projects().unwrap().into_iter().map(|p| (p.slug, p.archived)).collect();
        assert_eq!(projects, [("alpha".to_owned(), false), ("beta".to_owned(), false)]);
    }
    let health = inspect_readonly(&path).unwrap();
    assert_eq!((health.schema_version, health.integrity_ok, health.projects_count), (SCHEMA_VERSION, true, 2));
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
        assert_eq!(SCHEMA_VERSION, 47);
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
            .task_set_route(task.id, Some(Route { role: MemberRole::Advisor, tier: Some(Tier::Standard), asked: None }))
            .unwrap();
    }

    // Reopen on layout 44: zero LedgerError::Unknown and zero SQL row rewrites.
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
    assert_eq!(tasks[0].route, Some(Route { role: MemberRole::Advisor, tier: Some(Tier::Standard), asked: None }));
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

#[test]
fn global_rules_oe09_one_time_transition_archive_and_idempotent_reopen() {
    use cf_proto::RoleRulesArchive;

    let reopen_with = |seed_json: &str| -> (tempfile::TempDir, std::path::PathBuf, Ledger) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        {
            let conn = Connection::open(&path).unwrap();
            let _ = Ledger::open(&path).unwrap();
            conn.execute(
                "INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [seed_json],
            )
            .unwrap();
        }
        let ledger = Ledger::open(&path).unwrap();
        (tmp, path, ledger)
    };
    let raw_string = |ledger: &Ledger| -> String {
        ledger
            .one("SELECT value FROM app_settings WHERE key = 'global_rules'", [], |row| Ok(Ok(row.get(0)?)))
            .unwrap()
            .expect("global_rules row")
    };

    // 1. Actual v4.0.0-alpha.33 stock default pair (architect + advisor) on layout 44 upgrade -> 45:
    //    active architect starts empty, advisor removed, both backed up once in archive,
    //    other roles and unknown JSON keys preserved, reopen is an idempotent NO-OP.
    {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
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
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute_batch(concat!(include_str!("../layouts/44.sql"), "PRAGMA user_version = 44;")).unwrap();
            conn.execute("INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)", [seed.to_string()])
                .unwrap();
        }
        let ledger = Ledger::open(&path).unwrap();
        let state = ledger.global_rules_state().unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("Answer in English.", ""));
        assert_eq!(state.rules.for_role(MemberRole::Advisor), ("Answer in English.", ""));
        assert_eq!(state.rules.for_role(MemberRole::Worker), ("Answer in English.", "Run tests."));
        assert_eq!(state.rules.for_role(MemberRole::Reviewer), ("Answer in English.", "Cite lines."));
        let archive = state.architect_archive.clone().expect("archive written once");
        assert!(archive.resolved_at_ms > 0, "expected real epoch ms timestamp");
        assert_eq!(archive.architect, stock_arch);
        assert_eq!(archive.advisor, stock_adv);
        let raw_once = stored_global_rules(&ledger);
        assert_eq!(raw_once["v"], serde_json::json!(1));
        assert_eq!(raw_once["extra"], serde_json::json!({"keep": [1, 2]}));
        assert_eq!(raw_once["roles"]["future_role"], serde_json::json!("Stay."));
        assert!(raw_once["roles"].get("architect").is_none());
        assert!(raw_once["roles"].get("advisor").is_none());
        assert_eq!(raw_once["architect_merge_archive"]["v"], serde_json::json!(1));
        let raw_str_once = raw_string(&ledger);
        drop(ledger);

        // Reopen is an idempotent NO-OP (exact same JSON string & resolved_at_ms).
        let reopened = Ledger::open(&path).unwrap();
        assert_eq!(raw_string(&reopened), raw_str_once);
        assert_eq!(reopened.global_rules_state().unwrap(), state);
    }

    // 2. alpha.33 custom pair & unresolved alpha.34 conflict on layout 45 ->
    //    active architect empty, advisor removed, both backed up once;
    //    post-transition save / "Use recommended rules" / clear + reopen never reapplies old text
    //    and keeps the archive intact.
    {
        let seed = r#"{"v":1,"all":"Be concise.","roles":{"architect":"Custom arch.","advisor":"Custom adv."}}"#;
        let (_tmp, path, ledger) = reopen_with(seed);
        let state = ledger.global_rules_state().unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("Be concise.", ""));
        let archive = state.architect_archive.clone().expect("archive");
        assert_eq!((archive.architect.as_str(), archive.advisor.as_str()), ("Custom arch.", "Custom adv."));
        assert!(stored_global_rules(&ledger).get("roles").is_none(), "empty roles object removed");

        // Save new unified architect rules (e.g. "Use recommended rules") and reopen -> preserved.
        let saved = ledger
            .global_rules_patch_state(None, &[role_rules(MemberRole::Architect, "Recommended unified rules.")])
            .unwrap();
        assert_eq!(saved.rules.for_role(MemberRole::Architect), ("Be concise.", "Recommended unified rules."));
        assert_eq!(saved.architect_archive, Some(archive.clone()));
        drop(ledger);

        let reopened = Ledger::open(&path).unwrap();
        let after_save_reopen = reopened.global_rules_state().unwrap();
        assert_eq!(after_save_reopen, saved);

        // Clear architect rules and reopen -> stays empty (no automatic reapplication), archive kept.
        let cleared = reopened.global_rules_patch_state(None, &[role_rules(MemberRole::Architect, "")]).unwrap();
        assert_eq!(cleared.rules.for_role(MemberRole::Architect), ("Be concise.", ""));
        assert_eq!(cleared.architect_archive, Some(archive));
        drop(reopened);

        let reopened_cleared = Ledger::open(&path).unwrap();
        assert_eq!(reopened_cleared.global_rules_state().unwrap(), cleared);
    }

    // 3. Legacy advisor-only -> active architect empty, advisor removed, archive has architect: "".
    {
        let seed = r#"{"v":1,"roles":{"advisor":"Advise only."}}"#;
        let (_tmp, path, ledger) = reopen_with(seed);
        let state = ledger.global_rules_state().unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("", ""));
        let archive = state.architect_archive.clone().expect("archive");
        assert_eq!((archive.architect.as_str(), archive.advisor.as_str()), ("", "Advise only."));
        assert!(stored_global_rules(&ledger).get("roles").is_none());
        let after_once = raw_string(&ledger);
        drop(ledger);
        assert_eq!(raw_string(&Ledger::open(&path).unwrap()), after_once);
    }

    // 4. Already-resolved alpha.34 with unified architect + existing archive -> preserved untouched.
    {
        let seed = r#"{"v":1,"architect_merge_archive":{"v":1,"resolved_at_ms":12345,"architect":"Old A","advisor":"Old B"},"roles":{"architect":"Unified choice."}}"#;
        let (_tmp, _path, ledger) = reopen_with(seed);
        assert_eq!(raw_string(&ledger), seed);
        let state = ledger.global_rules_state().unwrap();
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
        assert_eq!(raw_string(&ledger), seed);
        let state = ledger.global_rules_state().unwrap();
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
        assert_eq!(raw_string(&ledger), seed);
        let state = ledger.global_rules_state().unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("", "Lone architect rule."));
        assert_eq!(state.architect_archive, None);
    }

    // 7. Empty "advisor": "" alongside nonempty roles.architect -> cleans up only empty "advisor",
    //    preserving nonempty roles.architect and any existing archive; lone empty "advisor": "" removes "roles".
    {
        let seed = r#"{"v":1,"architect_merge_archive":{"v":1,"resolved_at_ms":77,"architect":"A","advisor":"B"},"roles":{"architect":"Keep me.","advisor":""}}"#;
        let (_tmp, _path, ledger) = reopen_with(seed);
        let state = ledger.global_rules_state().unwrap();
        assert_eq!(state.rules.for_role(MemberRole::Architect), ("", "Keep me."));
        assert_eq!(
            state.architect_archive,
            Some(RoleRulesArchive { resolved_at_ms: 77, architect: "A".into(), advisor: "B".into() })
        );
        let raw = stored_global_rules(&ledger);
        assert!(raw["roles"].get("advisor").is_none());
        assert_eq!(raw["roles"]["architect"], serde_json::json!("Keep me."));

        let sole_empty_adv = r#"{"v":1,"roles":{"advisor":""}}"#;
        let (_tmp2, _path2, ledger2) = reopen_with(sole_empty_adv);
        assert_eq!(stored_global_rules(&ledger2), serde_json::json!({"v": 1}));
        assert_eq!(ledger2.global_rules_state().unwrap().architect_archive, None);
    }

    // 8a. Existing v1 archive that ALREADY covers the incoming active texts -> reused directly
    //     with no duplicate backup key added, while clearing legacy active architect/advisor.
    {
        let archive_json = r#"{"v":1,"resolved_at_ms":100,"architect":"Arch.","advisor":"Adv."}"#;
        let seed = format!(
            r#"{{"v":1,"architect_merge_archive":{archive_json},"roles":{{"architect":"Arch.","advisor":"Adv.","worker":"Code."}}}}"#
        );
        let (_tmp, path, ledger) = reopen_with(&seed);
        let raw = stored_global_rules(&ledger);
        assert_eq!(raw["architect_merge_archive"], serde_json::from_str::<serde_json::Value>(archive_json).unwrap());
        assert!(raw.get("architect_transition_backup").is_none());
        assert!(raw["roles"].get("architect").is_none());
        assert!(raw["roles"].get("advisor").is_none());
        assert_eq!(
            ledger.global_rules_state().unwrap().architect_archive,
            Some(RoleRulesArchive { resolved_at_ms: 100, architect: "Arch.".into(), advisor: "Adv.".into() })
        );
        drop(ledger);
        assert_eq!(
            Ledger::open(&path).unwrap().global_rules_state().unwrap().architect_archive,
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
        let raw = stored_global_rules(&ledger);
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
                .global_rules_state()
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
        reopened.global_rules_patch_state(None, &[role_rules(MemberRole::Architect, "Fresh unified.")]).unwrap();
        check_recoverable(&reopened, "after save");
        reopened.global_rules_patch_state(None, &[role_rules(MemberRole::Architect, "")]).unwrap();
        drop(reopened);
        let final_store = Ledger::open(&path).unwrap();
        check_recoverable(&final_store, "after clear + reopen");
        assert_eq!(
            stored_global_rules(&final_store)["architect_merge_archive"],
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
        let raw_a = stored_global_rules(&ledger_a);
        let raw_b = stored_global_rules(&ledger_b);
        assert_eq!(raw_a["architect_merge_archive"]["architect"], serde_json::json!(existing_hr));
        assert_eq!(raw_b["architect_merge_archive"]["architect"], serde_json::json!(existing_hr));
        assert_eq!(raw_a["architect_transition_backup"]["architect"], serde_json::json!("Check privacy."));
        assert_eq!(raw_b["architect_transition_backup"]["architect"], serde_json::json!("Review dependencies."));
        assert_ne!(
            raw_a["architect_transition_backup"]["architect"], raw_b["architect_transition_backup"]["architect"],
            "distinct standalone blocks must produce distinct stored backup records"
        );
        // Reopen, save, clear, and reopen: both stored blocks remain intact and readable.
        ledger_a.global_rules_patch_state(None, &[role_rules(MemberRole::Architect, "New A.")]).unwrap();
        ledger_a.global_rules_patch_state(None, &[role_rules(MemberRole::Architect, "")]).unwrap();
        drop(ledger_a);
        let reopened_a = Ledger::open(&path_a).unwrap();
        let final_raw_a = stored_global_rules(&reopened_a);
        assert_eq!(final_raw_a["architect_merge_archive"]["architect"], serde_json::json!(existing_hr));
        assert_eq!(final_raw_a["architect_transition_backup"]["architect"], serde_json::json!("Check privacy."));
        let view_a = reopened_a.global_rules_state().unwrap().architect_archive.unwrap();
        assert!(view_a.architect.contains(existing_hr) && view_a.architect.ends_with("Check privacy."));
        drop(ledger_b);
        let reopened_b = Ledger::open(&path_b).unwrap();
        assert_eq!(
            stored_global_rules(&reopened_b)["architect_transition_backup"]["architect"],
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
        let raw = stored_global_rules(&ledger);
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
        let archive = reopened.global_rules_state().unwrap().architect_archive.unwrap();
        assert!(archive.architect.contains("Orig A") && archive.architect.contains("Incoming A"));
        assert!(archive.advisor.contains("Orig B") && archive.advisor.contains("Incoming B"));
    }

    // 9. Invalid UTF-8 TEXT (`CAST(x'FF' AS TEXT)`) and raw BLOB (`x'7B7D'`) in
    //    `app_settings['global_rules']` must NEVER brick host startup (`Ledger::open`); both are
    //    skipped unchanged on open and reopen.
    for (label, insert_sql, expected_bytes) in [
        (
            "invalid utf8 text",
            "INSERT INTO app_settings (key, value) VALUES ('global_rules', CAST(x'FF' AS TEXT))",
            vec![0xFFu8],
        ),
        ("raw blob", "INSERT INTO app_settings (key, value) VALUES ('global_rules', x'7B7D')", vec![0x7Bu8, 0x7D]),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        drop(Ledger::open(&path).unwrap());
        {
            let conn = Connection::open(&path).unwrap();
            conn.execute(insert_sql, []).unwrap();
        }
        let reopened = Ledger::open(&path).unwrap_or_else(|e| panic!("{label}: open must succeed: {e}"));
        let raw_bytes: Vec<u8> = reopened
            .conn()
            .query_row("SELECT CAST(value AS BLOB) FROM app_settings WHERE key = 'global_rules'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(raw_bytes, expected_bytes, "{label}: stored value must remain untouched");
    }
}

/// `T-1479` A1: a layout-44 store an earlier build left with both old roles mixed: eight members
/// in one tier (more than its five, one stopped), two of them alike but for their name, one that left, and
/// `advisor` routes in every state, in line by role and by name. Reopened, every reader decodes
/// each row as written, no raw word is rewritten, the over-full tier stays whole, a new route is
/// written as `architect`, and a receipt holding the old word comes back as saved.
#[test]
fn legacy_layout_44_mixed_store_reopens_every_row_and_state_as_written() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let advisor = |tier| Some(Route { role: MemberRole::Advisor, tier: Some(tier), asked: None });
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
            ("checked", TaskState::Checked, Some(primaries[5].id)),
            ("reopened", TaskState::Reopened, Some(primaries[4].id)),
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
            store.task_set_route(twin.id, Some(Route { role, tier: Some(Tier::Light), asked: None })).unwrap();
            store.task_line_up(twin.id, 5).unwrap();
        }
        store.operation_receipt_put("person", "op-old", "digest", receipt, 6).unwrap();
        let written = (store.all_members_in_project(project.id).unwrap(), store.tasks(project.id).unwrap());
        (project.id, written)
    };

    let store = Ledger::open(&path).unwrap();
    assert_eq!(SCHEMA_VERSION, 47);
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
        .task_set_route(fresh.id, Some(Route { role: MemberRole::Architect, tier: Some(Tier::Light), asked: None }))
        .unwrap();
    assert_eq!(words(&format!("SELECT route_role FROM tasks WHERE id = {}", fresh.id)), ["architect"]);
    assert_eq!(store.operation_receipt_get("person", "op-old").unwrap().unwrap().reply_json, receipt);
}

/// `[OE-09]`: malformed JSON and unexpected JSON shapes never fail database open during startup
/// transition, never fall back from `roles.advisor` to `roles.architect`, hide empty/non-v1
/// archives, and guard against overwriting non-string blocks on patch.
#[test]
fn global_rules_unusual_and_malformed_shapes_open_cleanly_and_guard_writes() {
    let reopen_raw = |raw_val: &str| -> (tempfile::TempDir, Ledger) {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        {
            let _ = Ledger::open(&path).unwrap();
            let conn = Connection::open(&path).unwrap();
            conn.execute(
                "INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [raw_val],
            )
            .unwrap();
        }
        let ledger = Ledger::open(&path).unwrap();
        (tmp, ledger)
    };
    let raw_string = |ledger: &Ledger| -> String {
        ledger
            .one("SELECT value FROM app_settings WHERE key = 'global_rules'", [], |row| Ok(Ok(row.get(0)?)))
            .unwrap()
            .expect("global_rules row")
    };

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
        let (_tmp, ledger) = reopen_raw(untouched);
        assert_eq!(raw_string(&ledger), untouched, "{untouched}");
    }

    // Even if `roles.advisor` is present directly in memory without reopen, `global_rules_state`
    // has ZERO fallback from `advisor` to `architect`.
    let ledger = Ledger::in_memory().unwrap();
    let put_raw = |json: &str| {
        ledger
            .exec(
                "INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [json],
            )
            .unwrap();
    };
    put_raw(r#"{"v":1,"roles":{"advisor":"Legacy only."}}"#);
    assert_eq!(ledger.global_rules_state().unwrap().rules.for_role(MemberRole::Architect), ("", ""));

    // Archive with v != 1 or both blocks empty is omitted from `architect_archive`, yet kept on patch.
    for archive_json in [
        r#"{"v":2,"resolved_at_ms":1,"architect":"A","advisor":"B"}"#,
        r#"{"v":1,"resolved_at_ms":1,"architect":"","advisor":""}"#,
    ] {
        let json = format!(r#"{{"v":1,"architect_merge_archive":{archive_json}}}"#);
        put_raw(&json);
        assert_eq!(ledger.global_rules_state().unwrap().architect_archive, None, "{archive_json}");
        ledger.global_rules_patch_state(Some("Be brief."), &[]).unwrap();
        assert_eq!(
            stored_global_rules(&ledger)["architect_merge_archive"],
            serde_json::from_str::<serde_json::Value>(archive_json).unwrap(),
            "{archive_json}"
        );
    }

    // Non-string `roles.architect` or `all` is refused with `RulesRepairRequired` without mutation;
    // unrelated roles still save cleanly.
    let bad_arch = r#"{"v":1,"roles":{"architect":{"bad":1},"worker":"Run tests."}}"#;
    put_raw(bad_arch);
    for (all, arch_text) in [(None, "Unified."), (None, ""), (Some("Be brief."), "Unified.")] {
        let err = ledger.global_rules_patch_state(all, &[role_rules(MemberRole::Architect, arch_text)]).unwrap_err();
        assert!(matches!(err, LedgerError::RulesRepairRequired(_)), "{err:?}");
        assert_eq!(raw_string(&ledger), bad_arch);
    }
    ledger.global_rules_patch_state(Some("Shared."), &[role_rules(MemberRole::Worker, "Check tests.")]).unwrap();
    assert_eq!(stored_global_rules(&ledger)["roles"]["architect"], serde_json::json!({"bad": 1}));

    // Non-object `roles` or root refuses patch and leaves row untouched.
    for json in [r#"{"v":1,"roles":"architect"}"#, "[1,2]"] {
        put_raw(json);
        let err =
            ledger.global_rules_patch_state(Some("x"), &[role_rules(MemberRole::Worker, "Run tests.")]).unwrap_err();
        assert!(err.to_string().contains("left as it is"), "{err}");
        assert_eq!(raw_string(&ledger), json);
    }
}

/// A populated layout-44 store upgrades cleanly to layout 45, matching fresh 45 (schema, FKs,
/// CHECKs, indexes), survives twice-reopened Rust decoding, and keeps pre-upgrade `tasks.blind == None`.
#[test]
fn a_populated_store_of_layout_44_brought_up_to_45_keeps_blind_null_and_matches_fresh() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let before = {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(concat!(include_str!("../layouts/42.sql"), "PRAGMA user_version = 42;")).unwrap();
        conn.execute_batch(A_ROW_IN_EVERY_TABLE).unwrap();
        conn.execute_batch(
            "INSERT INTO reminders (member_id, task_id, head, run_gen, thread, sent_at_ms) VALUES (2, 3, 2, 3, 'thread', 88);",
        )
        .unwrap();
        conn.execute_batch(concat!(
            include_str!("../upgrades/43.sql"),
            "\n",
            include_str!("../upgrades/44.sql"),
            "\nPRAGMA user_version = 44;"
        ))
        .unwrap();
        // Verify frozen layouts/44.sql matches the upgraded 42->43->44 layout identically.
        let frozen = Connection::open_in_memory().unwrap();
        frozen.execute_batch(include_str!("../layouts/44.sql")).unwrap();
        assert_eq!(layout_of(&conn), layout_of(&frozen));
        rows_of(&conn)
    };
    let kept = as_layout_47(as_layout_46(as_layout_45(before)));
    for _ in 0..2 {
        let store = Ledger::open(&path).unwrap();
        let conn = store.conn();
        assert_eq!(conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
        assert_eq!(retirement_rows(&conn), kept, "every row kept identically across reopen");
        assert_eq!(layout_of(&conn), layout_of(&Ledger::in_memory().unwrap().conn()));
        assert_eq!(conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
        drop(conn);
        // Pre-upgrade tasks decode cleanly with `blind == None`.
        let alpha_tasks = store.tasks(1).unwrap();
        assert_eq!(alpha_tasks.len(), 3);
        assert!(alpha_tasks.iter().all(|t| t.blind.is_none()));
        let beta_tasks = store.tasks(4).unwrap();
        assert_eq!(beta_tasks.len(), 1);
        assert_eq!(beta_tasks[0].blind, None);
    }
    // New tasks after upgrade explicitly store `blind = Some(false | true)`.
    let store = Ledger::open(&path).unwrap();
    let informed = store.task_add(1, "Informed", "b", 100).unwrap();
    let blind = store.task_add_with_blind(1, "Blind", "b", true, 101).unwrap();
    assert_eq!(informed.blind, Some(false));
    assert_eq!(blind.blind, Some(true));
    assert_eq!(store.task(informed.id).unwrap().unwrap().blind, Some(false));
    assert_eq!(store.task(blind.id).unwrap().unwrap().blind, Some(true));
    // CHECK rejects invalid values for `tasks.blind`.
    assert!(store.conn().execute("UPDATE tasks SET blind = 2 WHERE id = ?1", [blind.id]).is_err());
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
                project_id, seq, author_id, author_name, author_role, created_at_ms,
                origin, scope, source_task_id, kind, topic, summary, limitation, basis
             ) VALUES (?1, 2, ?2, 'chief', 'chief', 30, 'save', 'task', ?3, 'finding', 'risk', 'bad src', 'unknown', 'reported')",
            params![a.id, m_a.id, t_b.id],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO project_memory (
                project_id, seq, author_id, author_name, author_role, created_at_ms,
                origin, scope, source_task_id, kind, topic, summary, limitation, basis
             ) VALUES (?1, 3, ?2, 'chief', 'chief', 31, 'save', 'project', NULL, 'finding', 'risk', 'bad author', 'unknown', 'reported')",
            params![a.id, m_b.id],
        )
        .unwrap();
    store
        .conn()
        .execute(
            "INSERT INTO project_memory (
                project_id, seq, author_id, author_name, author_role, created_at_ms,
                origin, scope, source_task_id, kind, topic, summary, limitation, basis, supersedes_id
             ) VALUES (?1, 4, ?2, 'chief', 'chief', 32, 'save', 'project', NULL, 'finding', 'risk', 'bad sup', 'unknown', 'reported', ?3)",
            params![a.id, m_a.id, mem_b.id],
        )
        .unwrap();

    // Both `memory_list_project` AND `memory_get_by_seq` suppress all 3 tampered rows while
    // preserving the genuinely detached row (seq=1, source_task_id=NULL).
    let list_a = store.memory_list_project(a.id).unwrap();
    assert_eq!(list_a.len(), 1, "tampered cross-project edges must be suppressed: {list_a:?}");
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
fn project_memory_check_rejects_null_attempt_and_verdict_on_fresh_and_upgraded_45() {
    let tmp = tempfile::tempdir().unwrap();
    let fresh = tmp.path().join("fresh45.sqlite3");
    let upgraded = tmp.path().join("upgraded45.sqlite3");
    a_store_of_layout(&upgraded, 44);

    for (label, path) in [("fresh", fresh), ("upgraded-44-to-45", upgraded)] {
        let store = Ledger::open(&path).unwrap();
        let p = store.project_add("chk45", "Check 45", "/chk45", 10).unwrap();

        let bad_attempt = store.conn().execute(
            "INSERT INTO project_memory (
                project_id, seq, author_id, author_name, author_role, created_at_ms,
                origin, scope, source_task_id, kind, topic, summary, limitation, basis, attempt, verdict
             ) VALUES (?1, 1, NULL, 'you', 'person', 11, 'save', 'project', NULL, 'attempt', 'change', 'x', 'unknown', 'reported', NULL, NULL)",
            [p.id],
        );
        assert!(bad_attempt.is_err(), "{label}: kind='attempt' with attempt=NULL must fail SQLite CHECK");

        let bad_verdict = store.conn().execute(
            "INSERT INTO project_memory (
                project_id, seq, author_id, author_name, author_role, created_at_ms,
                origin, scope, source_task_id, kind, topic, summary, limitation, basis, attempt, verdict
             ) VALUES (?1, 2, NULL, 'you', 'person', 12, 'save', 'project', NULL, 'verification', 'test', 'x', 'unknown', 'reported', NULL, NULL)",
            [p.id],
        );
        assert!(bad_verdict.is_err(), "{label}: kind='verification' with verdict=NULL must fail SQLite CHECK");
    }
}

#[test]
fn message_subject_member_id_persists_enforces_fk_and_upgrades_from_44_to_45() {
    let tmp = tempfile::tempdir().unwrap();
    let fresh = tmp.path().join("fresh45.sqlite3");
    let upgraded = tmp.path().join("upgraded45.sqlite3");
    a_store_of_layout(&upgraded, 44);
    // Insert a pre-45 Board -> Person alert into layout 44 before upgrading.
    {
        let conn = Connection::open(&upgraded).unwrap();
        conn.execute(
            "INSERT INTO messages (project_id, to_member, from_member, from_board, task_id, kind, body, created_at_ms)
             VALUES (1, NULL, NULL, 1, NULL, 'note', 'Legacy pre-45 alert', 50)",
            [],
        )
        .unwrap();
    }

    for (label, path, had_legacy) in [("fresh", fresh, false), ("upgraded-44-to-45", upgraded, true)] {
        let store = Ledger::open(&path).unwrap();
        if had_legacy {
            let legacy = store
                .messages_for_person(1)
                .unwrap()
                .into_iter()
                .find(|m| m.body == "Legacy pre-45 alert")
                .expect("legacy alert preserved across 44->45 upgrade");
            assert_eq!(legacy.subject_member_id, None, "{label}: pre-45 alert must decode with subject_member_id=None");
        }
        let p = store.project_add("subj45", "Subject 45", "/subj45", 10).unwrap();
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
        assert_eq!(msg.subject_member_id, Some(c1.id), "{label}");
        assert_eq!(store.message(msg.id).unwrap().unwrap().subject_member_id, Some(c1.id), "{label}");
        assert_eq!(store.history_message(msg.id).unwrap().unwrap().subject_member_id, Some(c1.id), "{label}");
        assert_eq!(store.messages_for_person(p.id).unwrap()[0].subject_member_id, Some(c1.id), "{label}");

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
        assert!(bad_fk.is_err(), "{label}: invalid subject_member_id must fail FK check");
        assert_eq!(
            store.conn().prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(),
            0,
            "{label}"
        );
    }
}

/// A populated layout-45 store upgrades cleanly to layout 46, matching fresh 46 (DDL, FKs, CHECKs,
/// indexes) and surviving twice-reopened Rust decoding.
#[test]
fn a_populated_store_of_layout_45_brought_up_to_46_matches_fresh_and_reopens_twice() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let before = {
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(concat!(include_str!("../layouts/44.sql"), "PRAGMA user_version = 44;")).unwrap();
        conn.execute_batch(concat!(include_str!("../upgrades/45.sql"), "\nPRAGMA user_version = 45;")).unwrap();
        // Verify frozen layouts/45.sql matches the upgraded 44->45 layout identically.
        let frozen = Connection::open_in_memory().unwrap();
        frozen.execute_batch(include_str!("../layouts/45.sql")).unwrap();
        assert_eq!(layout_of(&conn), layout_of(&frozen));

        conn.execute_batch(
            "PRAGMA foreign_keys = ON;
             INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'alpha', 'Alpha', '/shared', 10);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
               VALUES (1, 1, 'chief', 'chief', 'claude', '[]', 'p-chief', 11);
             INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms, blind)
               VALUES (1, 1, 'Task 1', 'Do it', 'working', 1, 12, 12, 0);
             INSERT INTO project_memory (project_id, seq, author_id, author_name, author_role, created_at_ms,
                                         origin, scope, source_task_id, kind, topic, summary)
               VALUES (1, 1, 1, 'chief', 'chief', 13, 'save', 'project', NULL, 'decision', 'choice', 'Keep it simple.');",
        )
        .unwrap();
        rows_of(&conn)
    };
    let kept = as_layout_47(as_layout_46(before));
    for _ in 0..2 {
        let store = Ledger::open(&path).unwrap();
        let conn = store.conn();
        assert_eq!(conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), SCHEMA_VERSION);
        assert_eq!(retirement_rows(&conn), kept, "every pre-46 row preserved across reopen");
        assert_eq!(layout_of(&conn), layout_of(&Ledger::in_memory().unwrap().conn()));
        assert_eq!(conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
        drop(conn);
        assert_eq!(store.projects().unwrap().len(), 1);
        assert_eq!(store.tasks(1).unwrap().len(), 1);
        assert_eq!(store.memory_list_project(1).unwrap().len(), 1);
        assert!(store.specs_list(1, None).unwrap().is_empty());
    }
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
    let _ = store.spec_criterion_set_accepted(alpha.id, s1.id, 3, true, Some("lead1"), 202).unwrap().unwrap();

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
    assert_eq!(criteria[2].accepted_by.as_deref(), Some("lead1"));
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
fn quota_thresholds_are_sorted_independent_and_persistent_on_schema_47() {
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
    assert_eq!(SCHEMA_VERSION, 47);
    assert_eq!(store.conn().query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0)).unwrap(), 47);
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

/// Layout 45 -> 46 upgrade backfills `source_cancelled = 1` for existing `project_memory` rows
/// citing a cancelled task while keeping finished/project entries at `0`, preserves `supersedes_id`
/// FKs and row IDs, matches fresh layout 46 DDL, and enforces the all-NULL/all-NOT-NULL withdrawal
/// CHECK invariant (`[OE-10]`, `[OE-11]`).
#[test]
fn layout_45_upgrade_to_46_backfills_source_cancelled_and_enforces_withdraw_check() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("layout-45-memory.sqlite3");
    {
        let conn = Connection::open(&path).unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        conn.execute_batch(concat!(include_str!("../layouts/45.sql"), "PRAGMA user_version = 45;")).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'alpha', 'Alpha', '/tmp/a', 100);
             INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms)
             VALUES (1, 1, 'w1', 'worker', 'pi', '[]', 'p-w1', 101);
             INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms, blind)
             VALUES
               (10, 1, 'Cancelled task', 'Aborted', 'cancelled', 1, 110, 111, 0),
               (11, 1, 'Finished task', 'Done', 'finished', 1, 112, 113, 0);
             INSERT INTO project_memory (
               id, project_id, seq, author_id, author_name, author_role, created_at_ms,
               origin, scope, source_task_id, kind, topic, summary, limitation, basis,
               task_outcome, attempt, verdict, supersedes_id
             ) VALUES
               (1, 1, 1, 1, 'w1', 'worker', 120, 'save', 'task', 10, 'finding', 'risk', 'From cancelled task.', 'unknown', 'observed', NULL, NULL, NULL, NULL),
               (2, 1, 2, 1, 'w1', 'worker', 121, 'finish', 'task', 11, 'decision', 'choice', 'From finished task.', 'none_stated', 'observed', 'success', NULL, NULL, NULL),
               (3, 1, 3, NULL, 'you', 'person', 122, 'save', 'project', NULL, 'decision', 'requirement', 'Project rule.', 'none_stated', 'observed', NULL, NULL, NULL, 2);",
        )
        .unwrap();
    }

    let store = Ledger::open(&path).unwrap();
    {
        let conn = store.conn();
        assert_eq!(layout_of(&conn), layout_of(&Ledger::in_memory().unwrap().conn()));
        assert_eq!(conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
        assert_eq!(integrity, "ok");
    }

    let m1 = store.memory_get_by_seq(1, 1).unwrap().unwrap();
    let m2 = store.memory_get_by_seq(1, 2).unwrap().unwrap();
    let m3 = store.memory_get_by_seq(1, 3).unwrap().unwrap();
    assert!(m1.source_task_cancelled, "cancelled task memory must be backfilled source_cancelled = 1");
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
}

/// A spec shows the current Decisions and Verifications of its directly linked tasks, derived as
/// it is read, beside what is linked to it by hand: each record once, with where it came from;
/// never copied into `spec_memory_links`, never across projects (`T-1916`).
#[test]
fn spec_memory_derives_linked_tasks_decisions_and_verifications_at_read_time() {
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

    // Only the linked tasks' current Decisions and Verifications show: a finding or attempt does
    // not, a superseded or withdrawn record does not, nor a replacement from no linked task.
    let derived = |rec: &MemoryRecord| (rec.seq, false, rec.source_task_id);
    assert_eq!(
        shown(p.id, spec.id),
        [&decision, &verification, &replacement, &from_dropped, &done_derived, &done_both].map(derived)
    );

    // A cancelled task's records go while it is still linked, and stay gone once it is deleted.
    store.task_set_state(dropped.id, TaskState::Cancelled, 31).unwrap();
    assert_eq!(store.spec_task_ids(p.id, spec.id).unwrap(), [linked.id, dropped.id, done.id]);
    assert_eq!(shown(p.id, spec.id), [&decision, &verification, &replacement, &done_derived, &done_both].map(derived));
    store.task_delete(dropped.id, 32).unwrap();
    // A finished task's deleted: its link goes with it, so only a record linked by hand stays.
    store.task_set_state(done.id, TaskState::Finished, 33).unwrap();
    assert!(store.spec_link_memory(p.id, spec.id, done_both.seq).unwrap());
    store.task_delete(done.id, 34).unwrap();
    assert_eq!(
        shown(p.id, spec.id),
        [derived(&decision), derived(&verification), derived(&replacement), (done_both.seq, true, None)]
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
            (finding.seq, true, None),
            (attempt.seq, true, None),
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
    assert!(store.spec_link_memory(p.id, spec.id, decision.seq).unwrap());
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
}

/// Rebuilding `project_memory` during the layout 45 -> 46 upgrade MUST preserve the prior
/// `sqlite_sequence` high-water mark so internal `project_memory.id` values are never reused when
/// either the newest project or all projects were deleted before upgrade (`T-1636` finding #3).
#[test]
fn layout_45_upgrade_to_46_preserves_project_memory_sqlite_sequence_high_water_mark() {
    use cf_proto::{MemoryBasis, MemoryKind, MemoryLimitation, MemoryOrigin, MemoryScope, MemoryTopic};

    let seed_two_projects = |path: &std::path::Path| {
        let conn = Connection::open(path).unwrap();
        conn.pragma_update(None, "foreign_keys", "ON").unwrap();
        conn.execute_batch(concat!(include_str!("../layouts/45.sql"), "PRAGMA user_version = 45;")).unwrap();
        conn.execute_batch(
            "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES
               (1, 'p1', 'P1', '/tmp/p1', 100),
               (2, 'p2', 'P2', '/tmp/p2', 101);
             INSERT INTO project_memory (
               project_id, seq, author_id, author_name, author_role, created_at_ms,
               origin, scope, source_task_id, kind, topic, summary, limitation, basis
             ) VALUES
               (1, 1, NULL, 'you', 'person', 110, 'save', 'project', NULL, 'finding', 'risk', 'P1 note', 'unknown', 'observed'),
               (2, 1, NULL, 'you', 'person', 111, 'save', 'project', NULL, 'finding', 'risk', 'P2 note', 'unknown', 'observed');",
        )
        .unwrap();
        conn
    };

    // Case 1: delete the newest project (`p2`, id = 2) -> surviving row has id = 1, sequence was 2.
    let tmp = tempfile::tempdir().unwrap();
    let case1_path = tmp.path().join("case1.sqlite3");
    {
        let conn = seed_two_projects(&case1_path);
        conn.execute("DELETE FROM projects WHERE id = 2", []).unwrap();
    }
    let store1 = Ledger::open(&case1_path).unwrap();
    let seq1: i64 = store1
        .conn()
        .query_row("SELECT seq FROM sqlite_sequence WHERE name = 'project_memory'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(seq1, 2, "high-water mark 2 must survive deletion of newest project across 45->46");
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
            summary: Some("After upgrade"),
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
        let conn = seed_two_projects(&case2_path);
        conn.execute("DELETE FROM projects", []).unwrap();
    }
    let store2 = Ledger::open(&case2_path).unwrap();
    let seq2: i64 = store2
        .conn()
        .query_row("SELECT seq FROM sqlite_sequence WHERE name = 'project_memory'", [], |r| r.get(0))
        .unwrap();
    assert_eq!(seq2, 2, "high-water mark 2 must survive empty project_memory across 45->46");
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
        TaskState::Checked,
        TaskState::Reopened,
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
