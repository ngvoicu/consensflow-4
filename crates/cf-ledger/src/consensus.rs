//! The Counsel Consensus Group's rounds, who takes part in each and what they wrote
//! (layout 51). What may happen to a round is `cf-engine`'s to say: it reads a row, changes it and
//! writes it back inside one [`Ledger::atomic`].

use cf_proto::{
    ConsensusEntryKind, ConsensusParticipantRole, ConsensusParticipantStatus, ConsensusRoundState,
    ConsensusRoundSummary, CONSENSUS_SEARCH_DEFAULT_LIMIT, CONSENSUS_SEARCH_MAX_LIMIT,
};
use rusqlite::functions::FunctionFlags;
use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, ErrorCode, Row};

use crate::schema::{from_ms, known, ms, Raw};
use crate::{Ledger, LedgerError};

/// The words of a search that are looked for; what comes after them is not.
const SEARCH_WORDS_MOST: usize = 8;

/// Who reads a project's rounds, which decides what they are shown and can find of them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsensusReader {
    Person,
    Coordinator,
    /// A member, by its id: it reads the rounds it takes part in.
    Participant(i64),
}

/// Who a round is of. A project has at most one active round of each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConsensusOrigin {
    /// The Coordinator's own, asked for the person.
    Manual,
    /// A run of a routine ([`crate::RoutineRun`]).
    Routine,
}

impl ConsensusOrigin {
    pub const fn word(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Routine => "routine",
        }
    }

    fn from_word(word: &str) -> Option<Self> {
        [Self::Manual, Self::Routine].into_iter().find(|origin| origin.word() == word)
    }
}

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
    pub origin: ConsensusOrigin,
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
    pub origin: ConsensusOrigin,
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
     opened_at_ms, synthesis, parent_round_id, last_delivered_entry_id, created_at_ms, updated_at_ms, closed_at_ms, \
     origin";
/// The rounds of a project, its `?1`, that are no routine's: what its lists and searches are of.
const MANUAL: &str = "project_id = ?1 AND origin = 'manual'";
const PARTICIPANT_COLS: &str = "round_id, member_id, role, status, seen_version, asked_kind, asked_prompt, \
     asked_message_id, prompt_read, nudged, skip_told";
const ENTRY_COLS: &str = "id, round_id, version, member_id, kind, body, created_at_ms";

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
        origin: known!(ConsensusOrigin, row.get(16)?),
    }))
}

fn summary_row(row: &Row<'_>) -> Raw<ConsensusRoundSummary> {
    Ok(Ok(ConsensusRoundSummary {
        number: row.get(0)?,
        title: row.get(1)?,
        state: known!(ConsensusRoundState, row.get(2)?),
        version: row.get(3)?,
        targeted_count: row.get(4)?,
        answered_count: row.get(5)?,
        has_synthesis: row.get(6)?,
        created_at_ms: from_ms(row.get(7)?),
        updated_at_ms: from_ms(row.get(8)?),
    }))
}

