//! Database initialization and read-only diagnostics (`ARCH-25`).

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use parking_lot::ReentrantMutex;
use rusqlite::{config::DbConfig, params, Connection};

use crate::schema::{SCHEMA, SCHEMA_VERSION};
use crate::{Held, Ledger, LedgerError};

/// Content-free read-only diagnostic summary of a SQLite ledger file (`cf4 doctor`, `ARCH-10`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerHealth {
    pub schema_version: i64,
    pub expected_schema_version: i64,
    pub integrity_ok: bool,
    pub integrity_detail: String,
    pub projects_count: i64,
    pub open_tasks_count: i64,
    pub active_run_grants: i64,
    pub pending_handoffs: i64,
}

/// Inspects an existing ledger file strictly read-only (never creates or migrates the database).
pub fn inspect_readonly(path: &Path) -> Result<LedgerHealth, LedgerError> {
    let conn = open_readonly(path)?;
    let schema_version: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    let integrity_detail: String =
        conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0)).unwrap_or_else(|e| e.to_string());
    let integrity_ok = integrity_detail.eq_ignore_ascii_case("ok");
    let count_of = |sql: &str| -> i64 { conn.query_row(sql, [], |row| row.get(0)).unwrap_or(0) };
    let projects_count = count_of("SELECT COUNT(*) FROM projects");
    let open_tasks_count = count_of("SELECT COUNT(*) FROM tasks WHERE state IN ('queued', 'working', 'done')");
    let active_run_grants = count_of("SELECT COUNT(*) FROM run_grants WHERE revoked_at_ms IS NULL");
    let pending_handoffs = count_of("SELECT COUNT(*) FROM pending_handoffs");
    Ok(LedgerHealth {
        schema_version,
        expected_schema_version: SCHEMA_VERSION,
        integrity_ok,
        integrity_detail,
        projects_count,
        open_tasks_count,
        active_run_grants,
        pending_handoffs,
    })
}

fn open_readonly(path: &Path) -> Result<Connection, LedgerError> {
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let _ = conn.pragma_update(None, "busy_timeout", 2000);
    Ok(conn)
}

/// The oldest layout a store is brought up from.
const OLDEST_UPGRADED_LAYOUT: i64 = 46;

/// What brings a store up to each layout from the one before it, the oldest first.
const UPGRADES: [(i64, &str); 9] = [
    // Retires backup seats and converts unresolved quota refusals to `member_blocks`.
    (47, include_str!("../upgrades/47.sql")),
    // Deletes every Lead with its messages and drops the feature-check columns.
    (48, include_str!("../upgrades/48.sql")),
    // Adds the same empty external session table as a fresh store.
    (49, include_str!("../upgrades/49.sql")),
    // Adds the consensus marks of a member and the empty tables of its rounds.
    (50, include_str!("../upgrades/50.sql")),
    // Adds when a project was closed, who a round is of, and the empty tables of the routines.
    (51, include_str!("../upgrades/51.sql")),
    // Lets a routine have no schedule: one that runs only by hand.
    (52, include_str!("../upgrades/52.sql")),
    // Puts every project in a workspace of its own, which it may later share with other threads.
    (53, include_str!("../upgrades/53.sql")),
    // Gives every thread rules of its own, a copy of the host's, and a conversation what it was last given.
    (54, include_str!("../upgrades/54.sql")),
    // Puts the memory and specs of every thread in a store of its own, which a thread begun from it shares.
    (55, include_str!("../upgrades/55.sql")),
];

/// Structural schema fingerprint (order-independent per-table column sets plus triggers and
/// explicit indexes), derived from [`SCHEMA`] so historical `ALTER TABLE` column positions remain
/// accepted while any dropped/renamed column, missing table, or dropped trigger/index is rejected.
#[derive(Debug, PartialEq, Eq)]
struct SchemaShape {
    tables: BTreeMap<String, BTreeSet<String>>,
    triggers: BTreeSet<String>,
    indexes: BTreeSet<String>,
}

