use super::*;
use crate::schema::{KEPT_FROM, UPGRADES};
use rusqlite::Connection;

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
        backup_of: None,
        own_hands: false,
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
                backup_of: None,
                own_hands: false,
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
                backup_of: None,
                own_hands: false,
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

#[test]
fn quota_holds_legacy_upgrade_removes_only_manual_switches_across_reopens() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_layout(&path, 37);
    let conn = Connection::open(&path).unwrap();
    let (history, active, manual) = seed_quota_holds(&conn);
    let kept: QuotaHolds = history.union(&active).cloned().collect();
    let seeded: QuotaHolds = kept.union(&manual).cloned().collect();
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
    let kept: QuotaHolds = history.union(&active).cloned().collect();
    assert_eq!(raw_quota_holds(&conn), kept.union(&manual).cloned().collect());
    conn.execute_batch(
        "UPDATE members SET own_hands = 1 WHERE id = 1;
         UPDATE tasks SET lined_seq = 5 - id WHERE state = 'lined';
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
            let raw = store.member_cooldown_raw(*id).unwrap().unwrap();
            assert_eq!(raw.reason, *reason);
            assert_eq!(raw.until_ms, *until as u64);
            let operative = active.contains(&(*id, *until, reason.clone()));
            assert_eq!(store.member_cooldown_active(*id, 0).unwrap(), operative.then_some(raw), "{reason:?}");
        }
        for (id, _, _) in &manual {
            assert!(store.member_cooldown_raw(*id).unwrap().is_none());
        }
        let worker = store.member_by_pass("p-1").unwrap().unwrap();
        assert!(worker.stopped && worker.own_hands);
        assert_eq!(store.open_task_of(1).unwrap().unwrap().title, "In hand");
        assert_eq!(store.lined_for(1).unwrap().iter().map(|t| t.id).collect::<Vec<_>>(), [3, 2]);
        assert_eq!(store.unread_for_member(1).unwrap()[0].body, "T-1: In hand");
        let h = store.pending_handoff_get(1).unwrap().unwrap();
        assert_eq!((h.stage_id, h.from_member, h.to_member, h.created_at_ms), (1, 1, 2, 12));
        assert_eq!(h.why, "old stage");
        assert!(!h.after_turn && !h.blocked && h.asked_by == Party::Board);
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
    for (id, reason) in [
        (1, "quota reached: "),
        (2, "Fable limit reached · routing pause 60 min · provider reset about 68 h 0 min after refusal"),
        (3, "account out of credit"),
        (4, "Fable limit reached · routing pause 60 min"),
        (5, "model unavailable or moved"),
        (6, "repeated harness errors"),
        (7, "unknown"),
    ] {
        let name = format!("w{id}");
        let m = store.member_add(&member(project.id, &name, MemberRole::Worker, &name), 0).unwrap();
        store.member_cooldown_set(m.id, 100 + id, reason).unwrap();
    }
    let idle = store.member_add(&member(other.id, "idle", MemberRole::Worker, "idle"), 0).unwrap();
    store.member_cooldown_set(idle.id, 103, "unknown").unwrap();
    // The earliest lined wake skips the stale history rows (101 to 103) for the operative 104.
    for (now, next) in [(0, Some(104)), (104, Some(105)), (105, Some(106)), (106, Some(107)), (107, None)] {
        assert_eq!(store.cooldown_holding_work_until(now).unwrap(), next);
    }
    assert!(store.member_cooldown_active(4, 104).unwrap().is_none());
    assert!(store.member_cooldown_raw(4).unwrap().is_some());
    for duration in ["+1 h 0", "0 h +1", " 1 h 0", "1 h  0", "1 h 0 ", "0 h 01", "-1 h 2", "1 h 2\n"] {
        let reason = format!("quota reached; resets in about {duration} min: provider");
        store.member_cooldown_set(1, 99, &reason).unwrap();
        assert!(store.member_cooldown_active(1, 0).unwrap().is_some(), "{duration:?}");
    }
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
    let shown: Vec<String> = members
        .iter()
        .map(|m| format!("{} {:?} {:?} {:?} {:?}", m.name, m.role, m.roles, m.tier, m.backup_of))
        .collect();
    assert_eq!(
        shown,
        [
            "w1 Worker [Worker] Some(Standard) None",
            "w2 Worker [Worker] Some(Standard) None",
            "lead1 Lead [Lead] None None",
            "r1 Reviewer [Reviewer] Some(Complex) None",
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
        let store = Ledger::open(&path).unwrap();
        assert_eq!(layout_of(&store.conn()), want, "layout {version} brought up");
    }
    // Layout 26 as its second build made it.
    let path = tmp.path().join("board-26-e930be0.sqlite3");
    a_store_of_layout_file(&path, 26, "26-e930be0");
    let store = Ledger::open(&path).unwrap();
    assert_eq!(layout_of(&store.conn()), want, "layout 26 of e930be0 brought up");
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
    Connection::open(&path).unwrap().pragma_update(None, "user_version", 99).unwrap();
    assert!(matches!(Ledger::open(&path), Err(LedgerError::Newer { found: 99, .. })));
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

    // Pending handoffs
    store.pending_handoff_seed_legacy(1, 1, 1, "quota", 100).unwrap();
    assert_eq!(store.pending_handoff_get(1).unwrap().unwrap().why, "quota");
    store.pending_handoff_clear(1).unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());

    // Cooldowns
    store.member_cooldown_set(1, 500, "quota").unwrap();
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
    let backup = store.member(2).unwrap().unwrap();
    assert!(backup.roles.is_empty(), "backup keeps empty roles");
    assert!(backup.slots().is_empty());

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

    // `NewMember.own_hands` writes directly onto the inserted coordinator row.
    let chief = store
        .member_add(&NewMember { own_hands: true, ..member(1, "chief", MemberRole::Chief, "p-chief") }, 300)
        .unwrap();
    assert!(chief.own_hands);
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
    // Chief keeps own_hands; leads have own_hands cleared.
    let chief = store.member(2).unwrap().unwrap();
    let lead1 = store.member(3).unwrap().unwrap();
    let lead1_bk = store.member(4).unwrap().unwrap();
    let lead_solo = store.member(20).unwrap().unwrap();
    assert!(chief.own_hands && chief.standing());
    assert!(!lead1.own_hands && lead1.standing());
    assert!(!lead1_bk.standing(), "Lead backup is not a standing seat");
    assert!(!lead_solo.own_hands);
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
    // switches.swap defaults to false and round-trips true + why.
    let existing_sw = store.switch_of(2).unwrap().unwrap();
    assert!(!existing_sw.swap && existing_sw.why.is_none());
    store
        .switch_set(
            3,
            &Switch {
                harness: "codex".into(),
                model: Some("gpt-5".into()),
                effort: None,
                model_name: None,
                asked_at_ms: 99,
                swap: true,
                why: Some("quota exhausted".into()),
                skip_history: false,
            },
        )
        .unwrap();
    let swapped = store.switch_of(3).unwrap().unwrap();
    assert!(swapped.swap && swapped.why.as_deref() == Some("quota exhausted"));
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
        "index messages_of_project_task CREATE INDEX messages_of_project_task ON messages (project_id, task_id, id)",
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
        "UPDATE messages SET reply_to = NULL WHERE project_id = ?1",
        "DELETE FROM messages WHERE project_id = ?1",
        "DELETE FROM earlier_conversations WHERE member_id IN (SELECT id FROM members WHERE project_id = ?1)",
        "UPDATE tasks SET parent_feature_id = NULL, continue_from_task_id = NULL WHERE project_id = ?1",
        "DELETE FROM tasks WHERE project_id = ?1",
        "UPDATE members SET backup_of = NULL WHERE project_id = ?1",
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
            swap: false,
            why: None,
            skip_history: false,
        }
    );
    let fresh = Switch {
        harness: "claude".into(),
        model: None,
        effort: None,
        model_name: None,
        asked_at_ms: 30,
        swap: false,
        why: None,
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
        ledger.message_add(&NewMessage { project_id: project.id, to, from, task_id, kind, body, reply_to }, 3).unwrap()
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
/// came at schema 37; 38 adds only `messages.revision`, `T-606`), empty until written, kept
/// across the store being opened again, empty blocks left out of the row, and read back in
/// canonical form.
#[test]
fn global_rules_read_empty_until_written_and_back_in_role_order() {
    assert_eq!(crate::schema::SCHEMA_VERSION, 39);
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

fn quota_fact() -> Refusal {
    Refusal {
        member_id: 1,
        task_id: Some(1),
        kind: RefusalKind::Usage,
        heading: "Fable limit reached".into(),
        at_ms: 100,
        provider_reset_ms: Some(500),
        coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
        to_member_id: None,
        told: false,
        stage_id: None,
    }
}

fn quota_request(run: HandoffRun<'_>) -> HandoffRequest<'_> {
    HandoffRequest {
        task_id: 1,
        from_member: 1,
        to_member: 2,
        why: "move",
        asked_by: Party::Board,
        run,
        reservation: None,
    }
}

fn quota_reservation(op_id: &str) -> Reservation<'_> {
    Reservation { caller_scope: "lead", op_id, request_digest: "digest", interrupted_json: "blocked" }
}

#[test]
fn quota_attempts_standing_uniqueness_notes_and_deletion() {
    let ledger = Ledger::in_memory().unwrap();
    quota_work(&ledger);
    let mut seat = Refusal {
        task_id: None,
        kind: RefusalKind::Credit,
        heading: "account out of credit".into(),
        provider_reset_ms: None,
        coverage: RefusalCoverage::Swapped,
        to_member_id: Some(3),
        ..quota_fact()
    };
    ledger.refusal_record(&quota_fact()).unwrap();
    assert!(ledger.refusal_record(&quota_fact()).is_err());
    ledger.refusal_record(&seat).unwrap();
    assert!(ledger.refusal_record(&seat).is_err());
    assert_eq!(ledger.member_refusals(1).unwrap().len(), 2);
    ledger.exec("DELETE FROM members WHERE id = 3", []).unwrap();
    seat.to_member_id = None;
    assert_eq!(ledger.refusal(1, None).unwrap(), Some(seat.clone()));
    ledger.refusal_end(1, None).unwrap();
    seat.coverage = RefusalCoverage::Blocked;
    seat.to_member_id = Some(2);
    ledger.refusal_record(&seat).unwrap();
    assert_eq!(ledger.refusal(1, None).unwrap(), Some(seat.clone()));
    for why in [
        HeldWhy::AlreadySwapped,
        HeldWhy::BackupBusy(2),
        HeldWhy::BackupLeft,
        HeldWhy::BackupStopped,
        HeldWhy::BackupHeld(BackupHold::Model),
        HeldWhy::BackupHeld(BackupHold::Errors),
        HeldWhy::BackupHeld(BackupHold::Other),
    ] {
        ledger.refusal_end(1, None).unwrap();
        seat.coverage = RefusalCoverage::Held(why);
        ledger.refusal_record(&seat).unwrap();
        assert_eq!(ledger.refusal(1, None).unwrap(), Some(seat.clone()));
        assert!(ledger.refusal_mark_told(1).unwrap());
        assert!(!ledger.refusal_mark_told(1).unwrap());
        assert!(ledger.refusal(1, None).unwrap().unwrap().told);
    }
    assert!(!ledger.task(1).unwrap().unwrap().told);
    assert!(ledger.task_held(1).unwrap());
    assert!(!ledger.task_held(2).unwrap());
    ledger.task_delete(1, 150).unwrap();
    assert_eq!(ledger.member_refusals(1).unwrap().len(), 1);
    ledger.project_remove(1).unwrap();
    assert!(ledger.member_refusals(1).unwrap().is_empty());
}

#[test]
fn quota_ending_hold_replacement_and_receipts_are_one_atomic_change() {
    let ledger = Ledger::in_memory().unwrap();
    let run = quota_work(&ledger);
    ledger
        .atomic::<_, LedgerError>(|| {
            ledger.refusal_record(&quota_fact())?;
            ledger.protect_stop(&run)?;
            Ok(())
        })
        .unwrap();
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
    assert_eq!(ledger.task_refusal(1).unwrap(), Some(quota_fact()));
    assert_eq!(ledger.stop_protection(&run).unwrap().unwrap().stage_id, None);
    assert!(ledger.pending_handoff_discard(1, first).is_err());
    ledger.pending_handoff_clear(1).unwrap();
    ledger.pending_handoff_seed_legacy(1, 1, 3, "legacy", 102).unwrap();
    assert_eq!(ledger.pending_handoff_get(1).unwrap().unwrap().stage_id, second);
    let finish = |id| ledger.pending_handoff_finish(1, id, HandoffOutcome::Moved, Some("moved"), 104);
    assert!(matches!(finish(second), Err(LedgerError::StopUnconfirmed)));
    assert!(ledger.record_stop_proof(&run, 103).unwrap());
    assert!(finish(first).is_err());
    assert!(ledger.pending_handoff_finish(1, first, HandoffOutcome::Blocked, Some("blocked"), 104).is_err());
    assert!(ledger.pending_handoff_finish(1, second, HandoffOutcome::Moved, None, 104).is_err());
    assert_eq!(ledger.task_refusal(1).unwrap(), Some(quota_fact()));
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
    let origin = ledger.task_refusal(1).unwrap().unwrap();
    assert_eq!(origin.member_id, 1);
    assert_eq!(origin.coverage, RefusalCoverage::Moved(Party::Member(3)));
    assert_eq!(origin.to_member_id, Some(2));
    assert!(!ledger.task_held(1).unwrap());
    assert!(ledger.member_refusals(2).unwrap().is_empty());
    let backup = Refusal { member_id: 2, coverage: RefusalCoverage::Held(HeldWhy::AlreadyMoved), ..quota_fact() };
    ledger.refusal_record(&backup).unwrap();
    assert!(ledger.task_held(1).unwrap());
    assert_eq!(ledger.task_refusal(1).unwrap().unwrap(), backup);
    assert_eq!(ledger.refusal(1, Some(1)).unwrap().unwrap(), origin);
    ledger.task_refusals_end(1).unwrap();
    assert!(ledger.task_refusal(1).unwrap().is_none());
    assert!(ledger.member_refusals(1).unwrap().is_empty());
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
    assert!(store.member_refusals(1).unwrap().is_empty());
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
        store.refusal_record(&quota_fact()).unwrap();
        let protection = store.protect_stop(&run).unwrap();
        let request = HandoffRequest {
            asked_by: Party::Person,
            reservation: Some(quota_reservation("X")),
            ..quota_request(HandoffRun::Join(&run))
        };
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
            assert_eq!(store.task_refusal(1).unwrap().unwrap().coverage, RefusalCoverage::Blocked);
            assert!(store.task_held(1).unwrap());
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
            assert_eq!(store.refusal(1, Some(1)).unwrap().unwrap().coverage, RefusalCoverage::Moved(Party::Person));
            assert!(!store.stop_unproven(1, Some(1)).unwrap());
        } else {
            assert!(matches!(moved, Err(LedgerError::StopUnconfirmed)));
            store.pending_handoff_finish(1, next, HandoffOutcome::Blocked, Some("blocked"), 121).unwrap();
            assert!(store.stop_unproven(1, Some(1)).unwrap());
        }
        assert_eq!(store.operation_receipt_get("lead", "X").unwrap().unwrap().reply_json, "blocked");
        let y = store.operation_receipt_get("lead", "Y").unwrap().unwrap();
        assert_eq!(y.reply_json, if proven { "moved" } else { "blocked" });
        assert_eq!(y.pending_stage, None);
    }
}

