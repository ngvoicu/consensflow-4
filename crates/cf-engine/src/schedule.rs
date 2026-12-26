//! When a routine runs: at fixed times on chosen weekdays, by the clock of one time zone. Time rules
//! alone, with no store and no clock of their own.

use cf_proto::{RoutineSchedule, RoutineWeekday};
use jiff::civil::{Time, Weekday};
use jiff::tz::TimeZone;
use jiff::Timestamp;

/// How many of the next times a schedule is shown with.
const PREVIEWED: usize = 3;

/// A [`RoutineSchedule`] that was checked: it has a day, a time and a time zone that is known.
#[derive(Debug, Clone, PartialEq)]
pub struct Schedule {
    /// In the order of the week, each once.
    days: Vec<RoutineWeekday>,
    /// In the order of the day, each once.
    times: Vec<Time>,
    timezone: String,
    zone: TimeZone,
}

impl Schedule {
    /// `asked`, checked, or what is wrong with it.
    pub fn of(asked: &RoutineSchedule) -> Result<Self, String> {
        let mut days = asked.days.clone();
        days.sort_unstable();
        days.dedup();
        if days.is_empty() {
            return Err("a routine runs on at least one day of the week".to_owned());
        }
        let mut times = asked.times.iter().map(|time| time_of(time)).collect::<Result<Vec<_>, _>>()?;
        times.sort_unstable();
        times.dedup();
        if times.is_empty() {
            return Err("a routine runs at one time of the day at least".to_owned());
        }
        // A zone that is found and has no name, such as `Etc/Unknown`, is none to run by.
        let zone = TimeZone::get(asked.timezone.trim()).ok();
        let Some((zone, timezone)) = zone.and_then(|zone| zone.iana_name().map(str::to_owned).map(|name| (zone, name)))
        else {
            return Err(format!("no time zone is named {:?}: name one as Europe/Bucharest is", asked.timezone));
        };
        Ok(Self { days, times, timezone, zone })
    }

    /// The schedule as it is kept and shown: in order, each day and time once, the zone by its name.
    pub fn settings(&self) -> RoutineSchedule {
        RoutineSchedule {
            days: self.days.clone(),
            times: self.times.iter().map(|time| format!("{:02}:{:02}", time.hour(), time.minute())).collect(),
            timezone: self.timezone.clone(),
        }
    }

    /// The first time it runs after `after_ms`. As clocks go forward, a time that is skipped runs as
    /// much later as they went; as they go back, one that comes twice runs the first time alone.
    pub(crate) fn next_slot_after(&self, after_ms: u64) -> Option<u64> {
        let after = Timestamp::from_millisecond(i64::try_from(after_ms).ok()?).ok()?;
        let mut day = self.zone.to_datetime(after).date();
        // A week on, the same weekday comes round once more.
        for _ in 0..=7 {
            if self.days.contains(&weekday(day.weekday())) {
                // The first of the day is not always the first listed: one that is skipped moves past others.
                let first = self
                    .times
                    .iter()
                    .filter_map(|time| self.zone.to_timestamp(day.to_datetime(*time)).ok())
                    .filter(|at| *at > after)
                    .min();
                if let Some(first) = first {
                    return u64::try_from(first.as_millisecond()).ok();
                }
            }
            day = day.tomorrow().ok()?;
        }
        None
    }

    /// The next three times it runs after `after_ms`.
    pub(crate) fn preview_next_3(&self, after_ms: u64) -> Vec<u64> {
        std::iter::successors(self.next_slot_after(after_ms), |slot| self.next_slot_after(*slot))
            .take(PREVIEWED)
            .collect()
    }

    /// The last time it was to run up to `now_ms`, of those from `slot_ms` on, and how many there were
    /// before that one.
    pub(crate) fn last_passed(&self, slot_ms: u64, now_ms: u64) -> (u64, usize) {
        let passed = std::iter::successors(Some(slot_ms), |slot| self.next_slot_after(*slot));
        passed.take_while(|slot| *slot <= now_ms).zip(0..).last().unwrap_or((slot_ms, 0))
    }
}

/// "HH:MM", two digits each.
fn time_of(text: &str) -> Result<Time, String> {
    let two = |digits: &str| -> Option<i8> {
        (digits.len() == 2 && digits.bytes().all(|byte| byte.is_ascii_digit())).then(|| digits.parse().ok())?
    };
    text.split_once(':')
        .and_then(|(hour, minute)| Time::new(two(hour)?, two(minute)?, 0, 0).ok())
        .ok_or_else(|| format!("{text:?} is no time of the day: write it as 09:30 is, from 00:00 to 23:59"))
}

