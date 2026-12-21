//! Standing seats that must reopen an existing conversation in place.

use rusqlite::params;

use crate::schema::{from_ms, ms};
use crate::{Ledger, LedgerError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalSession {
    pub harness: String,
    pub session_id: String,
    /// Canonical source of an append-only log. Pi also requires this exact path to resume.
    pub locator: Option<String>,
    /// Opaque cursor before the first turn that belongs on this board.
    pub history_boundary: Option<String>,
    pub created_at_ms: u64,
}

fn session_row(row: &rusqlite::Row<'_>) -> crate::schema::Raw<ExternalSession> {
    Ok(Ok(ExternalSession {
        harness: row.get(0)?,
        session_id: row.get(1)?,
        locator: row.get(2)?,
        history_boundary: row.get(3)?,
        created_at_ms: from_ms(row.get(4)?),
    }))
}

impl Ledger {
    /// Record the import in the same transaction as the seat and its standing conversation.
    /// The unique harness/session pair also protects against concurrent imports.
    pub fn external_session_set(&self, member_id: i64, session: &ExternalSession) -> Result<(), LedgerError> {
        self.atomic(|| {
            if let Some(existing) = self.external_session_get(member_id)? {
                return if &existing == session { Ok(()) } else { Err(LedgerError::SessionClaimed) };
            }
            if self.external_session_find_claim(&session.harness, &session.session_id)?.is_some() {
                return Err(LedgerError::SessionClaimed);
            }
            self.exec(
                "INSERT INTO external_sessions (member_id, harness, session_id, locator, history_boundary, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    member_id,
                    session.harness,
                    session.session_id,
                    session.locator,
                    session.history_boundary,
                    ms(session.created_at_ms),
                ],
            )
        })
    }

    pub fn external_session_get(&self, member_id: i64) -> Result<Option<ExternalSession>, LedgerError> {
        self.one(
            "SELECT harness, session_id, locator, history_boundary, created_at FROM external_sessions WHERE member_id = ?1",
            [member_id],
            session_row,
        )
    }

    pub fn external_session_clear(&self, member_id: i64) -> Result<(), LedgerError> {
        self.atomic(|| {
            self.exec(
                "INSERT OR REPLACE INTO retired_session_boundaries (member_id,harness,session_id,locator,history_boundary,created_at)
                 SELECT member_id,harness,session_id,locator,history_boundary,created_at FROM external_sessions WHERE member_id = ?1",
                [member_id],
            )?;
            self.exec("DELETE FROM external_sessions WHERE member_id = ?1", [member_id])
        })
    }

    /// The privacy boundary belongs to the conversation, even after its active claim ends.
    pub fn session_boundary(
        &self,
        member_id: i64,
        harness: &str,
        session_id: &str,
    ) -> Result<Option<ExternalSession>, LedgerError> {
        self.one(
            "SELECT harness, session_id, locator, history_boundary, created_at FROM external_sessions
             WHERE member_id = ?1 AND harness = ?2 AND session_id = ?3
             UNION ALL
             SELECT harness, session_id, locator, history_boundary, created_at FROM retired_session_boundaries
             WHERE member_id = ?1 AND harness = ?2 AND session_id = ?3 LIMIT 1",
            params![member_id, harness, session_id],
            session_row,
        )
    }

    /// Releasing the active claim does not make an archived record safe to import.
    /// History can refresh it from disk and a worker can continue it with --after.
    pub fn external_session_find_claim(&self, harness: &str, session_id: &str) -> Result<Option<i64>, LedgerError> {
        self.one(
            "SELECT member_id FROM external_sessions WHERE harness = ?1 AND session_id = ?2
             UNION ALL SELECT member_id FROM conversations WHERE harness = ?1 AND name = ?2
             UNION ALL SELECT member_id FROM earlier_conversations WHERE harness = ?1 AND name = ?2
             UNION ALL SELECT member_id FROM said_copies WHERE harness = ?1 AND conversation = ?2 LIMIT 1",
            params![harness, session_id],
            |row| Ok(Ok(row.get(0)?)),
        )
    }

    /// A delayed reader must never follow another seat's import. Check again in the
    /// write transaction, as the record may have changed hands during a disk read.
    pub fn imported_elsewhere(&self, member_id: i64, harness: &str, name: &str) -> Result<bool, LedgerError> {
        Ok(self
            .conn()
            .prepare_cached(
                "SELECT 1 FROM external_sessions WHERE harness=?1 AND session_id=?2 AND member_id<>?3
             UNION ALL SELECT 1 FROM retired_session_boundaries WHERE harness=?1 AND session_id=?2 AND member_id<>?3
             AND NOT EXISTS (SELECT 1 FROM external_sessions WHERE member_id=?3 AND harness=?1 AND session_id=?2)",
            )?
            .exists(params![harness, name, member_id])?)
    }
}