/// A store opened beside its running host claims no generation and ends none of that host's
/// waits: its protected stop, staged move and pending receipt stay as they were, and the host
/// still proves its own stop. A host's own open after it claims the next generation and ends
/// them as ever. A store of another layout, or none, is refused and left as it is.
#[test]
fn a_store_opened_beside_its_host_claims_no_generation_and_leaves_its_waits() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let host = Ledger::open(&path).unwrap();
    let run = quota_work(&host);
    host.refusal_record(&quota_fact()).unwrap();
    let protection = host.protect_stop(&run).unwrap();
    let request = HandoffRequest {
        asked_by: Party::Person,
        reservation: Some(quota_reservation("X")),
        ..quota_request(HandoffRun::Join(&run))
    };
    let stage = host.pending_handoff_stage(request, None, None, 100).unwrap();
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
        assert_eq!(beside.task_refusal(1).unwrap().unwrap().coverage, host.task_refusal(1).unwrap().unwrap().coverage);
    }
    assert!(host.record_stop_proof(&run, 110).unwrap());
    drop(host);

    let next = Ledger::open(&path).unwrap();
    assert_eq!(next.host_open(), run.host_open + 1);
    assert_eq!(generation(&next), run.host_open + 1);
    assert!(next.pending_handoff_get(1).unwrap().unwrap().blocked);
    let receipt = next.operation_receipt_get("lead", "X").unwrap().unwrap();
    assert_eq!((receipt.pending_stage, receipt.reply_json.as_str()), (None, "blocked"));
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
    let asked = |run| HandoffRequest { asked_by: Party::Person, ..quota_request(HandoffRun::AwaitTurn(run)) };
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
    let request = HandoffRequest { asked_by: Party::Person, ..quota_request(HandoffRun::AwaitTurn(&run)) };
    let stage = store.pending_handoff_stage(request, None, None, 100).unwrap();
    assert!(store.pending_after_turn_begin(1, stage).is_err());
    assert!(store.pending_handoff_finish(1, stage, HandoffOutcome::Moved, None, 101).is_err());
    assert!(store.record_stop_proof(&run, 102).unwrap());
    assert!(!store.stop_unproven(1, Some(1)).unwrap());
    store.pending_after_turn_begin(1, stage).unwrap();
    store.pending_handoff_finish(1, stage, HandoffOutcome::Moved, None, 103).unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    assert!(store.stop_protection(&run).unwrap().unwrap().proven_at_ms.is_some());
}