fn schema_shape(conn: &Connection) -> Result<SchemaShape, LedgerError> {
    let mut tstmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")?;
    let table_names: Vec<String> = tstmt.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?;
    let mut tables = BTreeMap::new();
    for table in table_names {
        let escaped = table.replace('\'', "''");
        let mut cstmt = conn.prepare(&format!("SELECT name FROM pragma_table_info('{escaped}')"))?;
        let cols: BTreeSet<String> = cstmt.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?;
        tables.insert(table, cols);
    }
    let mut trstmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'trigger'")?;
    let triggers: BTreeSet<String> = trstmt.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?;
    let mut istmt = conn.prepare("SELECT name FROM sqlite_master WHERE type = 'index' AND name NOT LIKE 'sqlite_%'")?;
    let indexes: BTreeSet<String> = istmt.query_map([], |row| row.get(0))?.collect::<Result<_, _>>()?;
    Ok(SchemaShape { tables, triggers, indexes })
}

fn expected_shape(layout: i64) -> Result<SchemaShape, LedgerError> {
    let mem = Connection::open_in_memory()?;
    mem.execute_batch(SCHEMA)?;
    let mut shape = schema_shape(&mem)?;
    if layout == SCHEMA_VERSION {
        return Ok(shape);
    }
    // Layout 54: layout 55 before the stores that threads share, when memory and specs were a thread's own.
    shape.tables.remove("project_stores");
    for index in ["projects_by_store", "memory_by_store", "memory_by_thread", "project_specs_by_store"] {
        shape.indexes.remove(index);
    }
    for index in ["memory_by_project", "project_specs_by_project"] {
        shape.indexes.insert(index.to_owned());
    }
    for (table, columns) in [
        ("projects", &["store_id"][..]),
        ("earlier_conversations", &["frozen", "origin_thread"][..]),
        ("project_memory", &["store_id", "origin_thread"][..]),
        ("project_specs", &["store_id", "revision"][..]),
    ] {
        if let Some(held) = shape.tables.get_mut(table) {
            columns.iter().for_each(|column| {
                held.remove(*column);
            });
        }
    }
    if let Some(specs) = shape.tables.get_mut("project_specs") {
        specs.insert("project_id".to_owned());
    }
    if layout == 54 {
        return Ok(shape);
    }
    // Layout 53: layout 54 before a thread's own rules and what a conversation was given.
    for (table, columns) in
        [("projects", &["rules"][..]), ("conversations", &["acked_role_rev", "acked_rules_rev"][..])]
    {
        if let Some(held) = shape.tables.get_mut(table) {
            columns.iter().for_each(|column| {
                held.remove(*column);
            });
        }
    }
    if layout == 53 {
        return Ok(shape);
    }
    // Layouts 52 and 51: layout 53 before workspaces. They differ in a check of `project_routines` alone,
    // which is no part of the shape.
    shape.tables.remove("workspaces");
    for index in ["projects_by_workspace", "projects_by_fork"] {
        shape.indexes.remove(index);
    }
    if let Some(projects) = shape.tables.get_mut("projects") {
        projects.remove("workspace_id");
        projects.remove("forked_from_id");
    }
    if layout >= 51 {
        return Ok(shape);
    }
    // Layout 50: layout 51 before Project Routines, with one active round to a project.
    for table in ["project_routines", "project_routine_members", "project_routine_runs"] {
        shape.tables.remove(table);
    }
    for index in [
        "project_routines_by_project",
        "project_routines_due",
        "project_routine_members_by_member",
        "project_routine_runs_open",
        "consensus_rounds_one_active_of_origin",
    ] {
        shape.indexes.remove(index);
    }
    shape.indexes.insert("consensus_rounds_one_active".to_owned());
    for (table, column) in [("projects", "closed_at_ms"), ("consensus_rounds", "origin")] {
        if let Some(columns) = shape.tables.get_mut(table) {
            columns.remove(column);
        }
    }
    if layout == 50 {
        return Ok(shape);
    }
    // Layout 49: layout 50 before the Counsel Consensus Group.
    for table in ["consensus_rounds", "consensus_participants", "consensus_entries"] {
        shape.tables.remove(table);
    }
    for index in [
        "members_one_consensus_coordinator",
        "consensus_rounds_one_active",
        "consensus_rounds_by_parent",
        "consensus_participants_by_member",
        "consensus_entries_by_round",
    ] {
        shape.indexes.remove(index);
    }
    if let Some(members) = shape.tables.get_mut("members") {
        members.remove("is_consensus_coordinator");
        members.remove("in_consensus");
    }
    if layout == 49 {
        return Ok(shape);
    }
    shape.tables.remove("external_sessions");
    shape.tables.remove("retired_session_boundaries");
    if layout == 48 {
        return Ok(shape);
    }
    // Layout 47: layout 48 plus the feature-check columns and index on tasks.
    if let Some(tasks) = shape.tables.get_mut("tasks") {
        for col in ["checked", "checked_by", "parent_feature_id"] {
            tasks.insert(col.to_owned());
        }
    }
    shape.indexes.insert("tasks_by_parent_feature".to_owned());
    if layout == 47 {
        return Ok(shape);
    }
    // Layout 46: layout 47 before member_blocks/refusal_provenance/auto_quota_recovery and before
    // retiring backup_of, refusals, switches.{swap,why}, and pending_handoffs.guarded.
    for tbl in ["member_blocks", "member_block_tasks", "refusal_provenance"] {
        shape.tables.remove(tbl);
    }
    for trig in [
        "member_block_verify_target",
        "member_block_work_changed",
        "member_block_work_deleted",
        "member_block_runs_changed",
    ] {
        shape.triggers.remove(trig);
    }
    for idx in [
        "member_blocks_by_target",
        "member_blocks_by_attempt",
        "member_block_tasks_by_task",
        "member_block_tasks_by_not_moved_to",
        "refusal_provenance_by_task",
        "refusal_provenance_by_member",
        "refusal_provenance_by_target",
    ] {
        shape.indexes.remove(idx);
    }
    if let Some(projects) = shape.tables.get_mut("projects") {
        projects.remove("auto_quota_recovery");
    }
    if let Some(members) = shape.tables.get_mut("members") {
        members.insert("backup_of".to_owned());
    }
    if let Some(switches) = shape.tables.get_mut("switches") {
        switches.insert("swap".to_owned());
        switches.insert("why".to_owned());
    }
    if let Some(handoffs) = shape.tables.get_mut("pending_handoffs") {
        handoffs.insert("guarded".to_owned());
    }
    shape.tables.insert(
        "refusals".to_owned(),
        [
            "member_id",
            "task_id",
            "kind",
            "heading",
            "at_ms",
            "provider_reset_ms",
            "coverage",
            "held_why",
            "why_task_id",
            "to_member_id",
            "moved_by",
            "told",
            "stage_id",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect(),
    );
    for trig in ["refusal_stage_deleted", "refusal_rejoin"] {
        shape.triggers.insert(trig.to_owned());
    }
    for idx in ["refusals_standing", "refusals_by_task", "refusals_by_target", "members_by_backup_of"] {
        shape.indexes.insert(idx.to_owned());
    }
    Ok(shape)
}

fn matches_layout(conn: &Connection, layout: i64) -> Result<bool, LedgerError> {
    Ok(schema_shape(conn)? == expected_shape(layout)?)
}

fn canonical_backup_roles(name: &str, role: &str, roles_raw: &str) -> Result<Vec<&'static str>, LedgerError> {
    let parsed: Vec<String> = serde_json::from_str(roles_raw)
        .map_err(|e| LedgerError::Unknown(format!("invalid roles json on backup @{name}: {e}")))?;
    let held = if parsed.is_empty() { vec![role.to_owned()] } else { parsed };
    let mut served: Vec<&'static str> = Vec::with_capacity(held.len());
    for word in held {
        let canonical = match word.as_str() {
            "lead" => "lead",
            "worker" => "worker",
            "frontend" => "frontend",
            "architect" | "advisor" => "architect",
            "reviewer" => "reviewer",
            "tester" => "tester",
            "designer" => "designer",
            other => {
                return Err(LedgerError::Unknown(format!("@{name} is the backup of unsupported role {other}")));
            }
        };
        if !served.contains(&canonical) {
            served.push(canonical);
        }
    }
    Ok(served)
}

