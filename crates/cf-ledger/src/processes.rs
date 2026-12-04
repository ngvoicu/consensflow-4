//! Tracked OS process rows for member terminals (`ARCH-25`).

use rusqlite::params;

use crate::{Closed, Ledger, LedgerError, SeenProcess};

impl Ledger {
    /// Writes down one process of a member's terminal as it was seen: once for each identity,
    /// however often it is seen. A row for a terminal a host has already marked as ended by
    /// itself is marked so too, in the same statement: a write that was under way while the
    /// host ended the terminal cannot leave one row of that terminal unmarked.
    pub fn member_process_seen(&self, member_id: i64, seen: &SeenProcess) -> Result<(), LedgerError> {
        self.exec(
            "INSERT OR IGNORE INTO member_processes (member_id, boot, pid, unique_id, version, closed, terminal)
             VALUES (?1, ?2, ?3, ?4, ?5,
                     max(?6, coalesce((SELECT max(closed) FROM member_processes
                                       WHERE member_id = ?1 AND terminal = ?7 AND ?7 != 0), 0)),
                     ?7)",
            params![
                member_id,
                seen.boot,
                i64::from(seen.pid),
                seen.unique.cast_signed(),
                i64::from(seen.version),
                seen.closed.stored(),
                seen.terminal.cast_signed()
            ],
        )
    }

    /// Every process that was written down for a member's terminals.
    pub fn member_processes(&self, member_id: i64) -> Result<Vec<SeenProcess>, LedgerError> {
        self.many(
            "SELECT boot, pid, unique_id, version, closed, terminal FROM member_processes WHERE member_id = ?1
             ORDER BY unique_id, version",
            [member_id],
            |row| {
                let (pid, unique, version): (i64, i64, i64) = (row.get(1)?, row.get(2)?, row.get(3)?);
                let (closed, terminal): (i64, i64) = (row.get(4)?, row.get(5)?);
                Ok(Ok(SeenProcess {
                    boot: row.get(0)?,
                    pid: u32::try_from(pid).unwrap_or(0),
                    unique: unique.cast_unsigned(),
                    version: u32::try_from(version).unwrap_or(0),
                    closed: Closed::read(closed),
                    terminal: terminal.cast_unsigned(),
                }))
            },
        )
    }

    /// Forgets what was written down of a member's terminals: nothing of theirs is running.
    pub fn member_processes_forget(&self, member_id: i64) -> Result<(), LedgerError> {
        self.exec("DELETE FROM member_processes WHERE member_id = ?1", [member_id])
    }

    /// Marks what is written down for **one terminal** of a member's as of a terminal a host
    /// itself ended: what still runs of it is said at the member's next start, and not
    /// ended. Rows of the member's other terminals stay as they are.
    pub fn member_processes_closed(&self, member_id: i64, terminal: u64) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE member_processes SET closed = ?3 WHERE member_id = ?1 AND terminal = ?2 AND closed = 0",
            params![member_id, terminal.cast_signed(), Closed::ByAHost.stored()],
        )
    }

    /// Forgets these of a member's rows, each by its unique id and version: they name
    /// nothing that runs any more.
    pub fn member_processes_drop(&self, member_id: i64, boot: &str, gone: &[(u64, u32)]) -> Result<(), LedgerError> {
        self.atomic(|| {
            let conn = self.conn();
            let mut stmt = conn.prepare_cached(
                "DELETE FROM member_processes
                 WHERE member_id = ?1 AND boot = ?2 AND unique_id = ?3 AND version = ?4",
            )?;
            for (unique, version) in gone {
                stmt.execute(params![member_id, boot, unique.cast_signed(), i64::from(*version)])?;
            }
            Ok(())
        })
    }

    /// Forgets what was written down in any run of the machine but `boot`: the system's
    /// ids begin again with each run, so those rows name nothing that runs now.
    pub fn member_processes_forget_other_runs(&self, boot: &str) -> Result<(), LedgerError> {
        self.exec("DELETE FROM member_processes WHERE boot != ?1", [boot])
    }
}
