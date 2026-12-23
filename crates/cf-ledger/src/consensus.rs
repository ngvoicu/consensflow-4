//! The Counsel Consensus Group's rounds, who takes part in each and what they wrote
//! (layout 50). What may happen to a round is `cf-engine`'s to say: it reads a row, changes it and
//! writes it back inside one [`Ledger::atomic`].

use cf_proto::{ConsensusEntryKind, ConsensusParticipantRole, ConsensusParticipantStatus, ConsensusRoundState};
use rusqlite::{params, ErrorCode, Row};

use crate::schema::{from_ms, ms, Raw};
use crate::{Ledger, LedgerError};

/// One round of `consensus_rounds`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsensusRound {
    pub id: i64,
    pub project_id: i64,
    /// Its number in its project, from 1.
    pub number: u32,
    pub title: String,
    pub question: String,
    pub context: String,
    /// Counts up with each amendment, from 1.
    pub version: u32,
    pub state: ConsensusRoundState,
    /// The automatic follow-ups made since the person last wrote to the Coordinator.
    pub followup_count: u32,
    /// When its first positions went to the Coordinator; none while they are sealed.
    pub opened_at_ms: Option<u64>,
    pub synthesis: Option<String>,
    /// The earlier round this one takes up again.
    pub parent_round_id: Option<i64>,
    /// The newest entry there was as the Coordinator was last given the replies; `0` before any.
    pub last_delivered_entry_id: i64,
    pub created_at_ms: u64,
    pub updated_at_ms: u64,
    pub closed_at_ms: Option<u64>,
}

/// A round as it is first written down.
#[derive(Debug, Clone)]
pub struct NewConsensusRound<'a> {
    pub project_id: i64,
    pub title: &'a str,
    pub question: &'a str,
    pub context: &'a str,
    pub state: ConsensusRoundState,
    pub parent_round_id: Option<i64>,
}

/// One participant of a round. Having a row is what lets a member read the round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsensusParticipant {
    pub round_id: i64,
    pub member_id: i64,
    pub role: ConsensusParticipantRole,
    pub status: ConsensusParticipantStatus,
    /// The last version of the question it was given; `0` before any.
    pub seen_version: u32,
    /// What its reply to what it was last asked is; none where it was asked nothing.
    pub asked_kind: Option<ConsensusEntryKind>,
    /// The follow-up question or the claim it was last asked; none where that is the round's own
    /// question.
    pub asked_prompt: Option<String>,
    /// The message that asks it: one before it asks for nothing any more.
    pub asked_message_id: Option<i64>,
    /// Whether it read what it was last asked.
    pub prompt_read: bool,
    /// Whether it was reminded of what it was last asked.
    pub nudged: bool,
    /// Whether the Coordinator was told that it was skipped.
    pub skip_told: bool,
}

/// What a participant wrote on a round.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConsensusEntry {
    pub id: i64,
    pub round_id: i64,
    /// The version of the question it answers.
    pub version: u32,
    pub member_id: i64,
    pub kind: ConsensusEntryKind,
    pub body: String,
    pub created_at_ms: u64,
}

const ROUND_COLS: &str = "id, project_id, number, title, question, context, version, state, followup_count, \
     opened_at_ms, synthesis, parent_round_id, last_delivered_entry_id, created_at_ms, updated_at_ms, closed_at_ms";
const PARTICIPANT_COLS: &str = "round_id, member_id, role, status, seen_version, asked_kind, asked_prompt, \
     asked_message_id, prompt_read, nudged, skip_told";
const ENTRY_COLS: &str = "id, round_id, version, member_id, kind, body, created_at_ms";

/// Reads the value a stored word names, or ends the row in the error of a word this build does not
/// know.
macro_rules! known {
    ($kind:ty, $word:expr) => {{
        let word: String = $word;
        match <$kind>::from_word(&word) {
            Some(value) => value,
            None => return Ok(Err(LedgerError::Unknown(format!("{} {word:?}", stringify!($kind))))),
        }
    }};
}

