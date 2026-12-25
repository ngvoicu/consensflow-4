//! Project Routines and their runs (layouts 51 and 52). When one runs, whom it asks and what comes of it are
//! `cf-engine`'s to say: it reads a row, changes it and writes it back inside one
//! [`Ledger::atomic`].

use std::collections::HashMap;

use cf_proto::{RoutineRunState, RoutineSchedule, RoutineWeekday};
use rusqlite::{params, Row};

use crate::schema::{from_ms, known, list, list_text, ms, Raw};
use crate::{Ledger, LedgerError};

/// What the person sets of a routine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineSettings {
    pub name: String,
    pub prompt: String,
    /// Whom it asks, by member id, the earliest added to the team first.
    pub members: Vec<i64>,
    /// Whether the Consensus Coordinator brings the reports back as one.
    pub coordinated: bool,
    pub schedule: RoutineSchedule,
    pub timeout_minutes: u32,
    pub enabled: bool,
}

/// One routine of `project_routines`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Routine {
    pub id: i64,
    pub project_id: i64,
    pub settings: RoutineSettings,
    /// Why the board turned it off; none while it is on, or where the person turned it off.
    pub paused_reason: Option<String>,
    /// The time it runs at next; none while it is off.
    pub next_run_at_ms: Option<u64>,
}

/// One run of `project_routine_runs`, with what its round holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineRun {
    pub id: i64,
    pub routine_id: i64,
    /// The time it was set for; none for one started by hand.
    pub slot_at_ms: Option<u64>,
    pub state: RoutineRunState,
    /// Whether the routine was coordinated as it ran.
    pub coordinated: bool,
    /// The round that asked it; none where nobody was asked.
    pub round_id: Option<i64>,
    /// When what it waits for now is waited for no longer.
    pub deadline_at_ms: Option<u64>,
    pub note: Option<String>,
    pub started_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    /// The number of its round.
    pub round: Option<u32>,
    /// How many were asked, and how many of them replied before it ended.
    pub asked: u32,
    pub answered: u32,
}

/// A run as it is first written down: under way where it has a round, else over as it began.
#[derive(Debug, Clone)]
pub struct NewRoutineRun<'a> {
    pub routine_id: i64,
    pub slot_at_ms: Option<u64>,
    pub state: RoutineRunState,
    pub coordinated: bool,
    pub round_id: Option<i64>,
    pub deadline_at_ms: Option<u64>,
    pub note: Option<&'a str>,
}

const ROUTINE_COLS: &str =
    "id, project_id, name, prompt, coordinated, weekdays, times, timezone, timeout_min, enabled, \
     paused_reason, next_run_at_ms, \
     (SELECT json_group_array(member_id ORDER BY member_id) FROM project_routine_members WHERE routine_id = id)";

const RUN_COLS: &str =
    "id, routine_id, slot_at_ms, state, coordinated, round_id, deadline_at_ms, note, started_at_ms, \
     ended_at_ms, \
     (SELECT number FROM consensus_rounds round WHERE round.id = round_id), \
     (SELECT count(*) FROM consensus_participants part WHERE part.round_id = run.round_id), \
     (SELECT count(DISTINCT member_id) FROM consensus_entries entry
      WHERE entry.round_id = run.round_id AND entry.created_at_ms <= COALESCE(ended_at_ms, entry.created_at_ms))";

/// Finds the last of a routine's runs: the one under way, which has no end, else the one that ended
/// last. Not the one written down last: a time that passes while the routine still runs is written down
/// as missed before that run ends.
const LAST_RUN: &str = "ORDER BY ended_at_ms DESC NULLS FIRST, id DESC LIMIT 1";

/// The days a stored `weekdays` holds, and back: bit 0 is Monday.
fn days_of(bits: u32) -> Vec<RoutineWeekday> {
    RoutineWeekday::ALL.into_iter().filter(|day| bits & bit_of(*day) != 0).collect()
}

fn bits_of(days: &[RoutineWeekday]) -> u32 {
    days.iter().fold(0, |bits, day| bits | bit_of(*day))
}

fn bit_of(day: RoutineWeekday) -> u32 {
    1 << day as u32
}

fn routine_row(row: &Row<'_>) -> Raw<Routine> {
    let (times, members): (String, String) = (row.get(6)?, row.get(12)?);
    let (times, members) = match (list(&times), serde_json::from_str(&members)) {
        (Ok(times), Ok(members)) => (times, members),
        (Err(why), _) => return Ok(Err(why)),
        (_, Err(why)) => return Ok(Err(LedgerError::Unknown(format!("members of a routine {members:?}: {why}")))),
    };
    Ok(Ok(Routine {
        id: row.get(0)?,
        project_id: row.get(1)?,
        settings: RoutineSettings {
            name: row.get(2)?,
            prompt: row.get(3)?,
            members,
            coordinated: row.get(4)?,
            schedule: RoutineSchedule { days: days_of(row.get(5)?), times, timezone: row.get(7)? },
            timeout_minutes: row.get(8)?,
            enabled: row.get(9)?,
        },
        paused_reason: row.get(10)?,
        next_run_at_ms: row.get::<_, Option<i64>>(11)?.map(from_ms),
    }))
}