struct IndependentMembersPlan {
    updates: Vec<(i64, &'static str, String, Option<String>)>,
    clear_cooldowns: Vec<i64>,
}

/// Strictly read-only preflight for layout 46 -> 47:
/// - Validates every backup row (active pairings inherit from their current parent and reject
///   unsupported roles like `chief`/`counsel`; already-departed backups preserve their own
///   recorded role and tier, canonicalizing legacy `advisor` -> `architect`).
/// - Collects pre-layout-38 quota-history cooldowns to clear.
///
/// Running this before `VACUUM INTO` and before starting any write transaction ensures a late
/// invalid backup row never writes uncommitted WAL frames before rolling back.
fn plan_independent_members(conn: &Connection) -> Result<IndependentMembersPlan, LedgerError> {
    type BackupRow = (i64, String, Option<i64>, String, String, Option<String>, String, String, Option<String>);
    let backups: Vec<BackupRow> = conn
        .prepare(
            "SELECT backup.id, backup.name, backup.left_at_ms,
                    backup.role, backup.roles, backup.tier,
                    member.role, member.roles, member.tier
             FROM members AS backup JOIN members AS member ON member.id = backup.backup_of ORDER BY backup.id",
        )?
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
                row.get(8)?,
            ))
        })?
        .collect::<Result<_, _>>()?;
    let mut updates = Vec::with_capacity(backups.len());
    for (id, name, left_at_ms, own_role, own_roles, own_tier, parent_role, parent_roles, parent_tier) in backups {
        let (served, tier) = if left_at_ms.is_some() {
            (canonical_backup_roles(&name, &own_role, &own_roles)?, own_tier)
        } else {
            (canonical_backup_roles(&name, &parent_role, &parent_roles)?, parent_tier)
        };
        let roles_json =
            serde_json::to_string(&served).map_err(|e| LedgerError::Unknown(format!("encode roles: {e}")))?;
        updates.push((id, served[0], roles_json, tier));
    }
    let rests: Vec<(i64, String)> = conn
        .prepare("SELECT member_id, reason FROM member_cooldowns")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let clear_cooldowns = rests.into_iter().filter(|(_, reason)| quota_history(reason)).map(|(id, _)| id).collect();
    Ok(IndependentMembersPlan { updates, clear_cooldowns })
}