fn round_row(row: &Row<'_>) -> Raw<ConsensusRound> {
    Ok(Ok(ConsensusRound {
        id: row.get(0)?,
        project_id: row.get(1)?,
        number: row.get(2)?,
        title: row.get(3)?,
        question: row.get(4)?,
        context: row.get(5)?,
        version: row.get(6)?,
        state: known!(ConsensusRoundState, row.get(7)?),
        followup_count: row.get(8)?,
        opened_at_ms: row.get::<_, Option<i64>>(9)?.map(from_ms),
        synthesis: row.get(10)?,
        parent_round_id: row.get(11)?,
        last_delivered_entry_id: row.get(12)?,
        created_at_ms: from_ms(row.get(13)?),
        updated_at_ms: from_ms(row.get(14)?),
        closed_at_ms: row.get::<_, Option<i64>>(15)?.map(from_ms),
    }))
}

fn participant_row(row: &Row<'_>) -> Raw<ConsensusParticipant> {
    Ok(Ok(ConsensusParticipant {
        round_id: row.get(0)?,
        member_id: row.get(1)?,
        role: known!(ConsensusParticipantRole, row.get(2)?),
        status: known!(ConsensusParticipantStatus, row.get(3)?),
        seen_version: row.get(4)?,
        asked_kind: match row.get::<_, Option<String>>(5)? {
            Some(word) => Some(known!(ConsensusEntryKind, word)),
            None => None,
        },
        asked_prompt: row.get(6)?,
        asked_message_id: row.get(7)?,
        prompt_read: row.get(8)?,
        nudged: row.get(9)?,
        skip_told: row.get(10)?,
    }))
}

fn entry_row(row: &Row<'_>) -> Raw<ConsensusEntry> {
    Ok(Ok(ConsensusEntry {
        id: row.get(0)?,
        round_id: row.get(1)?,
        version: row.get(2)?,
        member_id: row.get(3)?,
        kind: known!(ConsensusEntryKind, row.get(4)?),
        body: row.get(5)?,
        created_at_ms: from_ms(row.get(6)?),
    }))
}

/// A write that would leave a project with two active rounds, told apart from a store that failed.
/// `consensus_rounds_one_active` is the one unique index a round's write can meet: its number is
/// the next one free.
fn one_active(error: rusqlite::Error) -> LedgerError {
    match error {
        rusqlite::Error::SqliteFailure(why, _)
            if why.code == ErrorCode::ConstraintViolation
                && why.extended_code == rusqlite::ffi::SQLITE_CONSTRAINT_UNIQUE =>
        {
            LedgerError::ConsensusRoundActive
        }
        error => error.into(),
    }
}

impl Ledger {
    /// Writes a round down under its project's next number. Refused when it is active and another
    /// one is.
    pub fn consensus_round_add(
        &self,
        round: &NewConsensusRound<'_>,
        now_ms: u64,
    ) -> Result<ConsensusRound, LedgerError> {
        let id = {
            let conn = self.conn();
            conn.prepare_cached(
                "INSERT INTO consensus_rounds
                     (project_id, number, title, question, context, state, parent_round_id, created_at_ms, updated_at_ms)
                 SELECT ?1, COALESCE(MAX(number), 0) + 1, ?2, ?3, ?4, ?5, ?6, ?7, ?7
                 FROM consensus_rounds WHERE project_id = ?1",
            )?
            .execute(params![
                round.project_id,
                round.title,
                round.question,
                round.context,
                round.state.word(),
                round.parent_round_id,
                ms(now_ms),
            ])
            .map_err(one_active)?;
            conn.last_insert_rowid()
        };
        self.consensus_round(id)?.ok_or_else(|| LedgerError::Unknown(format!("consensus round {id}, just written")))
    }

    /// Writes back all of a round that may change. Refused when it is active now and another one is.
    pub fn consensus_round_update(&self, round: &ConsensusRound, now_ms: u64) -> Result<(), LedgerError> {
        self.conn()
            .prepare_cached(
                "UPDATE consensus_rounds SET title = ?2, question = ?3, context = ?4, version = ?5, state = ?6,
                     followup_count = ?7, opened_at_ms = ?8, synthesis = ?9, parent_round_id = ?10,
                     last_delivered_entry_id = ?11, closed_at_ms = ?12, updated_at_ms = ?13
                 WHERE id = ?1",
            )?
            .execute(params![
                round.id,
                round.title,
                round.question,
                round.context,
                round.version,
                round.state.word(),
                round.followup_count,
                round.opened_at_ms.map(ms),
                round.synthesis,
                round.parent_round_id,
                round.last_delivered_entry_id,
                round.closed_at_ms.map(ms),
                ms(now_ms),
            ])
            .map_err(one_active)?;
        Ok(())
    }