#[test]
fn quota_staged_move_supersession_and_prevented_commit() {
    let ledger = Ledger::in_memory().unwrap();
    let run = quota_work(&ledger);
    let first = ledger.pending_handoff_stage(quota_request(HandoffRun::Begin(&run)), None, None, 100).unwrap();
    let mut moving =
        Refusal { stage_id: Some(first), coverage: RefusalCoverage::Moving, to_member_id: Some(2), ..quota_fact() };
    ledger.refusal_record(&moving).unwrap();
    let second = ledger.pending_handoff_stage(quota_request(HandoffRun::Join(&run)), Some(first), None, 101).unwrap();
    moving.stage_id = Some(second);
    assert_eq!(ledger.task_refusal(1).unwrap(), Some(moving.clone()));
    assert_eq!(ledger.stop_protection(&run).unwrap().unwrap().stage_id, Some(first));
    assert!(ledger.record_stop_proof(&run, 103).unwrap());
    let finish = |stage| ledger.pending_handoff_finish(1, stage, HandoffOutcome::MoveNotCommitted, None, 104);
    assert!(finish(first).is_err());
    assert_eq!(ledger.task_refusal(1).unwrap(), Some(moving));
    finish(second).unwrap();
    assert!(ledger.pending_handoff_get(1).unwrap().is_none());
    let held = ledger.task_refusal(1).unwrap().unwrap();
    assert_eq!(held.coverage, RefusalCoverage::Held(HeldWhy::MoveNotCommitted));
    assert_eq!(held.stage_id, None);
    assert_eq!(held.to_member_id, Some(2));
    assert!(ledger.task_held(1).unwrap());
    assert_eq!(ledger.task(1).unwrap().unwrap().assignee, Some(1));
    ledger.refusal_end(1, Some(1)).unwrap();
    assert!(!ledger.task_held(1).unwrap());
}