fn run_row(row: &Row<'_>) -> Raw<RoutineRun> {
    Ok(Ok(RoutineRun {
        id: row.get(0)?,
        routine_id: row.get(1)?,
        slot_at_ms: row.get::<_, Option<i64>>(2)?.map(from_ms),
        state: known!(RoutineRunState, row.get(3)?),
        coordinated: row.get(4)?,
        round_id: row.get(5)?,
        deadline_at_ms: row.get::<_, Option<i64>>(6)?.map(from_ms),
        note: row.get(7)?,
        started_at_ms: from_ms(row.get(8)?),
        ended_at_ms: row.get::<_, Option<i64>>(9)?.map(from_ms),
        round: row.get(10)?,
        asked: row.get(11)?,
        answered: row.get(12)?,
    }))
}

impl Ledger {
    pub fn routine_add(
        &self,
        project_id: i64,
        settings: &RoutineSettings,
        next_run_at_ms: Option<u64>,
        now_ms: u64,
    ) -> Result<Routine, LedgerError> {
        self.atomic(|| {
            self.exec(
                "INSERT INTO project_routines
                     (project_id, name, prompt, coordinated, weekdays, times, timezone, timeout_min, enabled,
                      next_run_at_ms, created_at_ms, updated_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?11)",
                params![
                    project_id,
                    settings.name,
                    settings.prompt,
                    settings.coordinated,
                    bits_of(&settings.schedule.days),
                    list_text(&settings.schedule.times),
                    settings.schedule.timezone,
                    settings.timeout_minutes,
                    settings.enabled,
                    next_run_at_ms.map(ms),
                    ms(now_ms),
                ],
            )?;
            let id = self.conn().last_insert_rowid();
            self.routine_members_set(id, &settings.members)?;
            self.routine(id)?.ok_or_else(|| LedgerError::Unknown(format!("routine {id}, just written")))
        })
    }

    /// Copies the routines of one project into another, all of them off and with no runs, so that none runs
    /// twice. `members` holds the copy of each member by the id of its original: one with no copy is left
    /// out of whom a routine asks.
    pub fn routines_clone_project(
        &self,
        old_project_id: i64,
        new_project_id: i64,
        members: &HashMap<i64, i64>,
        now_ms: u64,
    ) -> Result<(), LedgerError> {
        self.atomic(|| {
            for Routine { settings, .. } in self.routines(old_project_id)? {
                let copy = RoutineSettings {
                    members: settings.members.iter().filter_map(|member| members.get(member).copied()).collect(),
                    enabled: false,
                    ..settings
                };
                self.routine_add(new_project_id, &copy, None, now_ms)?;
            }
            Ok(())
        })
    }

    /// Writes back all of a routine that may change.
    pub fn routine_update(&self, routine: &Routine, now_ms: u64) -> Result<(), LedgerError> {
        let settings = &routine.settings;
        self.atomic(|| {
            self.exec(
                "UPDATE project_routines SET name = ?2, prompt = ?3, coordinated = ?4, weekdays = ?5, times = ?6,
                     timezone = ?7, timeout_min = ?8, enabled = ?9, paused_reason = ?10, next_run_at_ms = ?11,
                     updated_at_ms = ?12
                 WHERE id = ?1",
                params![
                    routine.id,
                    settings.name,
                    settings.prompt,
                    settings.coordinated,
                    bits_of(&settings.schedule.days),
                    list_text(&settings.schedule.times),
                    settings.schedule.timezone,
                    settings.timeout_minutes,
                    settings.enabled,
                    routine.paused_reason,
                    routine.next_run_at_ms.map(ms),
                    ms(now_ms),
                ],
            )?;
            self.exec("DELETE FROM project_routine_members WHERE routine_id = ?1", [routine.id])?;
            self.routine_members_set(routine.id, &settings.members)
        })
    }

    fn routine_members_set(&self, routine_id: i64, members: &[i64]) -> Result<(), LedgerError> {
        for member in members {
            self.exec(
                "INSERT INTO project_routine_members (routine_id, member_id) VALUES (?1, ?2)",
                [routine_id, *member],
            )?;
        }
        Ok(())
    }

    /// Deletes a routine with its runs. The rounds of its runs stay.
    pub fn routine_remove(&self, id: i64) -> Result<(), LedgerError> {
        self.exec("DELETE FROM project_routines WHERE id = ?1", [id])
    }

    pub fn routine(&self, id: i64) -> Result<Option<Routine>, LedgerError> {
        self.one(&format!("SELECT {ROUTINE_COLS} FROM project_routines WHERE id = ?1"), [id], routine_row)
    }

    /// The routines of a project, the first written down first.
    pub fn routines(&self, project_id: i64) -> Result<Vec<Routine>, LedgerError> {
        self.many(
            &format!("SELECT {ROUTINE_COLS} FROM project_routines WHERE project_id = ?1 ORDER BY id"),
            [project_id],
            routine_row,
        )
    }