    pub fn consensus_round(&self, id: i64) -> Result<Option<ConsensusRound>, LedgerError> {
        self.one(&format!("SELECT {ROUND_COLS} FROM consensus_rounds WHERE id = ?1"), [id], round_row)
    }

    /// The round a project calls `number`.
    pub fn consensus_round_numbered(
        &self,
        project_id: i64,
        number: u32,
    ) -> Result<Option<ConsensusRound>, LedgerError> {
        self.one(
            &format!("SELECT {ROUND_COLS} FROM consensus_rounds WHERE project_id = ?1 AND number = ?2"),
            params![project_id, number],
            round_row,
        )
    }

    pub fn consensus_round_active(&self, project_id: i64) -> Result<Option<ConsensusRound>, LedgerError> {
        self.one(
            &format!("SELECT {ROUND_COLS} FROM consensus_rounds WHERE project_id = ?1 AND state = 'active'"),
            [project_id],
            round_row,
        )
    }

    /// Every round of a project, by number.
    pub fn consensus_rounds(&self, project_id: i64) -> Result<Vec<ConsensusRound>, LedgerError> {
        self.many(
            &format!("SELECT {ROUND_COLS} FROM consensus_rounds WHERE project_id = ?1 ORDER BY number"),
            [project_id],
            round_row,
        )
    }

    /// Writes a participant of a round down, or writes back what changed of it.
    pub fn consensus_participant_set(
        &self,
        participant: &ConsensusParticipant,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.exec(
            "INSERT INTO consensus_participants
                 (round_id, member_id, role, status, seen_version, asked_kind, asked_prompt, asked_message_id,
                  prompt_read, nudged, skip_told, updated_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT (round_id, member_id) DO UPDATE SET role = excluded.role, status = excluded.status,
                 seen_version = excluded.seen_version, asked_kind = excluded.asked_kind,
                 asked_prompt = excluded.asked_prompt, asked_message_id = excluded.asked_message_id,
                 prompt_read = excluded.prompt_read, nudged = excluded.nudged, skip_told = excluded.skip_told,
                 updated_at_ms = excluded.updated_at_ms",
            params![
                participant.round_id,
                participant.member_id,
                participant.role.word(),
                participant.status.word(),
                participant.seen_version,
                participant.asked_kind.map(ConsensusEntryKind::word),
                participant.asked_prompt,
                participant.asked_message_id,
                participant.prompt_read,
                participant.nudged,
                participant.skip_told,
                ms(now_ms),
            ],
        )
    }

    /// `member_id`'s part in a round; none where the round began without it.
    pub fn consensus_participant(
        &self,
        round_id: i64,
        member_id: i64,
    ) -> Result<Option<ConsensusParticipant>, LedgerError> {
        self.one(
            &format!("SELECT {PARTICIPANT_COLS} FROM consensus_participants WHERE round_id = ?1 AND member_id = ?2"),
            [round_id, member_id],
            participant_row,
        )
    }

    /// Who takes part in a round, the earliest added to the team first.
    pub fn consensus_participants(&self, round_id: i64) -> Result<Vec<ConsensusParticipant>, LedgerError> {
        self.many(
            &format!("SELECT {PARTICIPANT_COLS} FROM consensus_participants WHERE round_id = ?1 ORDER BY member_id"),
            [round_id],
            participant_row,
        )
    }

    /// Writes down what a participant wrote on a round. One who takes no part in it cannot.
    pub fn consensus_entry_add(
        &self,
        round_id: i64,
        member_id: i64,
        version: u32,
        kind: ConsensusEntryKind,
        body: &str,
        now_ms: u64,
    ) -> Result<ConsensusEntry, LedgerError> {
        let conn = self.conn();
        conn.prepare_cached(
            "INSERT INTO consensus_entries (round_id, version, member_id, kind, body, created_at_ms)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?
        .execute(params![round_id, version, member_id, kind.word(), body, ms(now_ms)])?;
        Ok(ConsensusEntry {
            id: conn.last_insert_rowid(),
            round_id,
            version,
            member_id,
            kind,
            body: body.to_owned(),
            created_at_ms: now_ms,
        })
    }

    /// Everything written on a round, sealed or not, oldest first.
    pub fn consensus_entries(&self, round_id: i64) -> Result<Vec<ConsensusEntry>, LedgerError> {
        self.many(
            &format!("SELECT {ENTRY_COLS} FROM consensus_entries WHERE round_id = ?1 ORDER BY id"),
            [round_id],
            entry_row,
        )
    }
}