#[test]
fn quota_after_turn_and_stage_cascades_do_not_grant_proof() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    let store = Ledger::open(&path).unwrap();
    let base = quota_work(&store);
    let after = HandoffRequest { asked_by: Party::Person, ..quota_request(HandoffRun::AfterTurn) };
    let id = store.pending_handoff_stage(after, None, None, 100).unwrap();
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
    store
        .refusal_record(&Refusal {
            coverage: RefusalCoverage::Moving,
            stage_id: Some(next),
            to_member_id: Some(2),
            ..quota_fact()
        })
        .unwrap();
    store.exec("DELETE FROM members WHERE id = 2", []).unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    assert!(store.operation_receipt_get("lead", "X").unwrap().is_none());
    assert_eq!(store.task_refusal(1).unwrap().unwrap().coverage, RefusalCoverage::Held(HeldWhy::BackupLeft));
    assert!(store.stop_unproven(1, Some(1)).unwrap());
    let replace = HandoffRequest { to_member: 3, run: HandoffRun::Join(&run), ..request };
    store.pending_handoff_stage(replace, None, None, 104).unwrap();
    store.task_delete(1, 105).unwrap();
    assert!(store.pending_handoff_get(1).unwrap().is_none());
    assert!(store.operation_receipt_get("lead", "X").unwrap().is_none());
    assert!(store.refusal(1, Some(1)).unwrap().is_none());
    assert!(store.stop_unproven(1, Some(1)).unwrap());
}