/// Gives `conn` the SQL function `cf_contains(text, word)`: whether `word`, which is in lowercase, is
/// in `text` in any case. `LIKE` ignores the case of A to Z alone. Nothing is in a text that is null.
pub(crate) fn add_contains(conn: &Connection) -> rusqlite::Result<()> {
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC;
    conn.create_scalar_function("cf_contains", 2, flags, |call| {
        let (text, word) = (call.get_raw(0).as_str_or_null()?, call.get_raw(1).as_str()?);
        Ok(text.is_some_and(|text| text.to_lowercase().contains(word)))
    })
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

/// A write that would leave a project with two active rounds of one origin, told apart from a store
/// that failed. `consensus_rounds_one_active_of_origin` is the one unique index a round's write can meet: its number is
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
    /// one of its origin is.
    pub fn consensus_round_add(
        &self,
        round: &NewConsensusRound<'_>,
        now_ms: u64,
    ) -> Result<ConsensusRound, LedgerError> {
        let id = {
            let conn = self.conn();
            conn.prepare_cached(
                "INSERT INTO consensus_rounds
                     (project_id, number, title, question, context, state, parent_round_id, created_at_ms,
                      updated_at_ms, origin)
                 SELECT ?1, COALESCE(MAX(number), 0) + 1, ?2, ?3, ?4, ?5, ?6, ?7, ?7, ?8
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
                round.origin.word(),
            ])
            .map_err(one_active)?;
            conn.last_insert_rowid()
        };
        self.consensus_round(id)?.ok_or_else(|| LedgerError::Unknown(format!("consensus round {id}, just written")))
    }

    /// Writes back all of a round that may change. Refused when it is active now and another one of
    /// its origin is.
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

    /// The active round of `origin`.
    pub fn consensus_round_active_of(
        &self,
        project_id: i64,
        origin: ConsensusOrigin,
    ) -> Result<Option<ConsensusRound>, LedgerError> {
        self.one(
            &format!(
                "SELECT {ROUND_COLS} FROM consensus_rounds WHERE project_id = ?1 AND state = 'active' AND origin = ?2"
            ),
            params![project_id, origin.word()],
            round_row,
        )
    }

    /// The active rounds of a project, at most one of each origin, by number.
    pub fn consensus_rounds_active(&self, project_id: i64) -> Result<Vec<ConsensusRound>, LedgerError> {
        self.many(
            &format!(
                "SELECT {ROUND_COLS} FROM consensus_rounds WHERE project_id = ?1 AND state = 'active' ORDER BY number"
            ),
            [project_id],
            round_row,
        )
    }

    /// Every round of a project but those of its routines, by number.
    pub fn consensus_rounds(&self, project_id: i64) -> Result<Vec<ConsensusRound>, LedgerError> {
        self.many(
            &format!("SELECT {ROUND_COLS} FROM consensus_rounds WHERE {MANUAL} ORDER BY number"),
            [project_id],
            round_row,
        )
    }

    /// The last `limit` of [`Ledger::consensus_rounds`]: the active one first, whatever its number, then the
    /// highest number first.
    pub fn consensus_rounds_recent(&self, project_id: i64, limit: usize) -> Result<Vec<ConsensusRound>, LedgerError> {
        self.many(
            &format!(
                "SELECT {ROUND_COLS} FROM consensus_rounds WHERE {MANUAL}
                 ORDER BY (state = 'active') DESC, number DESC LIMIT ?2"
            ),
            params![project_id, i64::try_from(limit).unwrap_or(i64::MAX)],
            round_row,
        )
    }

    /// How many [`Ledger::consensus_rounds`] there are.
    pub fn consensus_rounds_count(&self, project_id: i64) -> Result<u32, LedgerError> {
        let count = format!("SELECT count(*) FROM consensus_rounds WHERE {MANUAL}");
        Ok(self.one(&count, [project_id], |row| Ok(Ok(row.get(0)?)))?.unwrap_or_default())
    }

    /// Those of [`Ledger::consensus_rounds`] `reader` may read that `query` finds, below the number
    /// `before`, as [`cf_proto::BoardCall::ConsensusSearch`] says; with them how many match in all, and whether
    /// more match below these.
    ///
    /// No more is told of a round, by what is found or by a count, than its reader is shown of it: a
    /// position that is still sealed is found by its writer and the person alone.
    pub fn consensus_rounds_search(
        &self,
        project_id: i64,
        reader: ConsensusReader,
        query: Option<&str>,
        before: Option<u32>,
        limit: Option<u32>,
    ) -> Result<(Vec<ConsensusRoundSummary>, u32, bool), LedgerError> {
        let all = || "TRUE".to_owned();
        let (reads_round, reads_part, reads_entry) = match reader {
            ConsensusReader::Person => (all(), all(), all()),
            ConsensusReader::Coordinator => {
                (all(), all(), "(r.opened_at_ms IS NOT NULL OR e.kind = 'clarification')".to_owned())
            }
            ConsensusReader::Participant(id) => (
                format!("r.id IN (SELECT round_id FROM consensus_participants WHERE member_id = {id})"),
                format!("(r.opened_at_ms IS NOT NULL OR p.member_id = {id})"),
                format!("(r.opened_at_ms IS NOT NULL OR e.member_id = {id})"),
            ),
        };

        let query = query.unwrap_or_default().trim();
        let number: Option<u32> = query.strip_prefix('#').unwrap_or(query).parse().ok();
        let mut args: Vec<Value> = vec![project_id.into(), number.into()];
        let mut has_every_word = all();
        for word in query.split_whitespace().take(SEARCH_WORDS_MOST) {
            args.push(word.to_lowercase().into());
            let in_text = |text: &str| format!("cf_contains({text}, ?{})", args.len());
            let in_round = ["r.title", "r.question", "r.context", "r.synthesis"].map(in_text).join(" OR ");
            has_every_word.push_str(&format!(
                " AND ({in_round} OR EXISTS (SELECT 1 FROM consensus_entries e
                                             WHERE e.round_id = r.id AND {reads_entry} AND {}))",
                in_text("e.body")
            ));
        }
        let found =
            format!("consensus_rounds r WHERE {MANUAL} AND {reads_round} AND (r.number = ?2 OR ({has_every_word}))");
        let count = format!("SELECT count(*) FROM {found}");
        let total: u32 = self.one(&count, params_from_iter(&args), |row| Ok(Ok(row.get(0)?)))?.unwrap_or_default();

        let limit = limit.unwrap_or(CONSENSUS_SEARCH_DEFAULT_LIMIT).clamp(1, CONSENSUS_SEARCH_MAX_LIMIT);
        args.extend([before.into(), (limit + 1).into()]);
        let (below, most) = (args.len() - 1, args.len());
        let asked = format!(
            "SELECT count(*) FROM consensus_participants p
             WHERE p.round_id = r.id AND p.role = 'targeted' AND {reads_part}"
        );
        // A page of one would be the round of that number alone, and the page below it leave out those above.
        let leads = if before.is_none() && limit > 1 { "(r.number IS ?2) DESC," } else { "" };
        let mut rounds = self.many(
            &format!(
                "SELECT r.number, r.title, r.state, r.version, ({asked}), ({asked} AND p.status = 'answered'),
                     r.synthesis IS NOT NULL, r.created_at_ms, r.updated_at_ms
                 FROM {found} AND (?{below} IS NULL OR r.number < ?{below})
                 ORDER BY {leads} r.number DESC LIMIT ?{most}"
            ),
            params_from_iter(&args),
            summary_row,
        )?;
        let has_more = rounds.len() > limit as usize;
        rounds.truncate(limit as usize);
        Ok((rounds, total, has_more))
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
