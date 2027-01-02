//! What the board writes for a routine: how its Counsels are to answer while nobody is there, and
//! what the user is brought of a run and of a draft.

use cf_proto::{ConsensusEntryKind, RoutineSchedule, RoutineSpec};

use super::consensus::SEND_STRAIGHT;
use super::ConsensusReplyText;

/// What a Counsel, or the Coordinator, answers where a run found nothing worth telling. Kept with the
/// run, and not brought to the user.
pub(crate) const NOTHING_TO_REPORT: &str = "Nothing to report";

/// What holds for every question of a routine's round.
pub(super) const UNATTENDED: &str = "- Nobody is at your terminal. Ask the user nothing, and use no question tool \
    and no plan mode.\n\
    - If a permission is refused or something you need is missing, go on without it and say so.";

/// How a Counsel is to answer what a routine asks.
pub(super) fn routine_instructions() -> String {
    format!(
        "How to answer:\n\
         {UNATTENDED}\n\
         - Send one reply with your whole report.\n\
         {SEND_STRAIGHT}\n\
         - Where your last report is given above, say what changed since.\n\
         - If nothing is worth telling the user, reply exactly: {NOTHING_TO_REPORT}"
    )
}

/// Whether `reply` says there is nothing to tell, and nothing beside it.
pub(crate) fn is_nothing_to_report(reply: &str) -> bool {
    let reply = reply.trim();
    reply.strip_suffix('.').unwrap_or(reply).trim_end().eq_ignore_ascii_case(NOTHING_TO_REPORT)
}

/// The Coordinator's synthesis of a run, as the user is brought it. `note`: what went otherwise.
pub(crate) fn routine_synthesis_body(name: &str, round: u32, synthesis: &str, note: Option<&str>) -> String {
    let all = format!("Every report: cf4 consensus show {round}");
    routine_message(name, round, "the synthesis", [note, Some(synthesis), Some(&all)].into_iter().flatten())
}

/// What the Counsels of a run reported, as the user is brought it: as they wrote it, in one message.
pub(crate) fn routine_reports_body(
    name: &str,
    round: u32,
    reports: &[ConsensusReplyText<'_>],
    note: Option<&str>,
) -> String {
    let what = match reports.len() {
        0 => "nobody replied",
        1 => "the report",
        _ => "the reports",
    };
    let said: Vec<String> = reports
        .iter()
        .map(|report| {
            let kind = match report.kind {
                ConsensusEntryKind::Position => String::new(),
                kind => format!(" ({})", kind.word()),
            };
            format!("@{}{kind}:\n{}", report.member, report.body.trim())
        })
        .collect();
    routine_message(name, round, what, note.into_iter().chain(said.iter().map(String::as_str)))
}

/// When a routine runs, in a line: "Mon, Thu 09:00, 17:30 (Europe/Bucharest)", or "On demand".
pub fn routine_times(schedule: &RoutineSchedule) -> String {
    if schedule.is_on_demand() {
        return "On demand".to_owned();
    }
    let days: Vec<&str> = schedule.days.iter().map(|day| day.short()).collect();
    format!("{} {} ({})", days.join(", "), schedule.times.join(", "), schedule.timezone)
}

/// Whom a routine asks: "@c1, @c2".
pub fn routine_members(members: &[String]) -> String {
    members.iter().map(|name| format!("@{name}")).collect::<Vec<_>>().join(", ")
}

/// A routine the Counsel `author` drafted, as the user is brought it. Its first line keeps one form for a
/// routine with a schedule and one for a routine on demand, by which the app can tell a draft and its
/// routine.
pub(crate) fn routine_draft_body(id: i64, author: &str, routine: &RoutineSpec) -> String {
    let together = if routine.coordinated { ", coordinated by the Consensus Coordinator" } else { "" };
    let (stands, by_hand) = if routine.schedule.is_on_demand() {
        ("on demand, runs only when you press Run now", " (runs only when you press Run now)")
    } else {
        ("off until you turn it on", "")
    };
    format!(
        "Routine draft \"{}\" (#{id}) from @{author}: {stands}.\n\n\
         - Runs: {}{by_hand}\n\
         - Asks: {}{together}\n\
         - Waits for replies: up to {} minutes\n\n\
         Prompt:\n{}",
        routine.name,
        routine_times(&routine.schedule),
        routine_members(&routine.members),
        routine.timeout_minutes,
        routine.prompt
    )
}

/// Its first line names the routine and the round, by which the app opens the whole of it.
fn routine_message<'a>(name: &str, round: u32, what: &str, parts: impl Iterator<Item = &'a str>) -> String {
    let mut body = format!("Routine \"{name}\", round {round}: {what}");
    for part in parts {
        body.push_str("\n\n");
        body.push_str(part.trim());
    }
    body
}