#[test]
fn quota_late_proof_releases_the_key_but_cannot_complete_a_blocked_operation() {
    let store = Ledger::in_memory().unwrap();
    let run = quota_work(&store);
    let id = store.pending_handoff_stage(quota_request(HandoffRun::Begin(&run)), None, None, 100).unwrap();
    store
        .refusal_record(&Refusal {
            stage_id: Some(id),
            coverage: RefusalCoverage::Moving,
            to_member_id: Some(2),
            ..quota_fact()
        })
        .unwrap();
    store.pending_handoff_finish(1, id, HandoffOutcome::Blocked, None, 101).unwrap();
    assert!(store.stop_unproven(1, Some(1)).unwrap());
    assert!(store.pending_handoff_get(1).unwrap().unwrap().blocked);
    assert!(store.record_stop_proof(&run, 102).unwrap());
    assert!(!store.stop_unproven(1, Some(1)).unwrap());
    assert!(store.pending_handoff_finish(1, id, HandoffOutcome::Moved, None, 103).is_err());
    assert!(store.task_held(1).unwrap());
    let fresh = store.pending_handoff_stage(quota_request(HandoffRun::Join(&run)), Some(id), None, 104).unwrap();
    store
        .atomic::<_, LedgerError>(|| {
            store.pending_handoff_finish(1, fresh, HandoffOutcome::Moved, None, 105)?;
            store.task_set_assignee(1, Some(2), 105)
        })
        .unwrap();
    assert_eq!(store.task_refusal(1).unwrap().unwrap().coverage, RefusalCoverage::Moved(Party::Board));
    assert!(!store.task_held(1).unwrap());
    assert!(!store.stop_unproven(1, Some(2)).unwrap());
}