fn apply_independent_members(conn: &Connection, plan: &IndependentMembersPlan) -> Result<(), LedgerError> {
    for (id, role, roles_json, tier) in &plan.updates {
        conn.execute(
            "UPDATE members SET role = ?2, roles = ?3, tier = ?4 WHERE id = ?1",
            params![id, role, roles_json, tier],
        )?;
    }
    for member in &plan.clear_cooldowns {
        conn.execute("DELETE FROM member_cooldowns WHERE member_id = ?1", [member])?;
    }
    Ok(())
}

/// Pre-layout-38 quota/credit cooldown strings that layout 47 cleared before retiring backups.
fn quota_history(reason: &str) -> bool {
    fn pause(duration: &str) -> Option<u8> {
        let (hours, minutes) = duration.strip_suffix(" min")?.split_once(" h ")?;
        if hours.is_empty() || !hours.bytes().all(|b| b.is_ascii_digit()) || (hours.starts_with('0') && hours != "0") {
            return None;
        }
        let m = minutes.parse::<u8>().ok()?;
        if m > 59 || m.to_string() != minutes || (hours == "0" && m == 0) {
            return None;
        }
        Some(if hours == "0" { m } else { 60 })
    }

    if matches!(reason, "its quota ran out" | "its account is out of credit")
        || reason.strip_prefix("its quota ran out, and resets in about ").and_then(pause).is_some()
    {
        return true;
    }
    let head = reason.split_once(": ").map_or(reason, |(head, _)| head);
    if matches!(head, "quota reached" | "account out of credit")
        || head.strip_prefix("quota reached; resets in about ").and_then(pause).is_some()
    {
        return true;
    }
    let Some((heading, rest)) = reason.split_once(" · routing pause ") else { return false };
    match heading {
        "account out of credit" => rest == "60 min",
        "quota reached"
        | "account quota reached"
        | "Fable limit reached"
        | "Opus limit reached"
        | "Sonnet limit reached"
        | "Haiku limit reached" => {
            if rest == "15 min" {
                return true;
            }
            let Some((n, reset)) = rest.split_once(" min · provider reset about ") else { return false };
            reset.strip_suffix(" after refusal").and_then(pause).is_some_and(|expected| n == expected.to_string())
        }
        _ => false,
    }
}

