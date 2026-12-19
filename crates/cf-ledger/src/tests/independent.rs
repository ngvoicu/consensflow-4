//! Layout 47 (alpha.39, m-6321): independent members, brought up once from a store of the paired
//! team, a member's durable usage or credit block with the work it holds and its one versioned
//! retry, and the provenance of refused work moved on. Every store here is a disposable copy in a
//! temporary folder or in memory.

use std::sync::{Arc, Barrier};

use super::*;

/// A board of layout 46 as the paired team left it, a row of every kind the conversion meets:
/// a multirole worker and its stopped backup holding work of its own, a Lead and its backup, a
/// legacy advisor's backup written with the effective role, a backup that left, refusals held,
/// moving, blocked, AlreadySwapped, moved (twice, one to a member on the team) and swapped, a
/// message the moved member wrote later, the board's own stages and a person's, an exchange asked
/// for and the board's own, a person's Switch, an unproven stop and rests for a refusal and for
/// errors.
const A_PAIRED_TEAM: &str = r#"
    PRAGMA foreign_keys = ON;
    BEGIN;
    INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES
      (1, 'alpha', 'Alpha', '/work/alpha', 10),
      (2, 'beta', 'Beta', '/work/alpha', 11);
    INSERT INTO members (id, project_id, name, role, harness, model, args, pass, created_at_ms, stopped,
                         tier, effort, model_name, roles, backup_of, left_at_ms) VALUES
      (1, 1, 'chief', 'chief', 'claude', 'opus', '[]', 'p-chief', 20, 0, NULL, 'high', 'Opus', '["chief"]', NULL, NULL),
      (2, 1, 'w1', 'worker', 'pi', NULL, '["--x"]', 'p-w1', 21, 0, 'complex', NULL, NULL, '["worker","tester"]', NULL, NULL),
      (3, 1, 'w1-backup', 'worker', 'codex', 'gpt-5', '["--y"]', 'p-w1-backup', 22, 1, 'complex', 'high', 'GPT-5', '[]', 2, NULL),
      (4, 1, 'lead1', 'lead', 'claude', NULL, '[]', 'p-lead1', 23, 0, NULL, NULL, NULL, '["lead"]', NULL, NULL),
      (5, 1, 'lead1-backup', 'lead', 'codex', NULL, '[]', 'p-lead1-backup', 24, 1, NULL, NULL, NULL, '[]', 4, NULL),
      (6, 1, 'ad1', 'advisor', 'pi', NULL, '[]', 'p-ad1', 25, 0, 'standard', NULL, NULL, '["advisor"]', NULL, NULL),
      (7, 1, 'ad1-backup', 'architect', 'pi', NULL, '[]', 'p-ad1-backup', 26, 0, 'standard', NULL, NULL, '[]', 6, NULL),
      (8, 1, 'w2', 'worker', 'pi', NULL, '[]', 'p-w2', 27, 0, 'standard', NULL, NULL, '["worker"]', NULL, NULL),
      (9, 1, 'w2-backup', 'worker', 'pi', NULL, '[]', 'p-w2-backup', 28, 0, 'standard', NULL, NULL, '[]', 8, 60),
      (10, 2, 'chief', 'chief', 'pi', NULL, '[]', 'p-beta-chief', 29, 0, NULL, NULL, NULL, '["chief"]', NULL, NULL),
      (11, 1, 'w3', 'worker', 'pi', NULL, '[]', 'p-w3', 30, 0, 'complex', NULL, NULL, '["worker"]', NULL, NULL);
    INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms, given_by,
                       first_given_to, route_role, route_tier, lined_seq, continue_from_task_id, blind) VALUES
      (1, 1, 'Held on the backup', 'Moved there', 'working', 3, 30, 31, 4, 2, 'tester', 'complex', 0, NULL, 0),
      (2, 1, 'Refused on w1', 'Its own', 'working', 2, 32, 33, 4, 2, 'worker', 'complex', 0, NULL, 0),
      (3, 1, 'Waits for a slot', 'Lined', 'lined', NULL, 34, 34, 4, 0, 'worker', 'complex', 5, NULL, 0),
      (4, 1, 'After the first', 'Continues', 'queued', 3, 35, 35, 4, 3, 'worker', 'complex', 0, 1, 1),
      (5, 1, 'Moved to the backup', 'Done there', 'finished', 9, 36, 37, 4, 8, 'worker', 'standard', 0, NULL, 0),
      (6, 1, 'Asked to move', 'By the person', 'working', 8, 38, 38, 4, 8, 'worker', 'standard', 0, NULL, 0),
      (7, 2, 'Elsewhere', 'Beta', 'working', 10, 39, 39, 0, 10, NULL, NULL, 0, NULL, 0),
      (8, 1, 'Moved to w3', 'From w1', 'working', 11, 37, 37, 4, 2, 'worker', 'complex', 0, NULL, 0);
    INSERT INTO task_dependencies (task_id, needs_task_id) VALUES (4, 1), (3, 2);
    INSERT INTO task_checks (task_id, target_id) VALUES (4, 2);
    INSERT INTO messages (id, project_id, to_member, from_member, from_board, task_id, kind, body, created_at_ms,
                          read_at_ms) VALUES
      (1, 1, 3, 4, 0, 1, 'task', 'T-1: Held on the backup', 40, 41),
      (2, 1, 3, 4, 0, 1, 'note', 'Unread, for the backup.', 42, NULL),
      (3, 1, 4, 3, 0, 1, 'question', 'From the backup.', 43, NULL),
      (4, 1, NULL, NULL, 1, 2, 'note', 'w1 refused: quota.', 44, NULL),
      (5, 1, 4, 8, 0, 6, 'note', 'w2, later, on another task.', 70, NULL);
    INSERT INTO conversations (member_id, task_id, harness, name, began_at_ms) VALUES
      (3, 1, 'codex', 'conv-backup-t1', 45),
      (4, 0, 'claude', 'conv-lead1', 46);
    INSERT INTO earlier_conversations (id, member_id, harness, name, ended_at_ms, task_id) VALUES
      (1, 3, 'codex', 'old-backup', 47, 1);
    INSERT INTO stop_protections (id, member_id, task_id, pane_id, run_gen, host_open, stage_id, proven_at_ms) VALUES
      (1, 2, 2, 'pane-w1-t2', 4, 3, 1, NULL),
      (2, 8, 6, 'pane-w2-t6', 5, 3, 2, NULL),
      (3, 4, NULL, 'pane-lead1', 6, 3, NULL, 48);
    INSERT INTO pending_handoffs (stage_id, task_id, from_member, to_member, why, created_at_ms, after_turn, asked_by,
                                  protection_id, guarded, blocked) VALUES
      (1, 2, 2, 3, 'quota', 49, 0, NULL, 1, 1, 0),
      (2, 6, 8, 2, 'person moves it', 50, 1, 0, 2, 1, 0);
    INSERT INTO operation_receipts (caller_scope, op_id, request_digest, reply_json, interrupted_json, created_at_ms,
                                    state, stage_id) VALUES
      ('lead', 'op-auto', 'digest-auto', NULL, '{"moved":false}', 51, 'pending', 1),
      ('person', 'op-final', 'digest-final', '{"ok":true}', NULL, 52, 'final', NULL);
    INSERT INTO refusals (member_id, task_id, kind, heading, at_ms, provider_reset_ms, coverage, held_why, why_task_id,
                          to_member_id, moved_by, told, stage_id) VALUES
      (2, 8, 'usage', 'Opus limit reached', 52, 900, 'moved', NULL, NULL, 11, 4, 0, NULL),
      (2, 2, 'usage', 'Opus limit reached', 53, 900, 'moving', NULL, NULL, 3, NULL, 0, 1),
      (4, NULL, 'credit', 'Out of credit', 54, NULL, 'held', 'already_swapped', NULL, NULL, NULL, 1, NULL),
      (8, 5, 'usage', 'Limit reached', 55, NULL, 'moved', NULL, NULL, 9, NULL, 0, NULL),
      (6, NULL, 'usage', 'Limit reached', 56, NULL, 'swapped', NULL, NULL, 7, NULL, 0, NULL),
      (3, 1, 'credit', 'Backup out of credit', 57, NULL, 'held', 'already_moved', NULL, NULL, NULL, 0, NULL),
      (3, 4, 'credit', 'Backup out of credit', 58, NULL, 'blocked', NULL, NULL, NULL, NULL, 0, NULL);
    INSERT INTO switches (member_id, harness, model, effort, model_name, asked_at_ms, swap, why, skip_history) VALUES
      (1, 'codex', 'gpt-5', 'high', 'GPT-5', 59, 0, NULL, 1),
      (4, 'codex', NULL, NULL, NULL, 90000000, 1, NULL, 0),
      (6, 'pi', NULL, NULL, NULL, 61, 1, 'quota', 0);
    INSERT INTO member_cooldowns (member_id, until_ms, reason) VALUES
      (2, 4000000000000, 'quota reached: provider'),
      (8, 4000000000000, 'repeated harness errors');
    INSERT INTO run_grants (token, member_id, task_id, run_gen, created_at_ms, revoked_at_ms) VALUES
      ('grant-backup', 3, 1, 2, 62, NULL);
    COMMIT;"#;

