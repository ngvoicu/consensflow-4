//! Project Routines on the wire: a prompt one to twelve Counsels are sent by themselves, on chosen
//! weekdays at fixed times, or on demand alone, whose reports go to the person's Inbox or through the
//! project's Consensus Coordinator first.
//!
//! Routines are the person's: a Counsel may list them and draft one, which stays off until the person
//! turns it on. Every run that asks someone is a consensus round of its own
//! ([`crate::ConsensusRoundView`]), read by its number and kept out of the Coordinator's rounds.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// The least and the most minutes a routine may wait for its replies.
pub const ROUTINE_TIMEOUT_MIN_MINUTES: u32 = 5;
pub const ROUTINE_TIMEOUT_MAX_MINUTES: u32 = 240;
/// The minutes a routine waits where its draft does not say.
pub const ROUTINE_TIMEOUT_DEFAULT_MINUTES: u32 = 45;
/// The runs one page of a routine's history holds: where it does not say how many, and at most.
pub const ROUTINE_RUNS_DEFAULT_LIMIT: u32 = 20;
pub const ROUTINE_RUNS_MAX_LIMIT: u32 = 50;

/// A day a routine runs on, in its own time zone.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RoutineWeekday {
    Monday,
    Tuesday,
    Wednesday,
    Thursday,
    Friday,
    Saturday,
    Sunday,
}

impl RoutineWeekday {
    pub const ALL: [Self; 7] =
        [Self::Monday, Self::Tuesday, Self::Wednesday, Self::Thursday, Self::Friday, Self::Saturday, Self::Sunday];

    /// The day in three letters, as it is shown and as a command takes it.
    pub const fn short(self) -> &'static str {
        match self {
            Self::Monday => "Mon",
            Self::Tuesday => "Tue",
            Self::Wednesday => "Wed",
            Self::Thursday => "Thu",
            Self::Friday => "Fri",
            Self::Saturday => "Sat",
            Self::Sunday => "Sun",
        }
    }

    pub fn from_short(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|day| day.short().eq_ignore_ascii_case(word))
    }
}

/// Where a run of a routine stands, or how it ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RoutineRunState {
    /// Replies, or the Coordinator's synthesis, are awaited.
    Running,
    /// Everyone asked replied.
    Done,
    /// Only some of those asked replied in time.
    Partial,
    /// Nobody replied in time.
    NoReply,
    /// Its time passed while nothing could start it.
    Missed,
    /// Too few of its Counsels could be asked: at a usage limit, blocked or resting.
    Skipped,
    /// Ended before its replies were in.
    Cancelled,
}

impl RoutineRunState {
    pub const ALL: [Self; 7] =
        [Self::Running, Self::Done, Self::Partial, Self::NoReply, Self::Missed, Self::Skipped, Self::Cancelled];

    /// The word it is written with, on the wire and in the store.
    pub const fn word(self) -> &'static str {
        match self {
            Self::Running => "running",
            Self::Done => "done",
            Self::Partial => "partial",
            Self::NoReply => "no_reply",
            Self::Missed => "missed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn from_word(word: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|state| state.word() == word)
    }
}

/// When a routine runs: at each of `times` on each of `days`, by the clock of `timezone`. With all
/// three empty it is on demand: only the person runs it, and it is never on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoutineSchedule {
    pub days: Vec<RoutineWeekday>,
    /// "HH:MM", from "00:00" to "23:59".
    pub times: Vec<String>,
    /// An IANA name, such as "Europe/Bucharest".
    pub timezone: String,
}

impl RoutineSchedule {
    /// No schedule: the person alone runs the routine.
    pub fn on_demand() -> Self {
        Self { days: Vec::new(), times: Vec::new(), timezone: String::new() }
    }

    pub fn is_on_demand(&self) -> bool {
        self.days.is_empty() && self.times.is_empty() && self.timezone.trim().is_empty()
    }
}

/// A routine as the person writes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoutineSpec {
    pub name: String,
    pub prompt: String,
    /// The Counsels asked, by name: one to twelve.
    pub members: Vec<String>,
    /// The Consensus Coordinator brings their reports back as one. Takes at least two Counsels.
    pub coordinated: bool,
    pub schedule: RoutineSchedule,
    /// How long a run waits for replies: 5 to 240.
    pub timeout_minutes: u32,
    /// Whether it runs by itself. One that does not can still be run by hand.
    pub enabled: bool,
}

/// A routine with where it stands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoutineView {
    #[ts(type = "number")]
    pub id: i64,
    pub routine: RoutineSpec,
    /// Why the board turned it off, or what would keep it from running now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub problem: Option<String>,
    /// The board turned it off by itself (`problem` says why). Saving it or turning it on again
    /// takes this away.
    pub auto_paused: bool,
    /// None while it is off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub next_run_at_ms: Option<u64>,
    pub running: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub last_run: Option<RoutineRunView>,
}

/// One run of a routine.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoutineRunView {
    #[ts(type = "number")]
    pub id: i64,
    /// The time it was set for; none for one started by hand.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub slot_at_ms: Option<u64>,
    #[ts(type = "number")]
    pub started_at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, type = "number")]
    pub ended_at_ms: Option<u64>,
    pub state: RoutineRunState,
    /// The number of the round that holds its question and reports; none where nobody was asked.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub round: Option<u32>,
    /// How many Counsels were asked, and how many of them reported.
    pub asked: u32,
    pub answered: u32,
    /// What is to be said of how it went.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A schedule is on demand with nothing in it, and not with a part of it left out.
    #[test]
    fn a_schedule_is_on_demand_where_all_of_it_is_empty() {
        let empty = RoutineSchedule::on_demand();
        assert!(empty.is_on_demand());
        assert_eq!(serde_json::to_value(&empty).unwrap(), serde_json::json!({"days": [], "times": [], "timezone": ""}));
        assert!(RoutineSchedule { timezone: " ".to_owned(), ..empty.clone() }.is_on_demand());
        for part in [
            RoutineSchedule { days: vec![RoutineWeekday::Monday], ..empty.clone() },
            RoutineSchedule { times: vec!["09:00".to_owned()], ..empty.clone() },
            RoutineSchedule { timezone: "UTC".to_owned(), ..empty },
        ] {
            assert!(!part.is_on_demand(), "{part:?}");
        }
    }

    /// The stored word of a state is the one on the wire.
    #[test]
    fn a_run_state_has_one_word() {
        for state in RoutineRunState::ALL {
            assert_eq!(serde_json::to_value(state).unwrap(), serde_json::json!(state.word()));
            assert_eq!(RoutineRunState::from_word(state.word()), Some(state));
        }
        assert_eq!(RoutineRunState::from_word("paused"), None);
    }
}