/// Ensures `path` (including dangling symlinks) does not already exist and is valid for the OS.
fn ensure_path_absent(path: &Path) -> Result<(), LedgerError> {
    match std::fs::symlink_metadata(path) {
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Ok(_) => Err(LedgerError::Unknown(format!("refusing to overwrite existing path {}", path.display()))),
        Err(err) => Err(LedgerError::Unknown(format!("cannot check backup path {}: {err}", path.display()))),
    }
}

/// Writes a consistent standalone backup of `conn` into an owned private sibling staging directory
/// and publishes it atomically via `hard_link` to `<file>.pre-{SCHEMA_VERSION}-<stamp>` without clobbering any
/// pre-existing file, symlink, or SQLite sidecar (`-journal`, `-wal`, `-shm`).
fn create_pre_upgrade_backup(conn: &Connection, db_path: &Path) -> Result<PathBuf, LedgerError> {
    // SQLite's own clock names the copy: the host's time of day is not handed to the store.
    let stamp: i64 = conn.query_row("SELECT CAST(unixepoch('subsec') * 1000 AS INTEGER)", [], |row| row.get(0))?;
    let mut final_os = db_path.as_os_str().to_owned();
    final_os.push(format!(".pre-{SCHEMA_VERSION}-{stamp}"));
    let final_path = PathBuf::from(&final_os);

    ensure_path_absent(&final_path)?;
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut sidecar = final_os.clone();
        sidecar.push(suffix);
        ensure_path_absent(Path::new(&sidecar))?;
    }

    let parent = db_path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or_else(|| Path::new("."));
    static STAGE_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let seq = STAGE_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let stage_dir = parent.join(format!(".cf4-pre{SCHEMA_VERSION}-stage-{}-{stamp}-{seq}", std::process::id()));
    let builder = {
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            let mut b = std::fs::DirBuilder::new();
            b.mode(0o700);
            b
        }
        #[cfg(not(unix))]
        {
            std::fs::DirBuilder::new()
        }
    };
    builder.create(&stage_dir).map_err(|err| {
        LedgerError::Unknown(format!("cannot create backup staging dir {}: {err}", stage_dir.display()))
    })?;

    let staged_file = stage_dir.join("backup.sqlite3");
    let vacuum_result = conn.execute("VACUUM INTO ?1", [staged_file.to_string_lossy().as_ref()]);
    if let Err(err) = vacuum_result {
        let _ = std::fs::remove_dir_all(&stage_dir);
        return Err(err.into());
    }
    let publish_result = std::fs::hard_link(&staged_file, &final_path);
    let _ = std::fs::remove_dir_all(&stage_dir);
    if let Err(err) = publish_result {
        return Err(LedgerError::Unknown(format!("cannot publish pre-upgrade backup {}: {err}", final_path.display())));
    }
    Ok(final_path)
}

/// How many of the copies upgrades made are kept beside the store.
const PRE_UPGRADE_BACKUPS_KEPT: usize = 2;