/// A disposable store of layout 46 holding `rows`.
fn a_store_of_46(path: &std::path::Path, rows: &str) {
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(concat!(include_str!("../../layouts/46.sql"), "PRAGMA user_version = 46;")).unwrap();
    conn.execute_batch(rows).unwrap();
}

/// Every row of every table, by table, as [`rows_of`] reads them.
type Rows = Vec<(String, Vec<Vec<rusqlite::types::Value>>)>;

/// The store's rows and layout as SQLite reads them, its version with them.
fn whole(path: &std::path::Path) -> (i64, Vec<String>, Rows) {
    let conn = Connection::open(path).unwrap();
    let version = conn.query_row("PRAGMA user_version", [], |row| row.get(0)).unwrap();
    (version, layout_of(&conn), rows_of(&conn))
}

/// A block as the tests compare it: incident, member, kind, heading, since, latest, reset, retry
/// target, held work (task, interrupted, not moved to) and told.
type Shown = (i64, i64, RefusalKind, String, u64, u64, Option<u64>, Option<i64>, Vec<(i64, u64, Option<i64>)>, bool);

fn shown(block: MemberBlock) -> Shown {
    let tasks = block.tasks.iter().map(|t| (t.task_id, t.interrupted_at_ms, t.not_moved_to)).collect();
    let MemberBlock {
        incident, member_id, kind, heading, blocked_at_ms, at_ms, provider_reset_ms, task_id, told, ..
    } = block;
    (incident, member_id, kind, heading, blocked_at_ms, at_ms, provider_reset_ms, task_id, tasks, told)
}

