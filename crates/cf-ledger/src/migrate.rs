//! Database opening, layout upgrades, and read-only diagnostics (`ARCH-25`).

use std::cell::Cell;
use std::path::Path;

use cf_proto::MemberRole;
use parking_lot::ReentrantMutex;
use rusqlite::{params, Connection};

use crate::schema::{
    role_from, role_text, roles_from, roles_text, INDEPENDENT_MEMBERS, KEPT_FROM, SCHEMA, SCHEMA_VERSION, UPGRADES,
};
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

/// Before layout 47 drops the pairing (`upgrades/47.sql`): each former backup becomes a member of
/// its own with the roles it served under, its member's (a legacy `advisor` as `architect`, each
/// once, in its member's order), and its member's tier. A backup held no roles of its own, and
/// took whatever task of its member was moved to it. Everything else of it stays as it was. A
/// backup of a role that never had one (only leads and tiered roles did) is not guessed at: the
/// store is not brought up, and is left as it was.
///
/// A usage or credit rest written before layout 38's quota records is history that held nothing
/// back already ([`quota_history`]): it is let go with the pairing it was written for.
fn independent_members(conn: &Connection) -> Result<(), LedgerError> {
    let backups: Vec<(i64, String, String, String, Option<String>)> = conn
        .prepare(
            "SELECT backup.id, backup.name, member.role, member.roles, member.tier
             FROM members AS backup JOIN members AS member ON member.id = backup.backup_of ORDER BY backup.id",
        )?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)))?
        .collect::<Result<_, _>>()?;
    for (id, name, role, roles, tier) in backups {
        let listed = roles_from(&roles)?;
        let held = if listed.is_empty() { vec![role_from(&role)?] } else { listed };
        let mut served: Vec<MemberRole> = Vec::with_capacity(held.len());
        for role in held.into_iter().map(MemberRole::effective) {
            if !(role.has_tier() || role == MemberRole::Lead) {
                return Err(LedgerError::Conversion(format!("@{name} is the backup of a {}", role.word())));
            }
            if !served.contains(&role) {
                served.push(role);
            }
        }
        conn.execute(
            "UPDATE members SET role = ?2, roles = ?3, tier = ?4 WHERE id = ?1",
            params![id, role_text(served[0]), roles_text(&served), tier],
        )?;
    }
    let rests: Vec<(i64, String)> = conn
        .prepare("SELECT member_id, reason FROM member_cooldowns")?
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<Result<_, _>>()?;
    for (member, _) in rests.iter().filter(|(_, reason)| quota_history(reason)) {
        conn.execute("DELETE FROM member_cooldowns WHERE member_id = ?1", [member])?;
    }
    Ok(())
}

/// A usage or credit rest in one of the complete spellings builds before layout 38 wrote, which
/// those since read as history that holds nothing back (`QM-03`, `QM-11`). A Lead's exchange with
/// its backup could extend one without changing its words.
pub(crate) fn quota_history(reason: &str) -> bool {
    // Canonical duration, returning the routing pause capped at one hour. No multiplication
    // or conversion of the hour count is necessary, even for long provider windows.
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
    // Only the three unscoped alpha.10 forms could carry arbitrary Lead provider text.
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

/// Each row whose foreign key points at no row, as `table row <rowid> → parent`.
fn keys_leading_nowhere(conn: &Connection) -> Result<Vec<String>, LedgerError> {
    let mut check = conn.prepare("PRAGMA foreign_key_check")?;
    let rows = check.query_map([], |row| {
        let (table, rowid, parent): (String, Option<i64>, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        Ok(format!("{table} row {} → {parent}", rowid.map_or_else(|| "?".to_owned(), |id| id.to_string())))
    })?;
    Ok(rows.collect::<Result<_, _>>()?)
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
        conn.pragma_update(None, "cache_size", -32768)?;
        Self::prepared(conn)
    }

    /// Opens the store at `path` beside the host that holds it open, as a test looks at a live
    /// board. Only a host opens its store with [`Ledger::open`], which claims a new host
    /// generation and ends the waits of the host before it. This open does neither: it reads
    /// the running host's generation as it is, and that host's protected stops, staged moves
    /// and pending receipts stay its own. The store must already be of this layout: one of
    /// another layout, or none, is refused and not brought up or made.
    ///
    /// For tests that inspect a live host's store only: production code, and a host's startup
    /// above all, must never call it.
    #[doc(hidden)]
    pub fn open_beside_its_host(path: &Path) -> Result<Self, LedgerError> {
        let mut flags = rusqlite::OpenFlags::default();
        flags.remove(rusqlite::OpenFlags::SQLITE_OPEN_CREATE);
        let conn = Connection::open_with_flags(path, flags)?;
        conn.pragma_update(None, "busy_timeout", 5000)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "cache_size", -32768)?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        match conn.query_row("PRAGMA user_version", [], |row| row.get::<_, i64>(0))? {
            SCHEMA_VERSION => {}
            newer if newer > SCHEMA_VERSION => return Err(LedgerError::Newer { found: newer, known: SCHEMA_VERSION }),
            older => return Err(LedgerError::Older { found: older, known: SCHEMA_VERSION }),
        }
        let host_open =
            conn.query_row("SELECT host_open FROM host_generation WHERE singleton = 1", [], |row| row.get(0))?;
        Ok(Self { host_open, held: ReentrantMutex::new(Held { conn, tx_depth: Cell::new(0) }) })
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
                let steps = UPGRADES.iter().skip(usize::try_from(kept - KEPT_FROM).unwrap_or(usize::MAX));
                // A table made again (`upgrades/40.sql`) drops the one its children point at,
                // which foreign keys refuse; SQLite turns them off only outside a transaction.
                // Every key is checked whole before the change is kept, and they are on again
                // after it. A failed step drops the change, and the connection with it.
                conn.pragma_update(None, "foreign_keys", "OFF")?;
                let tx = conn.unchecked_transaction()?;
                tx.execute_batch(&whole)?;
                for (layout, step) in (kept + 1..).zip(steps) {
                    if layout == INDEPENDENT_MEMBERS {
                        independent_members(&tx)?;
                    }
                    tx.execute_batch(step)?;
                }
                let broken = keys_leading_nowhere(&tx)?;
                if !broken.is_empty() {
                    return Err(LedgerError::Unknown(format!(
                        "brought up from layout {kept}, rows would point at none: {}",
                        broken.join(", ")
                    )));
                }
                tx.pragma_update(None, "user_version", SCHEMA_VERSION)?;
                tx.commit()?;
                conn.pragma_update(None, "foreign_keys", "ON")?;
            }
            newer if newer > SCHEMA_VERSION => return Err(LedgerError::Newer { found: newer, known: SCHEMA_VERSION }),
            older => return Err(LedgerError::Older { found: older, known: SCHEMA_VERSION }),
        }
        // A new host cannot resume the previous host's waits. Keep protected stages
        // for explicit recovery and consume their reservations in the same transaction.
        let tx = conn.unchecked_transaction()?;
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