/// Once an upgrade that made the copy `made` is committed, deletes the sound copies older than the
/// [`PRE_UPGRADE_BACKUPS_KEPT`] newest ones. A file that is not a sound copy of a board
/// ([`is_sound_backup`]), whatever its name, neither counts as one nor is deleted. The upgrade
/// stands whatever comes of this: what cannot be done is logged.
fn prune_pre_upgrade_backups(db_path: &Path, made: &Path) {
    // An older copy goes only once the new one is on the disk.
    if let Err(err) = std::fs::OpenOptions::new().write(true).open(made).and_then(|file| file.sync_all()) {
        tracing::warn!(backup = %made.display(), error = %err, "older pre-upgrade backups kept: the new one is not synced");
        return;
    }
    let older = match earlier_pre_upgrade_backups(db_path, made) {
        Ok(older) => older,
        Err(err) => {
            tracing::warn!(error = %err, "older pre-upgrade backups kept: their folder could not be read");
            return;
        }
    };
    let mut sound = usize::from(is_sound_backup(made, SCHEMA_VERSION));
    for (_, layout, backup) in older {
        if !is_sound_backup(&backup, layout) {
            continue;
        }
        if sound < PRE_UPGRADE_BACKUPS_KEPT {
            sound += 1;
        } else if let Err(err) = std::fs::remove_file(&backup) {
            tracing::warn!(backup = %backup.display(), error = %err, "an old pre-upgrade backup could not be deleted");
        }
    }
}

/// The copies of `db_path` earlier upgrades made, all but `made`, the newest first: when each was
/// made, the layout it was made for, and its path. Only a file named just as
/// [`create_pre_upgrade_backup`] names one is among them.
fn earlier_pre_upgrade_backups(db_path: &Path, made: &Path) -> std::io::Result<Vec<(i64, i64, PathBuf)>> {
    let (Some(folder), Some(db_name)) = (made.parent(), db_path.file_name().and_then(|name| name.to_str())) else {
        return Ok(Vec::new());
    };
    let prefix = format!("{db_name}.pre-");
    let mut backups = Vec::new();
    for entry in std::fs::read_dir(if folder.as_os_str().is_empty() { Path::new(".") } else { folder })? {
        let entry = entry?;
        let name = entry.file_name();
        let Some((layout, stamp)) =
            name.to_str().and_then(|name| name.strip_prefix(&prefix)).and_then(|rest| rest.split_once('-'))
        else {
            continue;
        };
        let (Some(layout), Some(stamp)) = (plain_number(layout), plain_number(stamp)) else { continue };
        if layout > 1 && entry.file_type()?.is_file() && made.file_name() != Some(name.as_os_str()) {
            backups.push((stamp, layout, entry.path()));
        }
    }
    backups.sort_unstable_by(|a, b| b.cmp(a));
    Ok(backups)
}

/// The positive number `digits` writes, if just as the board writes one: no sign, no leading zero.
fn plain_number(digits: &str) -> Option<i64> {
    let plain = !digits.is_empty() && !digits.starts_with('0') && digits.bytes().all(|byte| byte.is_ascii_digit());
    plain.then(|| digits.parse().ok()).flatten()
}

/// Whether `backup`, made before an upgrade to `layout`, is a whole board of an earlier layout, fit to
/// be upgraded again: it is held to what a store is before its own upgrade.
fn is_sound_backup(backup: &Path, layout: i64) -> bool {
    let fit_to_upgrade = || -> Result<bool, LedgerError> {
        let conn = open_readonly(backup)?;
        let found = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if !(OLDEST_UPGRADED_LAYOUT..layout).contains(&found) || !matches_layout(&conn, found)? {
            return Ok(false);
        }
        let quick_check: String = conn.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
        host_open(&conn)?;
        Ok(quick_check.eq_ignore_ascii_case("ok") && !breaks_a_foreign_key(&conn)?)
    };
    fit_to_upgrade().unwrap_or(false)
}

/// The host generation the board at `conn` was last opened as: an error where its one row is gone.
fn host_open(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT host_open FROM host_generation WHERE singleton = 1", [], |row| row.get(0))
}

fn breaks_a_foreign_key(conn: &Connection) -> rusqlite::Result<bool> {
    conn.prepare("PRAGMA foreign_key_check")?.exists([])
}

