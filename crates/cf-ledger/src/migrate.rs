//! Database opening, atomic migration backups, layout upgrades, and read-only diagnostics (`ARCH-25`).

use std::cell::Cell;
use std::path::Path;

use parking_lot::ReentrantMutex;
use rusqlite::Connection;

use crate::schema::{KEPT_FROM, SCHEMA, SCHEMA_VERSION, UPGRADES};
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
    let open_tasks_count = count_of(
        "SELECT COUNT(*) FROM tasks WHERE state NOT IN ('backlog', 'lined', 'finished', 'checked', 'cancelled')",
    );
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

/// What a store of layout 26 lacks of the last build of it: layout 26 was made by two builds
/// that were each given to the owner to run (`e1ead30`, `e930be0`), and by others between them
/// that were not. The later added a hand-over a later Switch replaced (`messages.superseded`),
/// what a conversation's last terminal was started on (`conversations.launched_*`) and a member's
/// turn under way (`turns_under_way`, kept anew: what it held is only a cut turn's note). Each is
/// added where it is not there, so that `upgrades/27.sql` finds the same store from either.
fn layout_26_whole(conn: &Connection) -> Result<String, LedgerError> {
    let columns = |table: &str| -> Result<Vec<String>, LedgerError> {
        let mut statement = conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let names = statement.query_map([], |row| row.get::<_, String>(1))?;
        Ok(names.collect::<Result<_, _>>()?)
    };
    let mut sql = String::new();
    if !columns("messages")?.iter().any(|column| column == "superseded") {
        sql.push_str("ALTER TABLE messages ADD COLUMN superseded INTEGER NOT NULL DEFAULT 0;\n");
    }
    let conversations = columns("conversations")?;
    for (column, kind) in [("launched_model", "TEXT"), ("launched_effort", "TEXT"), ("launched_at_ms", "INTEGER")] {
        if !conversations.iter().any(|there| there == column) {
            sql.push_str(&format!("ALTER TABLE conversations ADD COLUMN {column} {kind};\n"));
        }
    }
    sql.push_str(
        "DROP TABLE IF EXISTS turns_under_way;
         CREATE TABLE turns_under_way (
             member_id    INTEGER PRIMARY KEY REFERENCES members(id) ON DELETE CASCADE,
             began_at_ms  INTEGER NOT NULL,
             read_message INTEGER,
             cut_by       INTEGER NOT NULL DEFAULT 0
         );\n",
    );
    Ok(sql)
}

impl Ledger {
    /// Opens the store at `path`, making it when it is not there.
    pub fn open(path: &Path) -> Result<Self, LedgerError> {
        if let Some(parent) = path.parent() {
            // A folder that cannot be made shows as the open's own error just below.
            let _ = std::fs::create_dir_all(parent);
        }
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        // A store of a kept layout is copied aside, as it is, before it is brought up: staged
        // via a temporary file and atomically renamed to `<file>.layout-<n>` so an interrupted
        // backup never leaves a corrupt partial snapshot.
        let found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if (KEPT_FROM..SCHEMA_VERSION).contains(&found) {
            let mut kept = path.as_os_str().to_owned();
            kept.push(format!(".layout-{found}"));
            let kept = std::path::PathBuf::from(kept);
            if !kept.exists() {
                let mut tmp = kept.as_os_str().to_owned();
                tmp.push(".tmp");
                let tmp = std::path::PathBuf::from(tmp);
                if tmp.exists() {
                    let _ = std::fs::remove_file(&tmp);
                }
                conn.execute("VACUUM INTO ?1", [tmp.to_string_lossy()])?;
                std::fs::rename(&tmp, &kept)?;
            }
        }
        Self::prepared(conn)
    }

    /// A store that lives in memory, for tests.
    pub fn in_memory() -> Result<Self, LedgerError> {
        Self::prepared(Connection::open_in_memory()?)
    }

    fn prepared(conn: Connection) -> Result<Self, LedgerError> {
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let found: i64 = conn.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        match found {
            0 => {
                conn.execute_batch(&format!("BEGIN; {SCHEMA} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;"))?;
            }
            SCHEMA_VERSION => {}
            kept if (KEPT_FROM..SCHEMA_VERSION).contains(&kept) => {
                // Brought up a layout at a time, all of it in one change. A store of layout 26
                // is first made whole: two builds made layout 26 (see `layout_26_whole`).
                let whole = if kept == 26 { layout_26_whole(&conn)? } else { String::new() };
                let steps: Vec<&str> =
                    UPGRADES.iter().skip(usize::try_from(kept - KEPT_FROM).unwrap_or(usize::MAX)).copied().collect();
                conn.execute_batch(&format!(
                    "BEGIN; {whole} {} PRAGMA user_version = {SCHEMA_VERSION}; COMMIT;",
                    steps.join("\n")
                ))?;
            }
            newer if newer > SCHEMA_VERSION => return Err(LedgerError::Newer { found: newer, known: SCHEMA_VERSION }),
            older => return Err(LedgerError::Older { found: older, known: SCHEMA_VERSION }),
        }
        Ok(Self { held: ReentrantMutex::new(Held { conn, tx_depth: Cell::new(0) }) })
    }
}