    /// Every routine that is to run by itself, the next first: those that are on, of projects neither
    /// closed nor archived.
    pub fn routines_scheduled(&self) -> Result<Vec<Routine>, LedgerError> {
        self.many(
            &format!(
                "SELECT {ROUTINE_COLS} FROM project_routines
                 WHERE enabled = 1 AND next_run_at_ms IS NOT NULL
                     AND project_id IN (SELECT id FROM projects WHERE closed_at_ms IS NULL AND archived_at_ms IS NULL)
                 ORDER BY next_run_at_ms, id"
            ),
            [],
            routine_row,
        )
    }

    /// How many routines of a project ask for a look: those the board turned off, and those whose last
    /// run brought no reply or was skipped.
    pub fn routines_attention(&self, project_id: i64) -> Result<u32, LedgerError> {
        let count = format!(
            "SELECT count(*) FROM project_routines routine WHERE project_id = ?1 AND (paused_reason IS NOT NULL
                 OR (SELECT state FROM project_routine_runs WHERE routine_id = routine.id {LAST_RUN})
                     IN ('no_reply', 'skipped'))"
        );
        Ok(self.one(&count, [project_id], |row| Ok(Ok(row.get(0)?)))?.unwrap_or_default())
    }

    /// Writes a run down. A time a routine was set for has one run: a second one of it fails.
    pub fn routine_run_add(&self, run: &NewRoutineRun<'_>, now_ms: u64) -> Result<RoutineRun, LedgerError> {
        let id = {
            let conn = self.conn();
            conn.prepare_cached(
                "INSERT INTO project_routine_runs
                     (routine_id, slot_at_ms, state, coordinated, round_id, deadline_at_ms, note, started_at_ms, ended_at_ms)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            )?
            .execute(params![
                run.routine_id,
                run.slot_at_ms.map(ms),
                run.state.word(),
                run.coordinated,
                run.round_id,
                run.deadline_at_ms.map(ms),
                run.note,
                ms(now_ms),
                (run.state != RoutineRunState::Running).then_some(ms(now_ms)),
            ])?;
            conn.last_insert_rowid()
        };
        self.run_where("id = ?1", id)?.ok_or_else(|| LedgerError::Unknown(format!("routine run {id}, just written")))
    }

    /// Whether a routine already has a run for the time `slot_at_ms`, whatever came of it.
    pub fn routine_ran_at(&self, routine_id: i64, slot_at_ms: u64) -> Result<bool, LedgerError> {
        let ran = "SELECT 1 FROM project_routine_runs WHERE routine_id = ?1 AND slot_at_ms = ?2";
        Ok(self.one(ran, params![routine_id, ms(slot_at_ms)], |_| Ok(Ok(())))?.is_some())
    }

    /// Writes back all of a run that may change.
    pub fn routine_run_update(&self, run: &RoutineRun) -> Result<(), LedgerError> {
        self.exec(
            "UPDATE project_routine_runs SET state = ?2, deadline_at_ms = ?3, note = ?4, ended_at_ms = ?5 WHERE id = ?1",
            params![run.id, run.state.word(), run.deadline_at_ms.map(ms), run.note, run.ended_at_ms.map(ms)],
        )
    }

    /// The run `round_id` asks for; none where its routine was deleted since.
    pub fn routine_run_of_round(&self, round_id: i64) -> Result<Option<RoutineRun>, LedgerError> {
        self.run_where("round_id = ?1", round_id)
    }

    /// The run of a routine under way, else the one that ended last; none where it never ran.
    pub fn routine_last_run(&self, routine_id: i64) -> Result<Option<RoutineRun>, LedgerError> {
        self.run_where(&format!("routine_id = ?1 {LAST_RUN}"), routine_id)
    }

    fn run_where(&self, one: &str, id: i64) -> Result<Option<RoutineRun>, LedgerError> {
        self.one(&format!("SELECT {RUN_COLS} FROM project_routine_runs run WHERE {one}"), [id], run_row)
    }

    /// The runs under way in every project, the first started first.
    pub fn routine_runs_open(&self) -> Result<Vec<RoutineRun>, LedgerError> {
        self.many(
            &format!("SELECT {RUN_COLS} FROM project_routine_runs run WHERE state = 'running' ORDER BY id"),
            [],
            run_row,
        )
    }

    /// The last `limit` runs of a routine before the run `before`, the last first.
    pub fn routine_runs(
        &self,
        routine_id: i64,
        before: Option<i64>,
        limit: u32,
    ) -> Result<Vec<RoutineRun>, LedgerError> {
        self.many(
            &format!(
                "SELECT {RUN_COLS} FROM project_routine_runs run
                 WHERE routine_id = ?1 AND (?2 IS NULL OR id < ?2) ORDER BY id DESC LIMIT ?3"
            ),
            params![routine_id, before, limit],
            run_row,
        )
    }
}