/// Brings a layout 46–54 store up to [`SCHEMA_VERSION`] in one transaction, after
/// validating pre-existing integrity and copying the store whole beside itself
/// (`<file>.pre-{SCHEMA_VERSION}-<ms>`) when it lives in a file; once upgraded, only the newest
/// such copies are kept ([`prune_pre_upgrade_backups`]). Caller holds `NO_CKPT_ON_CLOSE = true`
/// across this call so any preflight, backup, or transaction error leaves the original DB and
/// WAL untouched.
fn upgrade_to_current(conn: &mut Connection, from: i64, backup_of: Option<&Path>) -> Result<(), LedgerError> {
    let last_open = host_open(conn).map_err(|_| {
        LedgerError::Unknown(format!("cannot upgrade layout {from} board: missing host_generation singleton row"))
    })?;
    if last_open == i64::MAX {
        return Err(LedgerError::Unknown(format!(
            "cannot upgrade layout {from} board: host_generation counter cannot advance"
        )));
    }
    if breaks_a_foreign_key(conn)? {
        return Err(LedgerError::Unknown(format!(
            "cannot upgrade layout {from} board: pre-existing foreign key violation"
        )));
    }
    let backup_plan = if from == 46 { Some(plan_independent_members(conn)?) } else { None };
    let expected = expected_shape(SCHEMA_VERSION)?;

    let owned_backup = match backup_of {
        Some(path) => Some(create_pre_upgrade_backup(conn, path)?),
        None => None,
    };

    let applied = (|| -> Result<(), LedgerError> {
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let tx = conn.transaction()?;
        if let Some(plan) = &backup_plan {
            apply_independent_members(&tx, plan)?;
        }
        // Before layout 54 copies the rules to each thread.
        crate::projects::transition_legacy_architect_advisor_rules(&tx)?;
        for (_, upgrade) in UPGRADES.iter().filter(|(layout, _)| *layout > from) {
            tx.execute_batch(upgrade)?;
        }
        if breaks_a_foreign_key(&tx)? {
            return Err(LedgerError::Unknown(format!(
                "foreign key violation after upgrading the board from layout {from} to layout {SCHEMA_VERSION}"
            )));
        }
        if schema_shape(&tx)? != expected {
            return Err(LedgerError::Unknown(format!(
                "schema verification failed after upgrading the board from layout {from} to layout {SCHEMA_VERSION}"
            )));
        }
        let post_host_open = host_open(&tx)
            .map_err(|_| LedgerError::Unknown("missing host_generation singleton after upgrade".into()))?;
        if post_host_open == i64::MAX {
            return Err(LedgerError::Unknown("host_generation counter cannot advance after upgrade".into()));
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
        Ok(())
    })();
    if let Err(err) = applied {
        if let Some(backup) = owned_backup {
            let _ = std::fs::remove_file(backup);
        }
        return Err(err);
    }
    if let (Some(db_path), Some(made)) = (backup_of, &owned_backup) {
        prune_pre_upgrade_backups(db_path, made);
    }
    Ok(())
}

/// Check compatibility before changing the journal mode. Hold `NO_CKPT_ON_CLOSE` throughout
/// preflight and upgrade so any rejected or failed open leaves the database file and any
/// outstanding WAL byte-for-byte untouched.
fn prepare_connection(conn: &mut Connection, allow_create: bool, backup_of: Option<&Path>) -> Result<(), LedgerError> {
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
    conn.pragma_update(None, "busy_timeout", 5000)?;
    let mut found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if allow_create && (OLDEST_UPGRADED_LAYOUT..SCHEMA_VERSION).contains(&found) && matches_layout(conn, found)? {
        upgrade_to_current(conn, found, backup_of)?;
        found = SCHEMA_VERSION;
    }
    let empty_schema = found == 0
        && !conn
            .prepare(
                "SELECT 1 FROM sqlite_master WHERE type IN ('table', 'index', 'trigger', 'view') \
                 AND name NOT LIKE 'sqlite_%' LIMIT 1",
            )?
            .exists([])?;
    if found != SCHEMA_VERSION && !(allow_create && empty_schema) {
        return Err(if found < SCHEMA_VERSION {
            LedgerError::Older { found, known: SCHEMA_VERSION }
        } else {
            LedgerError::Newer { found, known: SCHEMA_VERSION }
        });
    }

    conn.pragma_update(None, "foreign_keys", "ON")?;
    conn.pragma_update(None, "journal_mode", "WAL")?;
    conn.pragma_update(None, "synchronous", "NORMAL")?;
    conn.pragma_update(None, "cache_size", -32768)?;
    if found == 0 {
        let tx = conn.transaction()?;
        tx.execute_batch(SCHEMA)?;
        if breaks_a_foreign_key(&tx)? {
            return Err(LedgerError::Unknown("foreign key violation in the new board database".into()));
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
    }
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, false)?;
    crate::consensus::add_contains(conn)?;
    Ok(())
}

impl Ledger {
    /// Opens the store at `path`, making it when it is not there.
    pub fn open(path: &Path) -> Result<Self, LedgerError> {
        if let Some(parent) = path.parent() {
            // A folder that cannot be made shows as the open's own error just below.
            let _ = std::fs::create_dir_all(parent);
        }
        Self::prepared(Connection::open(path)?, Some(path))
    }

    /// Opens the store at `path` beside the host that holds it open, as a test looks at a live
    /// board. Only a host opens its store with [`Ledger::open`], which claims a new host
    /// generation and ends the waits of the host before it. This open does neither: it reads
    /// the running host's generation as it is, and that host's protected stops, staged moves
    /// and pending receipts stay its own. The store must already exist at the current version.
    ///
    /// For tests that inspect a live host's store only: production code, and a host's startup
    /// above all, must never call it.
    #[doc(hidden)]
    pub fn open_beside_its_host(path: &Path) -> Result<Self, LedgerError> {
        let mut flags = rusqlite::OpenFlags::default();
        flags.remove(rusqlite::OpenFlags::SQLITE_OPEN_CREATE);
        let mut conn = Connection::open_with_flags(path, flags)?;
        prepare_connection(&mut conn, false, None)?;
        let host_open = host_open(&conn)?;
        Ok(Self { host_open, held: ReentrantMutex::new(Held { conn, tx_depth: Cell::new(0) }) })
    }

    /// A store that lives in memory, for tests.
    pub fn in_memory() -> Result<Self, LedgerError> {
        Self::prepared(Connection::open_in_memory()?, None)
    }

    fn prepared(mut conn: Connection, backup_of: Option<&Path>) -> Result<Self, LedgerError> {
        prepare_connection(&mut conn, true, backup_of)?;
        // A new host cannot resume the previous host's waits. Keep protected stages
        // for explicit recovery and consume their reservations in the same transaction.
        let tx = conn.transaction()?;
        let host_open = tx.query_row(
            "UPDATE host_generation SET host_open = host_open + 1 WHERE singleton = 1 RETURNING host_open",
            [],
            |row| row.get(0),
        )?;
        // No stage of the host before is waited on any more: one under way is frozen for an
        // explicit recovery, and its pending reply is the interrupted one it reserved. No retry
        // attempt it claimed is current: its member stays blocked until the person acts again.
        tx.execute_batch(
            "UPDATE pending_handoffs SET blocked = 1 WHERE after_turn = 0 AND blocked = 0;
             UPDATE operation_receipts SET state = 'final', reply_json = interrupted_json,
                interrupted_json = NULL, stage_id = NULL WHERE stage_id IS NOT NULL AND state = 'pending';
             UPDATE member_blocks SET attempt_version = NULL, attempt_task_id = NULL, attempt_host_open = NULL,
                attempt_at_ms = NULL, attempt_trigger = NULL, version = version + 1
             WHERE attempt_version IS NOT NULL;",
        )?;
        // The rules a host had for all its threads: each has a copy of its own since layout 54, which an
        // upgrade just above made of them. Nothing reads them any more.
        tx.execute("DELETE FROM app_settings WHERE key = 'global_rules'", [])?;
        tx.commit()?;
        Ok(Self { host_open, held: ReentrantMutex::new(Held { conn, tx_depth: Cell::new(0) }) })
    }
}