#[test]
fn retiring_backups_cancels_their_open_work_and_preserves_history_and_other_members() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_46(&path, A_PAIRED_TEAM);
    let before = rows_of(&Connection::open(&path).unwrap());
    let rows = |table: &str| before.iter().find(|(name, _)| name == table).unwrap().1.clone();

    let store = Ledger::open(&path).unwrap();
    {
        let conn = store.conn();
        assert_eq!(layout_of(&conn), layout_of(&Ledger::in_memory().unwrap().conn()));
        assert_eq!(conn.prepare("PRAGMA foreign_key_check").unwrap().query_map([], |_| Ok(())).unwrap().count(), 0);
        let integrity: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0)).unwrap();
        assert_eq!(integrity, "ok");
        // Nothing of the pairing is left in the store's layout.
        let named: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE name = 'refusals' OR sql LIKE '%backup_of%'
                    OR sql LIKE '%swap INTEGER%' OR sql LIKE '%guarded%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(named, 0);
    }

    // Each retired member keeps a historical identity with
    // the roles it served under (its member's, legacy advisor as architect) and its member's tier.
    let member = |id| store.member(id).unwrap().unwrap();
    let backup = member(3);
    assert_eq!(
        (backup.name.as_str(), backup.pass.as_str(), backup.harness.as_str(), backup.model.as_deref()),
        ("w1-backup", "p-w1-backup", "codex", Some("gpt-5"))
    );
    assert_eq!(
        (backup.args.as_slice(), backup.effort.as_deref(), backup.stopped),
        (["--y".to_owned()].as_slice(), Some("high"), true)
    );
    assert_eq!(
        (backup.role, backup.roles.clone(), backup.tier),
        (MemberRole::Worker, vec![MemberRole::Worker, MemberRole::Tester], Some(Tier::Complex))
    );
    assert!(backup.slots().is_empty() && !backup.standing());
    assert!(backup.left && store.member_by_name(1, "w1-backup").unwrap().is_none());
    let lead_backup = member(5);
    assert_eq!(
        (lead_backup.role, lead_backup.roles.clone(), lead_backup.tier),
        (MemberRole::Lead, vec![MemberRole::Lead], None)
    );
    assert!(lead_backup.standing() && lead_backup.stopped);
    let advisor_backup = member(7);
    assert_eq!(
        (advisor_backup.role, advisor_backup.roles.clone()),
        (MemberRole::Architect, vec![MemberRole::Architect])
    );
    assert!(advisor_backup.left && advisor_backup.slots().is_empty());
    let left = member(9);
    assert!(left.left && left.roles == [MemberRole::Worker]);
    // The members it was the backup of are as they were.
    assert_eq!(member(2).roles, [MemberRole::Worker, MemberRole::Tester]);
    assert_eq!(member(6).role, MemberRole::Advisor);
    let team: Vec<_> = store.members(1).unwrap().into_iter().map(|m| m.id).collect();
    assert_eq!(team, [1, 2, 4, 6, 8, 11]);
    assert!(store.project(1).unwrap().unwrap().auto_quota_recovery);

    // Cancel only the retiring members’ open tasks, preserving ids, assignees, provenance,
    // route, dependencies, checks, continuation and blind flag, as it was.
    let tasks = store.tasks(1).unwrap();
    let holders: Vec<_> = tasks.iter().map(|t| (t.id, t.state, t.assignee, t.first_given_to)).collect();
    assert_eq!(
        holders,
        [
            (1, TaskState::Cancelled, Some(3), Some(2)),
            (2, TaskState::Working, Some(2), Some(2)),
            (3, TaskState::Lined, None, None),
            (4, TaskState::Cancelled, Some(3), Some(3)),
            (5, TaskState::Finished, Some(9), Some(8)),
            (6, TaskState::Working, Some(8), Some(8)),
            (8, TaskState::Working, Some(11), Some(2)),
        ]
    );
    assert!(store.open_task_ids_of(3).unwrap().is_empty());
    let after = store.task(4).unwrap().unwrap();
    assert_eq!((after.continue_from_task_id, after.blind, after.given_by), (Some(1), Some(true), Some(4)));
    assert_eq!(store.task(1).unwrap().unwrap().route.map(|r| r.role), Some(MemberRole::Tester));
    assert_eq!(store.task_dependencies_in_project(1).unwrap(), [(3, 2), (4, 1)]);
    assert_eq!(store.task_checks_of(4).unwrap(), [2]);
    assert_eq!(store.tasks(2).unwrap().len(), 1);
    // Retired members have no live inbox, active run grants or resumable conversation.
    assert!(store.unread_for_member(3).unwrap().is_empty());
    assert_eq!(store.message(3).unwrap().unwrap().from, Party::Member(3));
    let messages = rows_of(&store.conn()).into_iter().find(|(t, _)| t == "messages").unwrap().1;
    for (after, before) in messages[..5].iter().zip(rows("messages")) {
        assert_eq!(after[..10], before[..10]);
        assert_eq!(after[11..], before[11..]);
    }
    assert!(store.conversation_of(3, Some(1)).unwrap().is_none());
    assert_eq!(store.earlier_conversations(3).unwrap().len(), 2);
    assert!(store.run_grant_lookup("grant-backup").unwrap().unwrap().revoked_at_ms.is_some());

    // Only current members retain unresolved incidents.
    let blocks: Vec<_> = store.member_blocks_in_project(1).unwrap().into_iter().map(shown).collect();
    let opus = "Opus limit reached".to_owned();
    let limit = "Limit reached".to_owned();
    assert_eq!(
        blocks,
        [
            (1, 2, RefusalKind::Usage, opus, 52, 53, Some(900), Some(2), vec![(2, 53, Some(3))], false),
            (2, 4, RefusalKind::Credit, "Out of credit".to_owned(), 54, 54, None, None, vec![], true),
            (3, 8, RefusalKind::Usage, limit, 55, 55, None, None, vec![], false),
        ]
    );
    assert!(store.member_blocks_in_project(1).unwrap().iter().all(|b| b.scheduled.is_none() && b.attempt.is_none()));
    assert!(store.member_block(11).unwrap().is_none() && store.member_block(6).unwrap().is_none());

    // Where moved and exchanged work came from, whoever it names now.
    let provenance: Vec<_> = store
        .refusal_provenance_in_project(1)
        .unwrap()
        .into_iter()
        .map(|p| (p.member_id, p.task_id, p.at_ms, p.resolution, p.to_member_id, p.by, p.resolved_at_ms))
        .collect();
    assert_eq!(
        provenance,
        [
            (2, Some(8), 52, Resolution::Moved, Some(11), Party::Member(4), None),
            (8, Some(5), 55, Resolution::Moved, Some(9), Party::Board, None),
            (6, None, 56, Resolution::Swapped, Some(7), Party::Board, None),
        ]
    );
    assert_eq!(store.refusal_provenance_of_task(8).unwrap()[0].heading, "Opus limit reached");

    // The board's own move is gone, its task left with its member, its pending reply finished as
    // interrupted and its stop still unproven; the person's move stays as asked.
    assert!(store.pending_handoff_get(2).unwrap().is_none());
    let receipt = store.operation_receipt_get("lead", "op-auto").unwrap().unwrap();
    assert_eq!((receipt.reply_json.as_str(), receipt.pending_stage), (r#"{"moved":false}"#, None));
    assert_eq!(store.operation_receipt_get("person", "op-final").unwrap().unwrap().reply_json, r#"{"ok":true}"#);
    assert!(store.stop_unproven(2, Some(2)).unwrap());
    let asked = store.pending_handoff_get(6).unwrap().unwrap();
    assert_eq!((asked.stage_id, asked.from_member, asked.to_member, asked.asked_by), (2, 8, 2, Party::Person));
    assert!(asked.after_turn && !asked.blocked && asked.protection_id == Some(2));
    assert_eq!(store.manual_moves_unsettled().unwrap(), [asked]);
    assert_eq!(store.latest_stop(4, None).unwrap().unwrap().proven_at_ms, Some(48));

    // The person's Switch stays; no exchange is made. The one asked for is told to the person
    // once, with its member and when it was asked, and changes nothing; the board's own goes.
    let switches: Vec<_> =
        store.switches().unwrap().into_iter().map(|(id, s)| (id, s.harness, s.skip_history)).collect();
    assert_eq!(switches, [(1, "codex".to_owned(), true)]);
    assert_eq!((member(4).harness.as_str(), member(5).harness.as_str()), ("claude", "codex"));
    let told = store.unread_for_person(1).unwrap();
    let notes: Vec<_> = told.iter().filter(|m| m.subject_member_id.is_some()).collect();
    assert_eq!(notes.len(), 1);
    let note = notes[0];
    assert_eq!(
        (note.from, note.to, note.kind, note.subject_member_id),
        (Party::Board, Party::Person, MessageKind::Note, Some(4))
    );
    assert!(note.body.contains("@lead1 to the runs of its backup @lead1-backup"), "{}", note.body);
    assert!(note.body.contains("asked for at 1970-01-02 01:00 UTC"), "{}", note.body);
    assert!(note.body.contains("It was not made") && !note.body.contains("codex"), "{}", note.body);
    // A rest for errors stays; one written for a refusal before layout 38, history then, does not.
    assert!(store.member_cooldown_active(2, 0).unwrap().is_none());
    assert_eq!(store.member_cooldown_active(8, 0).unwrap().unwrap().reason, "repeated harness errors");
    drop(store);

    // Opened again, and again: nothing more changes, and the person is told once.
    let converted = whole(&path);
    assert_eq!(converted.0, SCHEMA_VERSION);
    for _ in 0..2 {
        drop(Ledger::open(&path).unwrap());
        assert_eq!(whole(&path), converted);
    }
}

#[test]
fn retiring_a_lead_cancels_only_its_unfinished_feature_tree_and_revokes_its_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_46(&path, A_PAIRED_TEAM);
    Connection::open(&path).unwrap().execute_batch("
        INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms, parent_feature_id) VALUES
          (20, 1, 'Feature', '', 'working', 5, 50, 50, NULL),
          (21, 1, 'Child', '', 'working', 8, 51, 51, 20),
          (22, 1, 'Accepted child', '', 'finished', 11, 52, 52, 20),
          (23, 2, 'Unrelated', '', 'queued', 10, 53, 53, NULL);
        INSERT INTO run_grants (token, member_id, task_id, run_gen, created_at_ms)
          VALUES ('child-grant', 8, 21, 9, 60);
        INSERT INTO project_memory (project_id, seq, author_name, author_role, created_at_ms, origin, scope,
                                    source_task_id, kind, topic, summary)
          VALUES (1, 1, 'w2', 'worker', 55, 'save', 'task', 21, 'finding', 'test', 'interrupted work');
    ").unwrap();
    for _ in 0..2 {
        let store = Ledger::open(&path).unwrap();
        let state = |id| store.task(id).unwrap().unwrap().state;
        assert_eq!((state(20), state(21)), (TaskState::Cancelled, TaskState::Cancelled));
        assert_eq!((state(22), state(23)), (TaskState::Finished, TaskState::Queued));
        assert!(store.run_grant_lookup("child-grant").unwrap().unwrap().revoked_at_ms.is_some());
        assert!(!store.member(8).unwrap().unwrap().left);
        let cancelled: bool = store
            .conn()
            .query_row("SELECT source_cancelled FROM project_memory WHERE source_task_id = 21", [], |row| row.get(0))
            .unwrap();
        assert!(cancelled);
    }
}

#[test]
fn a_conversion_that_fails_leaves_the_store_as_it_was_and_a_repaired_one_converts() {
    let tmp = tempfile::tempdir().unwrap();
    for (case, breaks) in [
        // A backup of a role that never had one: the store is not guessed at.
        (
            "chief",
            "INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, roles, backup_of)
                   VALUES (12, 1, 'chief-backup', 'chief', 'pi', '[]', 'p-chief-backup', 70, '[]', 1);",
        ),
        // A member's roles that cannot be read.
        ("roles", "UPDATE members SET roles = 'not json' WHERE id = 2;"),
        // A row the upgrade's own SQL refuses: a refusal of a kind it knows not.
        ("sql", "PRAGMA ignore_check_constraints = ON; UPDATE refusals SET kind = 'rate' WHERE member_id = 4;"),
    ] {
        let path = tmp.path().join(format!("{case}.sqlite3"));
        a_store_of_46(&path, A_PAIRED_TEAM);
        Connection::open(&path).unwrap().execute_batch(breaks).unwrap();
        let before = whole(&path);
        for _ in 0..2 {
            let refused = Ledger::open(&path).err().unwrap_or_else(|| panic!("{case}: a broken store was brought up"));
            if case == "chief" {
                assert!(matches!(&refused, LedgerError::Conversion(why) if why.contains("@chief-backup")), "{refused}");
                assert!(refused.to_string().contains("left as it was"), "{refused}");
            }
            assert_eq!(whole(&path), before, "{case}: the store is as it was");
        }
    }
    // The person's repair, then one conversion.
    let path = tmp.path().join("chief.sqlite3");
    Connection::open(&path).unwrap().execute("DELETE FROM members WHERE id = 12", []).unwrap();
    let store = Ledger::open(&path).unwrap();
    assert_eq!(store.member(3).unwrap().unwrap().roles, [MemberRole::Worker, MemberRole::Tester]);
}

/// A person's move of held work, its stop proven by the host before the update, is frozen by the
/// open (as any stage of a host before) and made only on that run's own proof; made, it keeps
/// where the work came from and leaves the incident, the retry moving to the next held work. The
/// board's own move of other work is dropped with its stop still unproven: nothing starts on it.
#[test]
fn a_stop_proven_before_the_update_still_gates_the_move_it_was_for() {
    let tmp = tempfile::tempdir().unwrap();
    let path = tmp.path().join("board.sqlite3");
    a_store_of_46(
        &path,
        "INSERT INTO projects (id, slug, name, dir, created_at_ms) VALUES (1, 'p', 'P', '/p', 1);
         INSERT INTO members (id, project_id, name, role, harness, args, pass, created_at_ms, tier, roles, backup_of) VALUES
           (1, 1, 'w1', 'worker', 'pi', '[]', 'p-1', 1, 'standard', '[\"worker\"]', NULL),
           (2, 1, 'w1-backup', 'worker', 'pi', '[]', 'p-2', 1, 'standard', '[]', 1),
           (3, 1, 'w2', 'worker', 'pi', '[]', 'p-3', 1, 'standard', '[\"worker\"]', NULL);
         INSERT INTO tasks (id, project_id, title, brief, state, assignee, created_at_ms, updated_at_ms) VALUES
           (1, 1, 'Asked to move', '', 'working', 1, 1, 1),
           (2, 1, 'The board moved', '', 'working', 1, 1, 1);
         INSERT INTO stop_protections (id, member_id, task_id, pane_id, run_gen, host_open, stage_id, proven_at_ms) VALUES
           (1, 1, 1, 'pane-1', 2, 5, 1, 80),
           (2, 1, 2, 'pane-2', 3, 5, 2, NULL);
         INSERT INTO pending_handoffs (stage_id, task_id, from_member, to_member, why, created_at_ms, after_turn, asked_by,
                                       protection_id, guarded, blocked) VALUES
           (1, 1, 1, 3, 'person moves it', 81, 0, 0, 1, 1, 0),
           (2, 2, 1, 2, 'quota', 82, 0, NULL, 2, 1, 0);
         INSERT INTO operation_receipts (caller_scope, op_id, request_digest, reply_json, interrupted_json, created_at_ms,
                                         state, stage_id) VALUES ('person', 'op-1', 'd', NULL, '{\"blocked\":true}', 83, 'pending', 1);
         INSERT INTO refusals (member_id, task_id, kind, heading, at_ms, provider_reset_ms, coverage, held_why, why_task_id,
                               to_member_id, moved_by, told, stage_id) VALUES
           (1, 1, 'usage', 'Limit reached', 70, NULL, 'held', 'no_backup', NULL, NULL, NULL, 0, NULL),
           (1, 2, 'usage', 'Limit reached', 75, NULL, 'moving', NULL, NULL, 2, NULL, 0, 2);",
    );
    let store = Ledger::open(&path).unwrap();
    let frozen = store.pending_handoff_get(1).unwrap().unwrap();
    assert!(frozen.blocked);
    assert_eq!(store.operation_receipt_get("person", "op-1").unwrap().unwrap().reply_json, r#"{"blocked":true}"#);
    assert!(store.pending_handoff_get(2).unwrap().is_none());
    assert!(store.stop_unproven(1, Some(2)).unwrap() && !store.stop_unproven(1, Some(1)).unwrap());
    let block = store.member_block(1).unwrap().unwrap();
    assert_eq!((block.task_id, block.tasks.iter().map(|t| t.task_id).collect::<Vec<_>>()), (Some(1), vec![1, 2]));
    assert_eq!(block.tasks[1].not_moved_to, Some(2));

    // Made on the old run's own proof, in one change with its new assignee.
    let run = StopRun { member_id: 1, task_id: Some(1), pane_id: "pane-1".into(), run_gen: 2, host_open: 5 };
    let again = HandoffRequest {
        task_id: 1,
        from_member: 1,
        to_member: 3,
        why: "person moves it",
        asked_by: Party::Person,
        run: HandoffRun::Join(&run),
        reservation: None,
    };
    let stage = store.pending_handoff_stage(again, Some(1), None, 90).unwrap();
    store
        .atomic::<_, LedgerError>(|| {
            store.pending_handoff_finish(1, stage, HandoffOutcome::Moved, None, 91)?;
            store.task_set_assignee(1, Some(3), 91)
        })
        .unwrap();
    let moved = store.refusal_provenance_of_task(1).unwrap();
    assert_eq!(moved.len(), 1);
    assert_eq!(
        (moved[0].member_id, moved[0].to_member_id, moved[0].by, moved[0].resolved_at_ms, moved[0].at_ms),
        (1, Some(3), Party::Person, Some(91), 75)
    );
    let left = store.member_block(1).unwrap().unwrap();
    assert_eq!(
        (left.incident, left.task_id, left.tasks.len(), left.version),
        (block.incident, Some(2), 1, block.version + 1)
    );
    assert!(store.member_block(3).unwrap().is_none());
}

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
    let credit =
        BlockEvidence { kind: RefusalKind::Credit, heading: "Out of credit", at_ms: 20, provider_reset_ms: Some(99) };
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
    assert!(matches!(store.member_retry_claim(again.key(), RetryTrigger::Manual, 30), Err(LedgerError::StaleBlock)));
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
    assert!(matches!(store.member_retry_claim(again.key(), RetryTrigger::Manual, 50), Err(LedgerError::StaleBlock)));
}

/// A standing seat can retry its own run. An unbound worker can only verify access.
#[test]
fn only_a_standing_seat_is_retried_on_no_task() {
    let store = Ledger::in_memory().unwrap();
    let project = store.project_add("one", "One", "/one", 0).unwrap();
    let lead = store.member_add(&member(project.id, "lead1", MemberRole::Lead, "l"), 0).unwrap().id;
    let worker = store.member_add(&member(project.id, "w1", MemberRole::Worker, "w"), 0).unwrap().id;
    let (seat, _) = store.member_block_record(lead, None, &usage_refused(1, None)).unwrap();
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
    assert!(matches!(store.member_retry_schedule(block.key(), RetryWhen::ProviderReset), Err(LedgerError::StaleBlock)));
    assert!(matches!(store.member_retry_cancel(block.key()), Err(LedgerError::StaleBlock)));
    assert!(matches!(store.member_retry_claim(block.key(), RetryTrigger::Scheduled, 60), Err(LedgerError::StaleBlock)));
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
    assert!(matches!(store.member_retry_claim(key(v1), RetryTrigger::Scheduled, 300), Err(LedgerError::StaleBlock)));
    assert!(matches!(store.member_retry_claim(key(v2), RetryTrigger::Scheduled, 199), Err(LedgerError::StaleBlock)));
    assert!(matches!(store.member_retry_cancel(key(v1)), Err(LedgerError::StaleBlock)));
    let v3 = store.member_retry_cancel(key(v2)).unwrap();
    assert!(store.member_retries_scheduled().unwrap().is_empty());
    assert!(matches!(store.member_retry_claim(key(v2), RetryTrigger::Scheduled, 300), Err(LedgerError::StaleBlock)));
    assert!(matches!(store.member_retry_claim(key(v3), RetryTrigger::Scheduled, 300), Err(LedgerError::StaleBlock)));
    // Scheduled again; its wake and the person's Try again race for one attempt.
    let v4 = store.member_retry_schedule(key(v3), RetryWhen::At(250)).unwrap();
    let attempt = store.member_retry_claim(key(v4), RetryTrigger::Scheduled, 250).unwrap();
    assert_eq!((attempt.trigger, attempt.task_id, attempt.claimed_at_ms), (RetryTrigger::Scheduled, Some(task), 250));
    assert!(matches!(store.member_retry_claim(key(v4), RetryTrigger::Manual, 251), Err(LedgerError::StaleBlock)));
    let claimed = store.member_block(w1).unwrap().unwrap();
    assert_eq!((claimed.scheduled, claimed.attempt), (None, Some(attempt)));
    // No second opportunity while the attempt is under way.
    assert!(matches!(store.member_retry_schedule(claimed.key(), RetryWhen::At(400)), Err(LedgerError::StaleBlock)));
    assert!(matches!(store.member_retry_claim(claimed.key(), RetryTrigger::Manual, 251), Err(LedgerError::StaleBlock)));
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
        asked_by: Party::Member(9),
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
        (w1, RefusalKind::Usage, 11, Some(80), Resolution::Moved, Some(2), Party::Member(9), Some(32))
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
    let lead = other.member_add(&member(beta.id, "lead1", MemberRole::Lead, "lead1"), 0).unwrap().id;
    let (b2, _) = other.member_block_record(lead, None, &usage_refused(10, None)).unwrap();
    other.member_retry_schedule(b2.key(), RetryWhen::At(120)).unwrap();
    drop(other);
    let restarted = Ledger::open(&path).unwrap();
    let due: Vec<_> = restarted
        .member_retries_scheduled()
        .unwrap()
        .into_iter()
        .map(|b| (b.project_id, b.member_id, b.scheduled.unwrap().at_ms, b.tasks.len()))
        .collect();
    assert_eq!(due, [(beta.id, lead, 120, 0), (project.id, w1, 150, 1)]);
    assert!(matches!(restarted.member_retry_claim(key, RetryTrigger::Scheduled, 200), Err(LedgerError::StaleBlock)));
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
    let ids =
        |project| store.member_blocks_in_project(project).unwrap().into_iter().map(|b| b.member_id).collect::<Vec<_>>();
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
    assert!(matches!(old.member_block_record(w1, Some(task), &usage_refused(30, None)), Err(LedgerError::StaleBlock)));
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
    let lead = store.member_add(&member(project.id, "lead1", MemberRole::Lead, "lead1"), 0).unwrap().id;
    let (unbound, _) = store.member_block_record(w1, None, &usage_refused(10, Some(60))).unwrap();
    for when in [RetryWhen::At(60), RetryWhen::ProviderReset] {
        assert!(matches!(store.member_retry_schedule(unbound.key(), when), Err(LedgerError::NoRetryTarget)));
    }
    assert_eq!(store.member_block(w1).unwrap().unwrap(), unbound);
    let (seat, _) = store.member_block_record(lead, None, &usage_refused(10, Some(70))).unwrap();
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
    assert_eq!(due, [lead]);
    let worker = restarted.member_block(w1).unwrap().unwrap();
    assert!(matches!(
        restarted.member_retry_claim(worker.key(), RetryTrigger::Scheduled, 60),
        Err(LedgerError::StaleBlock)
    ));
    let seat = restarted.member_block(lead).unwrap().unwrap();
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
