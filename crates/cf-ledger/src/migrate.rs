//! Database initialization and read-only diagnostics (`ARCH-25`).

use std::cell::Cell;
use std::path::Path;

use parking_lot::ReentrantMutex;
use rusqlite::{config::DbConfig, Connection};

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
    let conn = Connection::open_with_flags(
        path,
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY | rusqlite::OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    let _ = conn.pragma_update(None, "busy_timeout", 2000);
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

/// The one layout an older store is still brought up from: 47, the last before the Lead role
/// was removed. Older alpha layouts are refused as before.
const UPGRADABLE_FROM: i64 = 47;
/// Layout 47 -> 48: deletes every Lead with its messages and drops the feature-check columns.
const UPGRADE_TO_48: &str = include_str!("../upgrades/48.sql");

/// Whether a store that says layout 47 is one: its tasks still have the feature-check columns.
fn is_layout_47(conn: &Connection) -> Result<bool, LedgerError> {
    let mut statement = conn.prepare("SELECT name FROM pragma_table_info('tasks')")?;
    let columns = statement.query_map([], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
    let has_members =
        conn.prepare("SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'members'")?.exists([])?;
    Ok(has_members && ["checked", "checked_by", "parent_feature_id"].iter().all(|c| columns.iter().any(|x| x == c)))
}

/// Brings a layout-47 store up to [`SCHEMA_VERSION`] in one transaction, after copying it whole
/// beside itself (`<file>.pre-48-<ms>`) when it lives in a file.
fn upgrade_from_47(conn: &mut Connection, backup_of: Option<&Path>) -> Result<(), LedgerError> {
    if let Some(path) = backup_of {
        // SQLite's own clock names the copy: the host's time of day is not handed to the store.
        let stamp: i64 = conn.query_row("SELECT CAST(unixepoch('subsec') * 1000 AS INTEGER)", [], |row| row.get(0))?;
        let mut backup = path.as_os_str().to_owned();
        backup.push(format!(".pre-48-{stamp}"));
        conn.execute("VACUUM INTO ?1", [backup.to_string_lossy().as_ref()])?;
    }
    conn.pragma_update(None, "foreign_keys", "ON")?;
    let tx = conn.transaction()?;
    tx.execute_batch(UPGRADE_TO_48)?;
    if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(LedgerError::Unknown("foreign key violation after upgrading the board to layout 48".into()));
    }
    tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    tx.commit()?;
    Ok(())
}

/// Check compatibility before changing the journal mode. Even closing a rejected
/// database can otherwise checkpoint an outstanding WAL into the database file.
fn prepare_connection(conn: &mut Connection, allow_create: bool, backup_of: Option<&Path>) -> Result<(), LedgerError> {
    conn.pragma_update(None, "busy_timeout", 5000)?;
    let mut found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if found == UPGRADABLE_FROM && allow_create && is_layout_47(conn)? {
        upgrade_from_47(conn, backup_of)?;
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
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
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
        if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
            return Err(LedgerError::Unknown("foreign key violation in the new board database".into()));
        }
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
        tx.commit()?;
    }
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
        let host_open =
            conn.query_row("SELECT host_open FROM host_generation WHERE singleton = 1", [], |row| row.get(0))?;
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
        crate::projects::transition_legacy_architect_advisor_rules(&tx)?;
        tx.commit()?;
        Ok(Self { host_open, held: ReentrantMutex::new(Held { conn, tx_depth: Cell::new(0) }) })
    }
}