fn weekday(day: Weekday) -> RoutineWeekday {
    match day {
        Weekday::Monday => RoutineWeekday::Monday,
        Weekday::Tuesday => RoutineWeekday::Tuesday,
        Weekday::Wednesday => RoutineWeekday::Wednesday,
        Weekday::Thursday => RoutineWeekday::Thursday,
        Weekday::Friday => RoutineWeekday::Friday,
        Weekday::Saturday => RoutineWeekday::Saturday,
        Weekday::Sunday => RoutineWeekday::Sunday,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asked(days: &[RoutineWeekday], times: &[&str], timezone: &str) -> RoutineSchedule {
        RoutineSchedule {
            days: days.to_vec(),
            times: times.iter().map(|&time| time.to_owned()).collect(),
            timezone: timezone.to_owned(),
        }
    }

    fn daily(times: &[&str], timezone: &str) -> Schedule {
        Schedule::of(&asked(&RoutineWeekday::ALL, times, timezone)).unwrap()
    }

    fn ms(instant: &str) -> u64 {
        u64::try_from(instant.parse::<Timestamp>().unwrap().as_millisecond()).unwrap()
    }

    /// The times `schedule` runs from `from` up to `until`.
    fn between(schedule: &Schedule, from: &str, until: &str) -> Vec<String> {
        std::iter::successors(schedule.next_slot_after(ms(from)), |slot| schedule.next_slot_after(*slot))
            .take_while(|slot| *slot < ms(until))
            .map(|slot| Timestamp::from_millisecond(i64::try_from(slot).unwrap()).unwrap().to_string())
            .collect()
    }

    #[test]
    fn a_schedule_is_kept_in_order_with_each_day_and_time_once() {
        use RoutineWeekday::{Friday, Monday};

        let given = asked(&[Friday, Monday, Friday], &["17:05", "08:00", "17:05"], " europe/bucharest ");
        let kept = asked(&[Monday, Friday], &["08:00", "17:05"], "Europe/Bucharest");
        assert_eq!(Schedule::of(&given).unwrap().settings(), kept);
        assert_eq!(Schedule::of(&kept).unwrap().settings(), kept);
    }

    #[test]
    fn a_schedule_without_a_day_a_time_or_a_named_zone_is_refused() {
        let every = RoutineWeekday::ALL;
        let why = |days: &[RoutineWeekday], times: &[&str], zone: &str| {
            Schedule::of(&asked(days, times, zone)).expect_err("it was taken")
        };
        assert!(why(&[], &["09:00"], "UTC").contains("one day of the week"));
        assert!(why(&every, &[], "UTC").contains("one time of the day"));
        for time in ["9:00", "24:00", "09:60", "09.00", "0900", "", "09:00:00", "+9:00", " 09:00"] {
            assert!(why(&every, &["08:00", time], "UTC").contains("no time of the day"), "{time:?}");
        }
        // jiff finds the last one, and has no name for it.
        for zone in ["", "Europe/Atlantis", "EET-2", "Etc/Unknown"] {
            assert!(why(&every, &["09:00"], zone).contains("no time zone is named"), "{zone:?}");
        }
    }

    #[test]
    fn it_runs_next_on_a_chosen_day_by_the_clock_of_its_zone() {
        use RoutineWeekday::{Monday, Thursday};

        let schedule = Schedule::of(&asked(&[Monday, Thursday], &["09:00", "18:30"], "Europe/Bucharest")).unwrap();
        // 2026-12-24 is a Thursday; Bucharest is two hours ahead of UTC then.
        let next = schedule.preview_next_3(ms("2026-12-24T07:00:00Z"));
        assert_eq!(
            next,
            ["2026-12-24T16:30:00Z", "2026-12-28T07:00:00Z", "2026-12-28T16:30:00Z"].map(ms),
            "a time that is now is not next"
        );
        // One time a week comes round after the whole week.
        let weekly = Schedule::of(&asked(&[Thursday], &["09:00"], "Europe/Bucharest")).unwrap();
        assert_eq!(weekly.next_slot_after(ms("2026-12-24T07:00:00Z")), Some(ms("2026-12-31T07:00:00Z")));
        // The day is the zone's, not UTC's.
        let early = Schedule::of(&asked(&[Monday], &["00:30"], "Asia/Tokyo")).unwrap();
        assert_eq!(early.next_slot_after(ms("2026-12-24T07:00:00Z")), Some(ms("2026-12-27T15:30:00Z")));
    }

    /// Bucharest, 2027-03-28: 03:00 to 04:00 does not exist.
    #[test]
    fn a_time_skipped_as_clocks_go_forward_runs_once_and_later() {
        let (from, until) = ("2027-03-27T22:00:00Z", "2027-03-28T21:00:00Z");
        assert_eq!(between(&daily(&["03:30"], "Europe/Bucharest"), from, until), ["2027-03-28T01:30:00Z"]);
        // At 04:30 as the clocks then say, which is one run where it is set as well.
        assert_eq!(between(&daily(&["03:30", "04:30"], "Europe/Bucharest"), from, until), ["2027-03-28T01:30:00Z"]);
    }

    /// Bucharest, 2026-10-25: 03:00 to 04:00 comes twice.
    #[test]
    fn a_time_that_comes_twice_as_clocks_go_back_runs_the_first_time_alone() {
        let schedule = daily(&["03:30"], "Europe/Bucharest");
        assert_eq!(between(&schedule, "2026-10-24T21:00:00Z", "2026-10-25T22:00:00Z"), ["2026-10-25T00:30:00Z"]);
        // Nor again where the clock is asked between the two.
        assert_eq!(schedule.next_slot_after(ms("2026-10-25T01:00:00Z")), Some(ms("2026-10-26T01:30:00Z")));
    }

    /// New York, 2027-03-14: 02:30 moves to 03:30, past 03:15.
    #[test]
    fn a_time_moved_past_a_later_one_runs_after_it() {
        let schedule = daily(&["02:30", "03:15"], "America/New_York");
        assert_eq!(
            between(&schedule, "2027-03-14T05:00:00Z", "2027-03-15T04:00:00Z"),
            ["2027-03-14T07:15:00Z", "2027-03-14T07:30:00Z"]
        );
    }

    #[test]
    fn the_last_time_that_passed_is_found_with_those_before_it() {
        let schedule = daily(&["08:00", "20:00"], "UTC");
        let first = ms("2026-12-24T08:00:00Z");
        assert_eq!(schedule.last_passed(first, first), (first, 0));
        assert_eq!(schedule.last_passed(first, first + 1), (first, 0));
        assert_eq!(schedule.last_passed(first, ms("2026-12-25T21:00:00Z")), (ms("2026-12-25T20:00:00Z"), 3));
    }
}