#[cfg(test)]
mod tests {
    use cf_proto::RoutineWeekday;

    use super::*;

    #[test]
    fn a_draft_is_told_whole_with_what_it_is_in_the_first_line() {
        let mut routine = RoutineSpec {
            name: "Morning".to_owned(),
            prompt: "What changed?\n\nName the files.".to_owned(),
            members: vec!["c1".to_owned(), "c2".to_owned()],
            coordinated: true,
            schedule: RoutineSchedule {
                days: vec![RoutineWeekday::Monday, RoutineWeekday::Thursday],
                times: vec!["09:00".to_owned(), "17:30".to_owned()],
                timezone: "Europe/Bucharest".to_owned(),
            },
            timeout_minutes: 45,
            enabled: false,
        };
        assert_eq!(
            routine_draft_body(4, "lead", &routine),
            "Routine draft \"Morning\" (#4) from @lead: off until you turn it on.\n\n\
             - Runs: Mon, Thu 09:00, 17:30 (Europe/Bucharest)\n\
             - Asks: @c1, @c2, coordinated by the Consensus Coordinator\n\
             - Waits for replies: up to 45 minutes\n\n\
             Prompt:\nWhat changed?\n\nName the files."
        );
        routine.coordinated = false;
        assert!(routine_draft_body(4, "c1", &routine).contains("\n- Asks: @c1, @c2\n"));
        routine.schedule = RoutineSchedule::on_demand();
        assert_eq!(
            routine_draft_body(4, "c1", &routine),
            "Routine draft \"Morning\" (#4) from @c1: on demand, runs only when you press Run now.\n\n\
             - Runs: On demand (runs only when you press Run now)\n\
             - Asks: @c1, @c2\n\
             - Waits for replies: up to 45 minutes\n\n\
             Prompt:\nWhat changed?\n\nName the files."
        );
    }

    #[test]
    fn nothing_to_report_is_told_with_or_without_a_full_stop_and_alone() {
        for reply in ["Nothing to report", "Nothing to report.", " nothing to report \n", "NOTHING TO REPORT ."] {
            assert!(is_nothing_to_report(reply), "{reply:?}");
        }
        for reply in
            ["", "Nothing", "Nothing to report, but look at the logs.", "Nothing to report..", "1. Nothing to report"]
        {
            assert!(!is_nothing_to_report(reply), "{reply:?}");
        }
    }

    #[test]
    fn the_user_is_brought_every_report_in_one_message() {
        let report = |member, kind, body| ConsensusReplyText { member, kind, version: 1, body };
        let position = report("c1", ConsensusEntryKind::Position, "All fine.\n");
        let checked = report("c2", ConsensusEntryKind::Verification, "It is so.");
        let note = Some("No reply from @c3: it did not reply in time.");
        assert_eq!(
            routine_reports_body("Morning", 7, &[position, checked], note),
            "Routine \"Morning\", round 7: the reports\n\nNo reply from @c3: it did not reply in time.\n\n\
             @c1:\nAll fine.\n\n@c2 (verification):\nIt is so."
        );
        assert_eq!(routine_reports_body("Morning", 7, &[], None), "Routine \"Morning\", round 7: nobody replied");
        assert_eq!(
            routine_synthesis_body("Morning", 7, "Merge it.", None),
            "Routine \"Morning\", round 7: the synthesis\n\nMerge it.\n\nEvery report: cf4 consensus show 7"
        );
    }
}