#[test]
fn quota_automatic_move_interrupted_before_commit_never_moves_on_reopen() {
    for proven in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let path = tmp.path().join("board.sqlite3");
        let store = Ledger::open(&path).unwrap();
        let run = quota_work(&store);
        let stage = store.pending_handoff_stage(quota_request(HandoffRun::Begin(&run)), None, None, 100).unwrap();
        store
            .refusal_record(&Refusal {
                stage_id: Some(stage),
                coverage: RefusalCoverage::Moving,
                to_member_id: Some(2),
                ..quota_fact()
            })
            .unwrap();
        if proven {
            assert!(store.record_stop_proof(&run, 101).unwrap());
        }
        drop(store);
        for _ in 0..2 {
            let store = Ledger::open(&path).unwrap();
            let fact = store.task_refusal(1).unwrap().unwrap();
            assert_eq!(fact.to_member_id, Some(2));
            assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
            assert!(store.task_held(1).unwrap());
            assert!(store.pending_handoff_finish(1, stage, HandoffOutcome::Moved, None, 102).is_err());
            if proven {
                assert!(store.pending_handoff_get(1).unwrap().is_none());
                assert_eq!(fact.coverage, RefusalCoverage::Held(HeldWhy::MoveNotCommitted));
                assert_eq!(fact.stage_id, None);
            } else {
                assert!(store.pending_handoff_get(1).unwrap().unwrap().blocked);
                assert_eq!(fact.coverage, RefusalCoverage::Blocked);
                assert_eq!(fact.stage_id, Some(stage));
            }
        }
    }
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
        store.refusal_record(&quota_fact()).unwrap();
        let guard = store.protect_stop(&run).unwrap();
        let x = HandoffRequest {
            asked_by: Party::Person,
            reservation: Some(quota_reservation("X")),
            ..quota_request(HandoffRun::Join(&run))
        };
        let old = store.pending_handoff_stage(x, None, None, 100).unwrap();
        store.pending_handoff_finish(1, old, HandoffOutcome::Blocked, Some("blocked"), 101).unwrap();
        let blocked =
            Refusal { coverage: RefusalCoverage::Blocked, stage_id: Some(old), to_member_id: Some(2), ..quota_fact() };
        let receipt_x = store.operation_receipt_get("lead", "X").unwrap().unwrap();
        assert_eq!(receipt_x.reply_json, "blocked");
        assert!(receipt_x.pending_stage.is_none());
        store.member_leave(2, 102).unwrap();
        assert!(store.member(2).unwrap().is_some());
        assert_eq!(store.task_refusal(1).unwrap(), Some(blocked.clone()));
        let stage = store.pending_handoff_get(1).unwrap().unwrap();
        assert!(stage.blocked);
        assert_eq!((stage.stage_id, stage.protection_id), (old, Some(guard)));

        if proof == StopProof::BeforeDeletion {
            assert!(store.record_stop_proof(&run, 103).unwrap());
        }
        store.exec("DELETE FROM members WHERE id = 2", []).unwrap();
        let orphan = store.task_refusal(1).unwrap().unwrap();
        assert_eq!(orphan.coverage, RefusalCoverage::Blocked);
        assert_eq!(orphan.to_member_id, None);
        assert!(store.pending_handoff_get(1).unwrap().is_none());
        assert_eq!(store.stop_unproven(1, Some(1)).unwrap(), proof != StopProof::BeforeDeletion);
        if proof == StopProof::AfterDeletion {
            assert!(store.record_stop_proof(&run, 104).unwrap());
        }
        assert!(store.task_held(1).unwrap());
        assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
        drop(store);

        let store = Ledger::open(&path).unwrap();
        assert_eq!(store.task_refusal(1).unwrap().unwrap(), orphan);
        assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
        assert!(store.task_held(1).unwrap());
        assert!(store.pending_handoff_get(1).unwrap().is_none());
        assert_eq!(store.stop_protection(&run).unwrap().unwrap().id, guard);
        assert_eq!(store.stop_unproven(1, Some(1)).unwrap(), proof == StopProof::Lost);
        assert!(!store.record_stop_proof(&run, 105).unwrap());
        assert_eq!(store.operation_receipt_get("lead", "X").unwrap().unwrap(), receipt_x);

        let y = HandoffRequest { to_member: 3, reservation: Some(quota_reservation("Y")), ..x };
        let another = StopRun { host_open: store.host_open(), ..run.clone() };
        let begin = HandoffRequest { run: HandoffRun::Begin(&another), ..y };
        assert!(store.pending_handoff_stage(begin, None, None, 106).is_err());
        assert!(store.stop_protection(&another).unwrap().is_none());
        assert_eq!(store.task_refusal(1).unwrap().unwrap(), orphan);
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
        let (coverage, reply) = if proof == StopProof::Lost {
            assert!(matches!(moved, Err(LedgerError::StopUnconfirmed)));
            assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(1));
            store.pending_handoff_finish(1, fresh, HandoffOutcome::Blocked, Some("blocked"), 109).unwrap();
            assert!(store.stop_unproven(1, Some(1)).unwrap());
            (RefusalCoverage::Blocked, "blocked")
        } else {
            moved.unwrap();
            assert_eq!(store.task(1).unwrap().unwrap().assignee, Some(3));
            assert!(store.pending_handoff_get(1).unwrap().is_none());
            (RefusalCoverage::Moved(Party::Person), "moved")
        };
        let receipt_y = store.operation_receipt_get("lead", "Y").unwrap().unwrap();
        assert_eq!(receipt_y.reply_json, reply);
        assert!(receipt_y.pending_stage.is_none());
        assert_eq!(store.operation_receipt_get("lead", "X").unwrap().unwrap(), receipt_x);
        let origin = Refusal { coverage, to_member_id: Some(3), stage_id: Some(fresh), ..blocked };
        assert_eq!(store.refusal(1, Some(1)).unwrap(), Some(origin.clone()));
        assert_eq!(store.task_refusal(1).unwrap(), Some(origin));
        assert_eq!(store.task_held(1).unwrap(), proof == StopProof::Lost);
        assert_eq!(orphan.stage_id, None);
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
