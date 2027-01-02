//! A routine's runs, each a round of its own beside the Coordinator's.

use std::collections::{HashMap, HashSet};

use cf_proto::{RoutineRunState as Ran, RoutineRunView, RoutineSchedule, RoutineSpec, RoutineView, RoutineWeekday};

use super::*;

const MINUTE: u64 = 60_000;
const HOUR: u64 = 60 * MINUTE;
/// The first time a routine of these tests runs: 08:00 of the day the clock begins on.
const EIGHT: u64 = 8 * HOUR;
const DAY: u64 = 24 * HOUR;

/// Every day at 08:00, waiting 45 minutes.
fn asks(name: &str, members: &[&str], coordinated: bool) -> RoutineSpec {
    RoutineSpec {
        name: name.to_owned(),
        prompt: format!("What of {name}?"),
        members: members.iter().map(|&name| name.to_owned()).collect(),
        coordinated,
        schedule: RoutineSchedule {
            days: RoutineWeekday::ALL.to_vec(),
            times: vec!["08:00".to_owned()],
            timezone: "UTC".to_owned(),
        },
        timeout_minutes: 45,
        enabled: true,
    }
}

impl Group {
    fn saves(&self, routine: &RoutineSpec) -> Result<RoutineView, BoardError> {
        self.board.routine_save(&YOU, &self.project, None, routine)
    }

    /// A routine is written down, and its first time comes.
    fn runs(&self, members: &[&str], coordinated: bool) -> i64 {
        let id = self.saves(&asks("Morning", members, coordinated)).unwrap().id;
        self.comes_to(EIGHT);
        let tick = self.ticks();
        assert_eq!(tick.asked, self.ids(members));
        assert_eq!(tick.projects, HashSet::from([self.project.id]));
        id
    }

    fn comes_to(&self, at_ms: u64) {
        self.clock.advance(at_ms - self.clock.now_ms());
    }

    fn ticks(&self) -> crate::RoutineTick {
        self.board.routines_tick(&HashMap::new()).unwrap()
    }

    fn routine(&self, id: i64) -> RoutineView {
        self.board.routine_list(&YOU, &self.project).unwrap().into_iter().find(|one| one.id == id).unwrap()
    }

    fn last_run(&self, id: i64) -> RoutineRunView {
        self.routine(id).last_run.expect("it ran")
    }

    fn runs_now(&self, id: i64) -> Result<RoutineView, BoardError> {
        self.board.routine_run_now(&YOU, &self.project, id)
    }

    fn closes_project(&mut self) {
        self.project = self.board.project_close(&YOU, &self.project).unwrap();
    }

    fn resumes_project(&mut self) {
        self.project = self.board.project_resume(&YOU, &self.project).unwrap();
    }

    /// What came to the person's Inbox since it was last read.
    fn brought(&self) -> Vec<String> {
        let read = self.board.inbox(&YOU, &self.project).unwrap();
        read.into_iter().map(|message| message.body).collect()
    }

    fn ids(&self, names: &[&str]) -> HashSet<i64> {
        names.iter().map(|name| self.id(name)).collect()
    }

    fn awaited(&self) -> HashSet<i64> {
        self.board.routines_awaited().unwrap()
    }

    fn stops(&self, name: &str) {
        self.board.ledger().member_set_stopped(self.id(name), true).unwrap();
    }

    fn blocked(&self, name: &str) {
        let evidence = cf_ledger::BlockEvidence {
            kind: cf_ledger::RefusalKind::Usage,
            heading: "At its limit",
            at_ms: self.clock.now_ms(),
            provider_reset_ms: None,
        };
        self.board.ledger().member_block_record(self.id(name), None, &evidence).unwrap();
    }
}

/// One Counsel alone, in a project with no Coordinator: its report comes to the Inbox, and the next
/// run goes on from it.
#[test]
fn one_counsels_report_comes_to_the_inbox_and_goes_with_the_next_run() {
    let group = Group::new(&[], &["c1", "c2"]);
    let id = group.runs(&["c1"], false);
    assert_eq!((group.waiting("c1"), group.waiting("c2"), group.waiting("lead")), (1, 0, 0));
    let running = group.routine(id);
    assert!(running.running && running.next_run_at_ms == Some(EIGHT + DAY), "{running:?}");
    assert_eq!(group.awaited(), HashSet::from([group.id("c1")]));
    assert_eq!(group.board.routines_next_at().unwrap(), Some(EIGHT + 45 * MINUTE));

    let asked = group.reads("c1");
    assert!(asked.starts_with("Routine round 1, version 1: your position is asked"), "{asked}");
    assert!(asked.contains("What of Morning?") && !asked.contains("last report, of"), "{asked}");
    let (shown, _) = group.replies("c1", None, "Two pull requests wait.").unwrap();
    assert_eq!((shown.state, shown.opened_at_ms), (State::Closed, None));
    assert_eq!(group.brought(), ["Routine \"Morning\", round 1: the report\n\n@c1:\nTwo pull requests wait."]);
    let ran = group.last_run(id);
    assert_eq!((ran.state, ran.round, ran.asked, ran.answered, ran.note), (Ran::Done, Some(1), 1, 1, None));
    assert_eq!((ran.slot_at_ms, ran.started_at_ms), (Some(EIGHT), EIGHT));
    assert!(group.awaited().is_empty() && group.waiting("lead") == 0);
    assert_eq!(group.board.routines_next_at().unwrap(), Some(EIGHT + DAY));

    group.comes_to(EIGHT + DAY);
    group.ticks();
    let again = group.reads("c1");
    assert!(again.contains("Your last report, of round 1, \"Morning\":\nTwo pull requests wait."), "{again}");
}

/// Counsels a routine asks with no Coordinator write apart, and stay apart: neither reads the
/// other's report, nor is it told of it with the next run.
#[test]
fn counsels_asked_without_the_coordinator_stay_apart_and_come_in_one_message() {
    let group = Group::new(&["c1", "c2"], &["c3"]);
    let id = group.runs(&["c1", "c2", "c3"], false);
    group.all_reply(&["c1", "c3"]);
    assert_eq!((group.brought().len(), group.last_run(id).answered), (0, 2));
    group.all_reply(&["c2"]);
    let brought = group.brought();
    let whole = "Routine \"Morning\", round 1: the reports\n\n@c1:\nc1's view\n\n@c2:\nc2's view\n\n@c3:\nc3's view";
    assert_eq!(brought, [whole]);
    assert_eq!(group.waiting("lead"), 0, "the Coordinator has no part in it");
    let shown = group.shows("c1", Some(1)).unwrap();
    assert_eq!((bodies(&shown), shown.participants.len()), (vec![("c1", "c1's view")], 1));

    group.comes_to(EIGHT + DAY);
    group.ticks();
    for name in ["c1", "c2", "c3"] {
        let asked = group.reads(name);
        for other in ["c1", "c2", "c3"] {
            assert_eq!(asked.contains(&format!("{other}'s view")), name == other, "{name}: {asked}");
        }
    }
}

/// Without the group, the Coordinator has the replies once all are in and closes with the synthesis,
/// which comes to the Inbox and goes with the next run to all who took part.
#[test]
fn the_coordinator_brings_the_reports_together() {
    let group = Group::new(&["c1"], &["c2", "c3"]);
    let id = group.runs(&["c1", "c2"], true);
    let round = group.shows("you", Some(1)).unwrap();
    assert_eq!(round.participants.len(), 2, "nobody observes a routine's round: {round:?}");
    not_allowed(group.shows("c3", Some(1)));
    let lead = group.who("lead");
    let closes = |synthesis| group.board.consensus_close(&lead, &group.project, None, synthesis);
    group.all_reply(&["c1"]);
    assert!(refusal(closes(Some("Too soon."))).contains("still awaited"));
    assert_eq!(group.awaited(), HashSet::from([group.id("c2")]));
    group.clock.advance(30 * MINUTE);
    group.all_reply(&["c2"]);

    assert_eq!(group.awaited(), HashSet::from([group.id("lead")]));
    assert_eq!(group.board.routines_next_at().unwrap(), Some(group.clock.now_ms() + 15 * MINUTE));
    let given = group.reads("lead");
    assert!(given.starts_with("Routine round 1, version 1: the replies"), "{given}");
    assert!(given.contains("c1's view") && given.contains("c2's view"), "{given}");
    assert!(refusal(closes(None)).contains("close it with your synthesis"));
    assert!(refusal(closes(Some("  "))).contains("close it with your synthesis"));
    assert!(group.brought().is_empty());
    group.closes("Merge both.");
    let ran = group.last_run(id);
    assert_eq!((ran.state, ran.asked, ran.answered), (Ran::Done, 2, 2));
    assert_eq!(
        group.brought(),
        ["Routine \"Morning\", round 1: the synthesis\n\nMerge both.\n\nEvery report: cf4 consensus show 1"]
    );

    group.comes_to(EIGHT + DAY);
    group.ticks();
    let asked = group.reads("c2");
    assert!(asked.contains("Synthesis saved with round 1, \"Morning\":\nMerge both."), "{asked}");
}

/// A routine may ask every Counsel a project has room for, in the group or not.
#[test]
fn a_coordinated_routine_asks_twelve_counsels() {
    let twelve = ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12"];
    let group = Group::new(&twelve[..6], &twelve[6..]);
    let id = group.runs(&twelve, true);
    group.all_reply(&twelve);
    assert_eq!(group.awaited(), HashSet::from([group.id("lead")]));
    let given = group.reads("lead");
    assert!(twelve.iter().all(|name| given.contains(&format!("{name}'s view"))), "{given}");
    group.closes("Merge all.");
    let ran = group.last_run(id);
    assert_eq!((ran.state, ran.asked, ran.answered, ran.note), (Ran::Done, 12, 12, None));
    assert_eq!(
        group.brought(),
        ["Routine \"Morning\", round 1: the synthesis\n\nMerge all.\n\nEvery report: cf4 consensus show 1"]
    );
    assert!(group.awaited().is_empty() && !group.routine(id).running);
}

/// The Coordinator may ask once more, a follow-up or a check. One that lets it lapse replied all the
/// same.
#[test]
fn one_further_question_and_a_reply_that_lapses_still_counts() {
    let group = Group::new(&["c1"], &["c2"]);
    let id = group.runs(&["c1", "c2"], true);
    assert!(refusal(group.asks_again(Kind::Followup, "Why?", &[])).contains("not open yet"));
    group.all_reply(&["c1", "c2"]);
    group.reads("lead");
    // c2 is outside the group, and was asked in this round.
    group.asks_again(Kind::Verify, "Both fail.", &["c2"]).unwrap();
    assert_eq!(group.awaited(), HashSet::from([group.id("c2")]));
    let asked = group.reads("c2");
    assert!(asked.contains("Check the claim yourself") && asked.contains("Ask the user nothing"), "{asked}");
    for kind in [Kind::Verify, Kind::Followup] {
        assert!(refusal(group.asks_again(kind, "And?", &["c1"])).contains("already asked once more"));
    }
    // What the person writes to the Coordinator is about its own round, not a routine's.
    group.board.say(&YOU, &group.project, "lead", "Hello").unwrap();
    assert_eq!(group.shows("you", Some(1)).unwrap().followup_count, 1);

    group.clock.advance(15 * MINUTE);
    group.ticks();
    assert_eq!((group.status(1, "c2"), group.last_run(id).answered), (Status::Skipped, 2));
    assert_eq!(group.awaited(), HashSet::from([group.id("lead")]), "it closes with what it has");
    group.board.inbox(&group.who("lead"), &group.project).unwrap();
    group.closes("One fails.");
    let ran = group.last_run(id);
    assert_eq!((ran.state, ran.answered), (Ran::Done, 2));
    let brought = group.brought().pop().unwrap();
    assert!(
        brought.contains("No reply to the further question from @c2: it did not reply in time.\n\nOne fails."),
        "{brought}"
    );
}

/// Past the deadline the run goes on with what came in: two reports to the Coordinator, one as it
/// is, and none is told as that.
#[test]
fn past_the_deadline_a_run_ends_with_what_came_in() {
    let deadline = EIGHT + 45 * MINUTE;
    let late = |names: &[&str], coordinated: bool| {
        let group = Group::new(&["c1", "c2", "c3"], &[]);
        let id = group.runs(&["c1", "c2", "c3"], coordinated);
        group.all_reply(names);
        group.comes_to(deadline - 1);
        assert_eq!(group.ticks(), crate::RoutineTick::default());
        group.comes_to(deadline);
        assert_eq!(group.ticks().projects, HashSet::from([group.project.id]));
        (group, id)
    };

    let (group, id) = late(&["c1", "c2"], true);
    assert_eq!(group.last_run(id).state, Ran::Running);
    assert!(group.reads("lead").contains("Replied: 2 of 3. Skipped: @c3."));
    group.closes("So it is.");
    assert_eq!(group.last_run(id).state, Ran::Partial);
    let brought = group.brought().concat();
    assert!(brought.contains("No reply from @c3: it did not reply in time.\n\nSo it is."), "{brought}");

    // One alone is nothing to bring together.
    let (group, id) = late(&["c2"], true);
    assert_eq!((group.last_run(id).state, group.waiting("lead")), (Ran::Partial, 0));
    let brought = group.brought().concat();
    assert!(brought.contains(": the report\n\nNo reply from @c1: it did not reply in time.\nNo reply from @c3"));
    assert!(brought.ends_with("@c2:\nc2's view"), "{brought}");

    let (group, id) = late(&["c1", "c3"], false);
    assert_eq!((group.last_run(id).state, group.last_run(id).answered), (Ran::Partial, 2));
    assert!(group.brought().concat().contains("@c3:\nc3's view"));

    let (group, id) = late(&[], false);
    let ran = group.last_run(id);
    assert_eq!((ran.state, ran.answered), (Ran::NoReply, 0));
    let brought = group.brought();
    assert_eq!(brought.len(), 1);
    assert!(brought[0].starts_with("Routine \"Morning\", round 1: nobody replied\n\nNo reply from @c1"), "{brought:?}");
    assert_eq!(group.board.routines_attention(&group.project).unwrap(), 1);
    assert_eq!(group.waiting("c1"), 0, "what it asked is not read any more");
    // A late reply stays with its round, and is not brought.
    group.replies("c1", Some(1), "Late, but mine").unwrap();
    assert_eq!(bodies(&group.shows("you", Some(1)).unwrap()), [("c1", "Late, but mine")]);
    assert!(group.brought().is_empty());
    assert_eq!(group.last_run(id).answered, 0);
}

/// One that replies late, before the Coordinator closes, was heard as any other: that it did not reply
/// is told no more. What is noted of another stays until that one replies as well.
#[test]
fn a_late_reply_takes_back_what_was_noted_of_it() {
    let group = Group::new(&["c1", "c2", "c3"], &[]);
    let id = group.runs(&["c1", "c2", "c3"], true);
    group.all_reply(&["c1", "c2"]);
    group.reads("c3");
    group.clock.advance(45 * MINUTE);
    group.ticks();
    group.reads("lead");
    group.asks_again(Kind::Followup, "Since when?", &["c2"]).unwrap();
    group.reads("c2");
    group.clock.advance(15 * MINUTE);
    group.ticks();
    let noted = || group.last_run(id).note.unwrap_or_default();
    let of_c2 = "No reply to the further question from @c2: it did not reply in time.";
    assert_eq!(noted(), format!("No reply from @c3: it did not reply in time.\n{of_c2}"));

    group.replies("c3", None, "c3's view").unwrap();
    assert_eq!(noted(), of_c2);
    group.replies("c2", None, "Since May.").unwrap();
    let given: String = std::iter::from_fn(|| Some(group.reads("lead")).filter(|read| !read.is_empty())).collect();
    assert!(given.contains("c3's view") && given.contains("Since May."), "{given}");
    group.closes("So it is.");
    let ran = group.last_run(id);
    assert_eq!((ran.state, ran.answered, ran.note), (Ran::Done, 3, None));
    let brought = group.brought().concat();
    assert!(brought.starts_with("Routine \"Morning\", round 1: the synthesis\n\nSo it is."), "{brought}");
}

/// Where a run brought no synthesis, each Counsel goes on from the report it wrote, not from what it
/// answered to a further question. One that wrote nothing else goes on from that.
#[test]
fn a_counsels_last_report_is_the_position_it_wrote() {
    let group = Group::new(&["c1", "c2", "c3"], &[]);
    group.runs(&["c1", "c2", "c3"], true);
    group.all_reply(&["c1", "c2"]);
    group.clock.advance(45 * MINUTE);
    group.ticks();
    group.asks_again(Kind::Verify, "Both fail.", &["c2", "c3"]).unwrap();
    for name in ["c2", "c3"] {
        group.reads(name);
        group.replies(name, None, "Yes, it is so.").unwrap();
    }
    group.clock.advance(15 * MINUTE);
    group.ticks();
    assert!(group.brought().concat().contains("brought no synthesis"));

    group.comes_to(EIGHT + DAY);
    group.ticks();
    for (name, report) in [("c1", "c1's view"), ("c2", "c2's view"), ("c3", "Yes, it is so.")] {
        let asked = group.reads(name);
        assert!(asked.contains(&format!("Your last report, of round 1, \"Morning\":\n{report}")), "{asked}");
    }
}

/// A Coordinator that does not close in time, or cannot, holds nothing back: the reports come as
/// they are.
#[test]
fn without_a_synthesis_the_reports_come_as_they_are() {
    type Out = fn(&Group) -> HashMap<i64, String>;
    let cases: [(Out, &str); 4] = [
        (
            |group| {
                group.clock.advance(15 * MINUTE);
                HashMap::new()
            },
            "it did not close the round in time",
        ),
        (
            |group| {
                group.stops("lead");
                HashMap::new()
            },
            "it is stopped",
        ),
        (
            |group| {
                group.board.member_remove(&YOU, &group.project, "lead").unwrap();
                HashMap::new()
            },
            "the project has none",
        ),
        (|group| HashMap::from([(group.id("lead"), "its folder is gone".to_owned())]), "its folder is gone"),
    ];
    for (out, why) in cases {
        let group = Group::new(&["c1", "c2"], &[]);
        let id = group.runs(&["c1", "c2"], true);
        group.all_reply(&["c1", "c2"]);
        assert_eq!(group.ticks(), crate::RoutineTick::default());
        let cannot_start = out(&group);
        group.board.routines_tick(&cannot_start).unwrap();
        assert_eq!(group.last_run(id).state, Ran::Done, "{why}");
        let brought = group.brought().concat();
        assert!(brought.contains(&format!("The Consensus Coordinator brought no synthesis: {why}.")), "{brought}");
        assert!(brought.contains("@c1:\nc1's view\n\n@c2:\nc2's view"), "{brought}");
        assert_eq!(group.shows("you", Some(1)).unwrap().state, State::Closed);
    }
}

/// Nobody waits for a Counsel that cannot reply any more, or whose terminal does not start.
#[test]
fn a_counsel_that_cannot_reply_is_not_waited_for() {
    let group = Group::new(&["c1", "c2"], &["c3"]);
    let id = group.runs(&["c1", "c2", "c3"], false);
    group.stops("c1");
    group.blocked("c2");
    let cannot_start = HashMap::from([(group.id("c3"), "its terminal did not start".to_owned())]);
    assert_eq!(group.awaited(), HashSet::from([group.id("c2"), group.id("c3")]), "a stopped one is not started");
    group.board.routines_tick(&cannot_start).unwrap();
    let ran = group.last_run(id);
    assert_eq!(ran.state, Ran::NoReply);
    let note = "No reply from @c1: it is stopped.\nNo reply from @c2: it is at a usage limit.\nNo reply from @c3: \
                its terminal did not start.";
    assert_eq!(ran.note.as_deref(), Some(note));
}

/// "Nothing to report" is kept with the run and does not come to the Inbox, unless somebody else had
/// something to tell or was not heard.
#[test]
fn nothing_to_report_is_kept_and_not_brought() {
    let nothing = |names: &[&str], coordinated: bool| {
        let group = Group::new(&["c1", "c2"], &[]);
        let id = group.runs(names, coordinated);
        for name in names {
            group.reads(name);
            group.replies(name, None, "Nothing to report.").unwrap();
        }
        (group, id)
    };
    for (names, coordinated) in [(&["c1"][..], false), (&["c1", "c2"], false), (&["c1", "c2"], true)] {
        let (group, id) = nothing(names, coordinated);
        assert_eq!((group.last_run(id).state, group.brought().len()), (Ran::Done, 0), "{names:?}");
        assert_eq!(group.waiting("lead"), 0, "nor is there anything to bring together");
        assert_eq!(group.shows("you", Some(1)).unwrap().entries.len(), names.len());
        // The next run goes on from the last one that told something: there is none.
        group.comes_to(EIGHT + DAY);
        group.ticks();
        assert_eq!(group.shows("you", Some(2)).unwrap().parent, None);
    }

    // The Coordinator's says the same of all of them.
    let group = Group::new(&["c1", "c2"], &[]);
    let id = group.runs(&["c1", "c2"], true);
    group.all_reply(&["c1", "c2"]);
    group.reads("lead");
    group.closes("nothing to report");
    assert_eq!((group.last_run(id).state, group.brought().len()), (Ran::Done, 0));

    // One that was not heard may have had something to tell.
    let group = Group::new(&["c1", "c2"], &[]);
    group.runs(&["c1", "c2"], false);
    group.reads("c1");
    group.replies("c1", None, "Nothing to report").unwrap();
    group.stops("c2");
    group.ticks();
    let brought = group.brought().concat();
    assert!(brought.contains("No reply from @c2") && brought.contains("@c1:\nNothing to report"), "{brought}");
}

/// A run after one with nothing to tell goes on from the last that told something.
#[test]
fn the_next_run_goes_on_from_the_last_that_told_something() {
    let group = Group::new(&[], &["c1"]);
    let id = group.runs(&["c1"], false);
    group.all_reply(&["c1"]);
    for (day, round) in [(1, 2), (2, 3)] {
        group.comes_to(EIGHT + day * DAY);
        group.ticks();
        assert!(group.reads("c1").contains("Your last report, of round 1"), "day {day}");
        group.replies("c1", None, "Nothing to report").unwrap();
        assert_eq!(group.shows("you", Some(round)).unwrap().parent, Some(1));
    }
    let (runs, more) = group.board.routine_runs(&YOU, &group.project, id, None, Some(2)).unwrap();
    assert_eq!((runs.iter().map(|run| run.round.unwrap()).collect::<Vec<_>>(), more), (vec![3, 2], true));
    let (first, more) = group.board.routine_runs(&YOU, &group.project, id, Some(runs[1].id), None).unwrap();
    assert_eq!((first.len(), first[0].round, more), (1, Some(1), false));
}

#[test]
fn counsel_memory_writes_pause_until_both_manual_and_routine_rounds_end() {
    let group = Group::new(&["c1"], &["c2"]);
    let (board, project) = (&group.board, &group.project);
    let input = MemorySaveInput {
        kind: cf_proto::MemoryKind::Finding,
        topic: cf_proto::MemoryTopic::Risk,
        summary: Some("Project finding"),
        basis: None,
        limitation: None,
        attempt: None,
        verdict: None,
        task_id: None,
        supersedes_seq: None,
    };
    let save =
        |who: &Caller, supersedes_seq| board.memory_save(who, project, &MemorySaveInput { supersedes_seq, ..input });
    let seats = ["lead", "c1", "c2"].map(|name| {
        let who = group.who(name);
        let saved = save(&who, None).unwrap();
        (who, cf_proto::parse_memory_label(&saved.handle).unwrap())
    });
    let paused = || {
        let before = board.ledger().memory_list_project(project.id).unwrap();
        for (who, seq) in &seats {
            for why in [
                refusal(save(who, None)),
                refusal(save(who, Some(*seq))),
                refusal(board.memory_withdraw(who, project, *seq)),
            ] {
                assert!(why.contains("memory writes are paused") && why.contains("round is active"), "{why}");
            }
            assert!(!board.memory_search(who, project, &MemorySearchQuery::default()).unwrap().hits.is_empty());
        }
        assert_eq!(board.ledger().memory_list_project(project.id).unwrap(), before);
    };
    group.asks("Which store?");
    paused();
    group.runs(&["c2"], false);
    paused();
    let other = started(board, &project.dir, Some("Other project"), "other-chief");
    let advice = board.member_add(&YOU, &other, "c1", MemberRole::Counsel, "pi", None, &[], "other-c1").unwrap();
    board.memory_save(&Caller::Member(advice), &other, &input).unwrap();
    save(&YOU, None).unwrap();
    save(&group.who("chief"), None).unwrap();
    group.all_reply(&["c1"]);
    board.consensus_close(&group.who("lead"), project, Some(1), Some("SQLite")).unwrap();
    paused(); // Only an uncoordinated routine is still active.
    group.all_reply(&["c2"]);
    for (who, seq) in &seats {
        board.memory_withdraw(who, project, *seq).unwrap();
        save(who, None).unwrap();
    }
}

/// A routine's round and the Coordinator's own go on side by side. A call that may mean either says
/// so, and one that names a round is about that one.
#[test]
fn a_routines_round_and_the_coordinators_own_go_on_together() {
    let group = Group::new(&["c1", "c2"], &["c3"]);
    group.asks("SQLite or files?");
    group.saves(&asks("Morning", &["c1", "c3"], true)).unwrap();
    group.comes_to(EIGHT);
    group.ticks();
    let both = "round 1 (\"SQLite or files?\") and round 2 (\"Morning\", a routine's) are both active: say which one \
                with --round <n>";
    let (lead, project, board) = (group.who("lead"), &group.project, &group.board);
    assert_eq!(refusal(board.consensus_amend(&lead, project, None, "More.")), both);
    assert_eq!(refusal(board.consensus_close(&lead, project, None, Some("Done."))), both);
    assert_eq!(refusal(group.asks_again(Kind::Followup, "Why?", &[])), both);
    assert_eq!(refusal(board.consensus_skip(&YOU, project, None, "c1")), both);
    assert_eq!(refusal(board.consensus_summarize_now(&YOU, project, None)), both);
    // c1 is asked in both rounds, and each of the others in one.
    assert_eq!(refusal(group.replies("c1", None, "My view")), both);
    group.all_reply(&["c2", "c3"]);
    assert_eq!((group.status(1, "c2"), group.status(2, "c3")), (Status::Answered, Status::Answered));

    // What a routine asks is not changed, nor is the user asked for it.
    assert!(refusal(board.consensus_amend(&lead, project, Some(2), "More.")).contains("is a routine's"));
    let clarifies = |round| board.consensus_clarify(&group.who("c1"), project, Some(round), "How big?");
    assert!(refusal(clarifies(2)).contains("is not there to ask"));
    // Another round of the Coordinator's own takes the place of that one alone.
    let instead = ConsensusAsk { question: Some("Files, then?".into()), replace: true, ..Default::default() };
    group.ask(instead).unwrap();
    let state = |round| group.shows("you", Some(round)).unwrap().state;
    assert_eq!([1, 2, 3].map(state), [State::Superseded, State::Active, State::Active]);

    // It owes both a reply: each is reminded of once, one a turn.
    while !group.reads("c1").is_empty() {}
    assert!(group.turn_ends("c1"));
    let first = group.reads("c1");
    assert!(group.turn_ends("c1"));
    let second = group.reads("c1");
    assert!(first.contains("round 2") && second.contains("round 3"), "{first}\n{second}");
    assert!(!group.turn_ends("c1"));
    group.replies("c1", Some(2), "Of the routine").unwrap();
    assert!(group.reads("lead").contains("Of the routine"));
    board.consensus_close(&lead, project, Some(2), Some("Brought together.")).unwrap();
    assert_eq!([2, 3].map(state), [State::Closed, State::Active]);

    // The rounds the person and the Coordinator go through are the Coordinator's own.
    for caller in [&YOU, &lead] {
        let own = |rounds: Vec<ConsensusRoundView>| rounds.iter().map(|round| round.number).collect::<Vec<_>>();
        assert_eq!(own(board.consensus_list(caller, project).unwrap()), [1, 3]);
        let (recent, total) = board.consensus_recent(caller, project, 10).unwrap();
        assert_eq!((own(recent), total), (vec![1, 3], 2));
        let (found, total, _) = board.consensus_search(caller, project, Some("morning"), None, None).unwrap();
        assert_eq!((found.len(), total), (0, 0));
    }
}

/// One held back by a real block or cooldown is left out of the run alone, which says so; where too
/// few are left, nobody is asked, and the routine stays on. Preventive quota thresholds never hold
/// back Counsels or the Consensus Coordinator.
#[test]
fn who_cannot_be_asked_now_is_left_out_of_this_run() {
    let mut group = Group::new(&["c1", "c2", "c3"], &[]);
    // Even with every Counsel and the Coordinator at a preventive quota threshold, all are asked.
    group.board = group.board.with_quota_reserved(Arc::new(|_| true));
    let id = group.saves(&asks("Morning", &["c1", "c2", "c3"], true)).unwrap().id;
    assert_eq!(group.routine(id).problem, None);

    // One resting on a real cooldown is left out of this run, while the others proceed.
    group.board.record_cooldown(group.id("c2"), EIGHT + 2 * DAY, "a temporary rate limit").unwrap();
    group.comes_to(EIGHT);
    let rests_note = group.routine(id).problem.unwrap();
    assert!(rests_note.starts_with("@c2 is not asked: it rests ("), "{rests_note}");
    assert_eq!(group.ticks().asked, group.ids(&["c1", "c3"]));
    assert_eq!((group.last_run(id).asked, group.waiting("c2")), (2, 0));
    group.all_reply(&["c1", "c3"]);
    group.reads("lead");
    group.closes("So it is.");
    let brought = group.brought().concat();
    assert!(brought.contains(&format!("{rests_note}\n\nSo it is.")), "{brought}");

    // Adding a real account block leaves too few Counsels: the run is skipped and stays enabled.
    group.blocked("c1");
    group.comes_to(EIGHT + DAY);
    let tick = group.ticks();
    assert!(tick.asked.is_empty() && tick.projects.len() == 1, "{tick:?}");
    let (now, ran) = (group.routine(id), group.last_run(id));
    assert_eq!((ran.state, ran.round, ran.asked), (Ran::Skipped, None, 0));
    let note = format!("@c1 is not asked: it is at a usage limit. {rests_note}");
    assert_eq!(ran.note.as_deref(), Some(note.as_str()));
    assert!(now.routine.enabled && !now.auto_paused && now.next_run_at_ms == Some(EIGHT + 2 * DAY), "{now:?}");
    assert_eq!(group.board.routines_attention(&group.project).unwrap(), 1);
    assert_eq!((group.waiting("c3"), group.brought().len()), (0, 0));

    // A solo routine with its sole Counsel at a preventive quota threshold still runs normally.
    let solo = group.saves(&asks("Solo", &["c3"], false)).unwrap().id;
    assert_eq!(group.routine(solo).problem, None);
    group.runs_now(solo).unwrap();
    assert_eq!((group.last_run(solo).state, group.waiting("c3")), (Ran::Running, 1));
}

/// A routine that cannot run until the person changes something is turned off as it is due, and says
/// why. Saved or turned on again, whom it asks is looked at again.
#[test]
fn a_routine_with_nobody_to_ask_is_turned_off_as_it_is_due() {
    let group = Group::new(&["c1", "c2"], &[]);
    let id = group.saves(&asks("Morning", &["c1", "c2"], true)).unwrap().id;
    let alone = group.saves(&asks("Alone", &["c2"], false)).unwrap().id;
    group.stops("c1");
    group.comes_to(EIGHT);
    let tick = group.ticks();
    assert_eq!(tick.asked, group.ids(&["c2"]), "the other one runs");
    let off = group.routine(id);
    assert!(off.auto_paused && !off.routine.enabled && off.last_run.is_none(), "{off:?}");
    assert_eq!((off.problem.as_deref(), off.next_run_at_ms), (Some("@c1 is not asked: it is stopped."), None));
    assert_eq!(group.board.routines_attention(&group.project).unwrap(), 1);

    let enable = |on| group.board.routine_set_enabled(&YOU, &group.project, id, on);
    assert!(refusal(enable(true)).contains("the routine cannot be on. @c1 is not asked: it is stopped."));
    assert!(enable(false).unwrap().auto_paused, "it was off, and why stays");
    group.all_reply(&["c2"]);
    assert!(refusal(group.runs_now(id)).contains("@c1 is not asked: it is stopped."));
    group.board.ledger().member_set_stopped(group.id("c1"), false).unwrap();
    let on = enable(true).unwrap();
    assert!(!on.auto_paused && on.problem.is_none() && on.next_run_at_ms == Some(EIGHT + DAY), "{on:?}");

    // Without the Coordinator, one that needs it is as broken; the other runs on.
    group.board.member_remove(&YOU, &group.project, "lead").unwrap();
    group.comes_to(EIGHT + DAY);
    group.ticks();
    assert!(group.routine(id).problem.unwrap().contains("no Consensus Coordinator"));
    assert_eq!(group.last_run(alone).state, Ran::Running);
}

/// Up to half an hour late a routine still runs, once, for the last time it was set for. After that
/// it was missed, which is one run however many times passed.
#[test]
fn a_late_routine_runs_once_and_one_too_late_is_missed_once() {
    let group = Group::new(&[], &["c1"]);
    let id = group.saves(&asks("Morning", &["c1"], false)).unwrap().id;
    group.comes_to(EIGHT + DAY + 30 * MINUTE);
    assert_eq!(group.board.routines_next_at().unwrap(), Some(EIGHT));
    assert_eq!(group.ticks().asked.len(), 1);
    assert_eq!(group.last_run(id).slot_at_ms, Some(EIGHT + DAY));
    assert_eq!(group.ticks(), crate::RoutineTick::default(), "a time is run once");
    group.all_reply(&["c1"]);
    group.brought();

    group.comes_to(EIGHT + 5 * DAY + 30 * MINUTE + 1);
    let tick = group.ticks();
    assert!(tick.asked.is_empty() && tick.projects.len() == 1, "{tick:?}");
    let ran = group.last_run(id);
    assert_eq!((ran.state, ran.slot_at_ms, ran.round), (Ran::Missed, Some(EIGHT + 5 * DAY), None));
    assert_eq!(ran.note.as_deref(), Some("Nothing could run it in time, nor the 3 times before."));
    assert_eq!(group.routine(id).next_run_at_ms, Some(EIGHT + 6 * DAY));
    assert_eq!((group.brought().len(), group.board.routines_attention(&group.project).unwrap()), (0, 0));
}

/// Two routines of a project due at once run one after the other; one that cannot in half an hour is
/// missed. Another project's is not held up.
#[test]
fn one_routine_of_a_project_runs_at_a_time() {
    let group = Group::new(&[], &["c1", "c2"]);
    let [first, second] = ["First", "Second"].map(|name| group.saves(&asks(name, &["c1"], false)).unwrap().id);
    group.comes_to(EIGHT);
    assert_eq!(group.ticks().asked.len(), 1);
    assert_eq!((group.last_run(first).state, group.routine(second).last_run), (Ran::Running, None));
    assert_eq!(group.board.routines_next_at().unwrap(), Some(EIGHT + 30 * MINUTE + 1), "or as the first one ends");
    assert!(refusal(group.runs_now(second)).contains("the routine \"First\" is running"));
    group.all_reply(&["c1"]);
    assert_eq!(group.board.routines_next_at().unwrap(), Some(EIGHT));
    assert_eq!(group.ticks().asked.len(), 1);
    assert_eq!(group.last_run(second).slot_at_ms, Some(EIGHT));
    group.all_reply(&["c1"]);

    group.comes_to(EIGHT + DAY);
    group.ticks();
    group.comes_to(EIGHT + DAY + 30 * MINUTE + 1);
    group.ticks();
    assert_eq!((group.last_run(first).state, group.last_run(second).state), (Ran::Running, Ran::Missed));
}

/// A run that goes on past a time its own routine was set for is the last one still: that time is
/// missed, and the routine is shown to run, asks for a look where nobody replies, and is deleted with
/// its round.
#[test]
fn a_run_that_goes_on_past_the_routines_own_time_is_not_lost() {
    let overlaps = || {
        let group = Group::new(&[], &["c1", "c2"]);
        let id = group.saves(&asks("Morning", &["c1"], false)).unwrap().id;
        group.comes_to(EIGHT - 5 * MINUTE);
        group.runs_now(id).unwrap();
        group.comes_to(EIGHT + 30 * MINUTE + 1);
        group.ticks();
        let (runs, _) = group.board.routine_runs(&YOU, &group.project, id, None, None).unwrap();
        assert_eq!(runs.iter().map(|run| run.state).collect::<Vec<_>>(), [Ran::Missed, Ran::Running]);
        let now = group.routine(id);
        assert!(now.running && now.last_run.as_ref() == Some(&runs[1]), "{now:?}");
        (group, id)
    };

    let (group, id) = overlaps();
    let looks = || group.board.routines_attention(&group.project).unwrap();
    assert_eq!(looks(), 0);
    group.comes_to(EIGHT + 40 * MINUTE);
    group.ticks();
    assert!(!group.routine(id).running);
    assert_eq!((group.last_run(id).state, looks()), (Ran::NoReply, 1));

    let (group, id) = overlaps();
    group.board.routine_remove(&YOU, &group.project, id).unwrap();
    assert_eq!((group.shows("you", Some(1)).unwrap().state, group.waiting("c1")), (State::Closed, 0));
    let next = group.saves(&asks("Next", &["c2"], false)).unwrap().id;
    group.comes_to(EIGHT + DAY);
    assert_eq!(group.ticks().asked, group.ids(&["c2"]));
    // One that does not run is deleted beside it, and it goes on.
    let idle = group.saves(&asks("Idle", &["c1"], false)).unwrap().id;
    group.board.routine_remove(&YOU, &group.project, idle).unwrap();
    assert!(group.routine(next).running);
}

/// Run now takes a routine that is off, and leaves when it runs next as it was.
#[test]
fn a_routine_is_run_by_hand_on_or_off() {
    let group = Group::new(&[], &["c1"]);
    let off = group.saves(&RoutineSpec { enabled: false, ..asks("Morning", &["c1"], false) }).unwrap();
    assert_eq!((off.next_run_at_ms, group.board.routines_next_at().unwrap()), (None, None));
    let now = group.runs_now(off.id).unwrap();
    assert!(now.running && !now.routine.enabled && now.next_run_at_ms.is_none(), "{now:?}");
    assert_eq!((group.last_run(off.id).slot_at_ms, group.waiting("c1")), (None, 1));
    // A run under way goes on as it began while the routine is changed.
    let changed = RoutineSpec { name: "Evening".into(), ..asks("Morning", &["c1"], false) };
    group.board.routine_save(&YOU, &group.project, Some(off.id), &changed).unwrap();
    group.all_reply(&["c1"]);
    assert!(group.brought().concat().starts_with("Routine \"Morning\", round 1"));
    assert_eq!(group.routine(off.id).next_run_at_ms, Some(EIGHT));

    let on = group.runs_now(off.id).unwrap();
    assert_eq!(on.next_run_at_ms, Some(EIGHT));
}

/// One on demand has no schedule: no clock runs it, over a sleep and a closed project too, and nothing
/// turns it on. By hand it runs as any other. It may be given a schedule, and lose it again.
#[test]
fn a_routine_on_demand_runs_by_hand_alone() {
    let mut group = Group::new(&["c1", "c2"], &[]);
    let blank = RoutineSchedule { timezone: " ".to_owned(), ..RoutineSchedule::on_demand() };
    let asked = RoutineSpec { schedule: blank, enabled: false, ..asks("Audit", &["c1", "c2"], true) };
    let saved = group.saves(&asked).unwrap();
    let id = saved.id;
    assert_eq!(saved.routine, RoutineSpec { schedule: RoutineSchedule::on_demand(), ..asked.clone() });
    assert_eq!((saved.next_run_at_ms, saved.problem, saved.auto_paused), (None, None, false));

    let on = RoutineSpec { enabled: true, ..asked.clone() };
    for changed in [None, Some(id)] {
        let refused = refusal(group.board.routine_save(&YOU, &group.project, changed, &on));
        assert!(refused.contains("an on-demand routine has no schedule to turn on"), "{refused}");
    }
    let enable = |group: &Group, on| group.board.routine_set_enabled(&YOU, &group.project, id, on);
    assert!(refusal(enable(&group, true)).contains("an on-demand routine has no schedule: add days and times first"));
    assert_eq!(enable(&group, false).unwrap(), group.routine(id));
    assert!(refusal(group.board.routine_preview(&YOU, &asked.schedule)).contains("has no scheduled runs"));

    group.comes_to(EIGHT + DAY);
    group.board.routines_slept(HOUR).unwrap();
    group.closes_project();
    group.comes_to(EIGHT + 3 * DAY);
    group.resumes_project();
    assert_eq!((group.ticks(), group.board.routines_next_at().unwrap()), (crate::RoutineTick::default(), None));
    assert_eq!(group.routine(id).last_run, None);

    assert!(group.runs_now(id).unwrap().running);
    group.all_reply(&["c1", "c2"]);
    group.reads("lead");
    group.closes("So it is.");
    let ran = group.last_run(id);
    assert_eq!((ran.state, ran.slot_at_ms, ran.answered), (Ran::Done, None, 2));
    assert!(group.brought().concat().contains("Routine \"Audit\", round 1: the synthesis\n\nSo it is."));
    assert_eq!((group.routine(id).next_run_at_ms, group.board.routines_next_at().unwrap()), (None, None));
    group.stops("c1");
    assert_eq!(group.routine(id).problem.as_deref(), Some("@c1 is not asked: it is stopped."));
    assert!(refusal(group.runs_now(id)).contains("@c1 is not asked: it is stopped."));

    group.board.ledger().member_set_stopped(group.id("c1"), false).unwrap();
    let saves = |asked: &RoutineSpec| group.board.routine_save(&YOU, &group.project, Some(id), asked).unwrap();
    assert_eq!(saves(&asks("Audit", &["c1", "c2"], true)).next_run_at_ms, Some(EIGHT + 4 * DAY));
    let again = saves(&asked);
    assert_eq!((again.routine.enabled, again.next_run_at_ms), (false, None));
    assert_eq!(again.routine.schedule, RoutineSchedule::on_demand());
}

/// A closed project's routines rest: none is due, run by hand or missed. Its run under way is
/// cancelled, as is one whose routine is deleted.
#[test]
fn a_closed_projects_routines_rest() {
    let mut group = Group::new(&["c1"], &["c2"]);
    let id = group.runs(&["c1", "c2"], true);
    group.all_reply(&["c1"]);
    group.closes_project();
    let closed_at = group.project.closed_at_ms;
    let ran = group.last_run(id);
    assert_eq!((ran.state, ran.answered), (Ran::Cancelled, 1));
    assert_eq!(ran.note.as_deref(), Some("Cancelled: the project was closed."));
    assert_eq!((group.waiting("c2"), group.brought().len(), group.awaited().len()), (0, 0, 0));
    assert_eq!(group.shows("you", Some(1)).unwrap().state, State::Closed);

    group.comes_to(EIGHT + DAY);
    group.closes_project();
    assert!(closed_at.is_some() && group.project.closed_at_ms == closed_at, "closed since the first time");
    assert_eq!((group.ticks(), group.board.routines_next_at().unwrap()), (crate::RoutineTick::default(), None));
    assert!(refusal(group.runs_now(id)).contains("the project is closed"));
    group.resumes_project();

    group.runs_now(id).unwrap();
    group.board.routine_remove(&YOU, &group.project, id).unwrap();
    assert!(group.board.routine_list(&YOU, &group.project).unwrap().is_empty());
    assert_eq!(group.shows("you", Some(2)).unwrap().state, State::Closed);
    // Nothing of it stands in the way of the next one.
    let next = group.saves(&asks("Next", &["c2"], false)).unwrap().id;
    assert!(group.runs_now(next).unwrap().running);
}

/// A time that passed while the project was closed is run where it is not too late as it is resumed,
/// and is no missed run where it is. A project that was only paused had none pass it by.
#[test]
fn a_resumed_projects_routines_go_on_from_now() {
    let mut group = Group::new(&[], &["c1"]);
    let id = group.saves(&asks("Morning", &["c1"], false)).unwrap().id;
    group.closes_project();
    group.comes_to(EIGHT + 2 * DAY + 30 * MINUTE + 1);
    group.resumes_project();
    assert_eq!((group.routine(id).next_run_at_ms, group.project.closed_at_ms), (Some(EIGHT + 3 * DAY), None));
    assert_eq!((group.ticks(), group.routine(id).last_run), (crate::RoutineTick::default(), None));

    group.closes_project();
    group.comes_to(EIGHT + 4 * DAY + 30 * MINUTE);
    group.resumes_project();
    assert_eq!(group.ticks().asked, group.ids(&["c1"]));
    let ran = group.last_run(id);
    assert_eq!((ran.state, ran.slot_at_ms, ran.note), (Ran::Running, Some(EIGHT + 4 * DAY), None));
    group.all_reply(&["c1"]);

    group.comes_to(EIGHT + 5 * DAY + HOUR);
    group.resumes_project();
    assert_eq!(group.routine(id).next_run_at_ms, Some(EIGHT + 5 * DAY));
    group.ticks();
    assert_eq!(group.last_run(id).state, Ran::Missed);
}

/// Archived while a run waits, its project is closed with it, and closed still once it is restored.
#[test]
fn an_archived_project_is_closed_until_it_is_resumed() {
    let mut group = Group::new(&[], &["c1"]);
    let id = group.runs(&["c1"], false);
    group.project = group.board.project_archive(&YOU, &group.project).unwrap();
    assert_eq!((group.project.closed_at_ms, group.awaited()), (Some(EIGHT), HashSet::new()));
    assert_eq!(group.last_run(id).note.as_deref(), Some("Cancelled: the project was archived."));
    group.comes_to(EIGHT + DAY);
    group.project = group.board.project_restore(&YOU, &group.project).unwrap();
    assert!(!group.project.archived && group.project.closed_at_ms == Some(EIGHT));
    assert_eq!(group.ticks(), crate::RoutineTick::default());
    group.resumes_project();
    assert_eq!(group.ticks().asked, group.ids(&["c1"]));
}

/// The agents slept with the computer: a run under way waits as much longer, and one that began since
/// no longer than it did.
#[test]
fn a_run_waits_as_much_longer_as_the_computer_slept() {
    let group = Group::new(&[], &["c1"]);
    let id = group.runs(&["c1"], false);
    group.clock.advance(3 * HOUR);
    group.board.routines_slept(3 * HOUR).unwrap();
    assert_eq!(group.ticks(), crate::RoutineTick::default());
    assert_eq!(group.board.routines_next_at().unwrap(), Some(EIGHT + 3 * HOUR + 45 * MINUTE));
    group.clock.advance(45 * MINUTE);
    group.ticks();
    assert_eq!(group.last_run(id).state, Ran::NoReply);

    group.runs_now(id).unwrap();
    group.clock.advance(MINUTE);
    group.board.routines_slept(3 * HOUR).unwrap();
    assert_eq!(group.board.routines_next_at().unwrap(), Some(group.clock.now_ms() + 45 * MINUTE));
}

/// Routines go on over a restart of the host, and what is asked once is not asked again.
#[test]
fn a_run_goes_on_after_a_restart() {
    let group = Group::new(&["c1", "c2"], &[]);
    let id = group.runs(&["c1", "c2"], true);
    group.all_reply(&["c1"]);
    let group = group.restarted();
    assert_eq!(group.ticks(), crate::RoutineTick::default());
    assert_eq!((group.waiting("c2"), group.awaited()), (1, HashSet::from([group.id("c2")])));
    group.all_reply(&["c2"]);
    let group = group.restarted();
    assert!(group.reads("lead").contains("c1's view"));
    group.closes("So it is.");
    assert_eq!(group.last_run(id).state, Ran::Done);
}

/// Every Counsel, the Coordinator too, lists the routines and drafts one: off and with no next time,
/// whatever was asked, brought to the Inbox and to nobody's terminal. Nobody else does, the person
/// neither, who writes their own.
#[test]
fn a_counsels_draft_is_off_until_the_person_turns_it_on() {
    let group = Group::new(&["c1", "c2"], &["c3"]);
    let (board, project) = (&group.board, &group.project);
    for role in MemberRole::TAKING {
        group.hire(&spec(role.word(), role));
    }
    let drafts = |name: &str, asked: &RoutineSpec| board.routine_draft(&group.who(name), project, asked);

    let mut ids = Vec::new();
    for (name, coordinated) in [("lead", true), ("c1", false), ("c3", false)] {
        let asked = asks(&format!(" Of {name} "), &["@c1", "c2"], coordinated);
        assert!(asked.enabled);
        let drafted = drafts(name, &asked).unwrap();
        assert_eq!((drafted.routine.enabled, drafted.next_run_at_ms), (false, None));
        assert_eq!((drafted.auto_paused, drafted.problem.as_deref(), drafted.running), (false, None, false));
        let kept = board.ledger().routine(drafted.id).unwrap().unwrap();
        assert_eq!((kept.paused_reason, kept.next_run_at_ms, kept.settings.enabled), (None, None, false));
        let brought = group.brought();
        assert_eq!(brought.len(), 1);
        let first = format!("Routine draft \"Of {name}\" (#{}) from @{name}: off until you turn it on.", drafted.id);
        assert_eq!(brought[0].lines().next(), Some(first.as_str()));
        assert!(brought[0].ends_with(&format!("Prompt:\nWhat of  Of {name} ?")), "{brought:?}");
        assert_eq!(board.routine_list(&group.who(name), project).unwrap().last(), Some(&drafted));
        ids.push(drafted.id);
    }
    assert_eq!(board.routines_attention(project).unwrap(), 0, "a draft is no error");
    assert_eq!(board.routines_next_at().unwrap(), None);
    group.comes_to(EIGHT + DAY);
    assert_eq!(group.ticks(), crate::RoutineTick::default());
    assert!(group.awaited().is_empty());
    for name in ["lead", "c1", "c2", "c3"] {
        assert_eq!(group.waiting(name), 0, "{name}");
    }

    let good = asks("Morning", &["c1"], false);
    for name in ["chief"].into_iter().chain(MemberRole::TAKING.map(MemberRole::word)) {
        not_allowed(board.routine_list(&group.who(name), project));
        not_allowed(drafts(name, &good));
    }
    not_allowed(board.routine_draft(&YOU, project, &good));
    assert_eq!(board.routine_list(&YOU, project).unwrap().len(), ids.len());
    assert!(group.brought().is_empty());

    let on = board.routine_set_enabled(&YOU, project, ids[1], true).unwrap();
    assert_eq!(on.next_run_at_ms, Some(EIGHT + 2 * DAY));
}

/// A Counsel's draft may be on demand: it is off as any draft, and the Inbox says how it runs.
#[test]
fn a_draft_on_demand_waits_for_the_person_to_run_it() {
    let group = Group::new(&[], &["c1"]);
    let asked = RoutineSpec { schedule: RoutineSchedule::on_demand(), ..asks("Audit", &["c1"], false) };
    assert!(asked.enabled);
    let drafted = group.board.routine_draft(&group.who("c1"), &group.project, &asked).unwrap();
    assert_eq!(drafted.routine, RoutineSpec { enabled: false, ..asked });
    assert_eq!((drafted.next_run_at_ms, drafted.auto_paused), (None, false));
    let brought = group.brought().concat();
    let first =
        format!("Routine draft \"Audit\" (#{}) from @c1: on demand, runs only when you press Run now.", drafted.id);
    assert_eq!(brought.lines().next(), Some(first.as_str()));
    group.comes_to(EIGHT + DAY);
    assert_eq!((group.ticks(), group.waiting("c1")), (crate::RoutineTick::default(), 0));
    assert!(group.runs_now(drafted.id).unwrap().running);
}

/// A draft is checked as a routine the person saves is, and one that is refused leaves nothing behind.
/// A project takes none beyond fifty routines, nor while it is archived.
#[test]
fn a_draft_is_checked_and_a_project_takes_only_so_many() {
    let mut group = Group::new(&["c1", "c2"], &[]);
    let drafts =
        |group: &Group, asked: &RoutineSpec| group.board.routine_draft(&group.who("c1"), &group.project, asked);
    let good = asks("Morning", &["c1"], false);
    type Change = fn(&mut RoutineSpec);
    let changes: [(Change, &str); 12] = [
        (|one| one.name = "Two\nlines".into(), "name is one line"),
        (|one| one.prompt = " ".into(), "say what the routine asks"),
        (|one| one.members.clear(), "at least one Counsel"),
        (|one| one.members.push("lead".into()), "@lead is none"),
        (|one| one.coordinated = true, "at least two Counsels"),
        (|one| one.timeout_minutes = 4, "5 to 240 minutes"),
        (|one| one.schedule.days.clear(), "one day of the week"),
        (|one| one.schedule.times = vec!["9:00".into()], "no time of the day"),
        (|one| one.schedule.timezone = "Mars/Olympus".into(), "no time zone"),
        // A part of a schedule is none, and not one on demand.
        (|one| one.schedule.times.clear(), "one time of the day"),
        (|one| one.schedule.timezone.clear(), "no time zone"),
        (|one| one.schedule = RoutineSchedule { timezone: "UTC".into(), ..RoutineSchedule::on_demand() }, "one day"),
    ];
    for (change, why) in changes {
        let mut asked = good.clone();
        change(&mut asked);
        let refused = refusal(drafts(&group, &asked));
        assert!(refused.contains(why), "{why:?}: {refused}");
    }
    assert!(group.brought().is_empty() && group.board.routine_list(&YOU, &group.project).unwrap().is_empty());

    for _ in 0..50 {
        drafts(&group, &good).unwrap();
    }
    assert!(refusal(drafts(&group, &good)).contains("has 50 routines"));
    assert_eq!(group.brought().len(), 50);
    let first = group.board.routine_list(&YOU, &group.project).unwrap()[0].id;
    group.board.routine_remove(&YOU, &group.project, first).unwrap();
    group.project = group.board.project_archive(&YOU, &group.project).unwrap();
    assert!(refusal(drafts(&group, &good)).contains("archived"));
    group.project = group.board.project_restore(&YOU, &group.project).unwrap();
    drafts(&group, &good).unwrap();
}

/// Routines are changed by the person alone, and what is wrong with one is said as it is saved.
#[test]
fn a_routine_is_the_persons_and_checked_as_it_is_saved() {
    let group = Group::new(&["c1", "c2"], &["c3"]);
    let good = asks(" Morning ", &["@c1", "c2", "c1"], true);
    let saved = group.saves(&good).unwrap();
    assert_eq!((saved.routine.name.as_str(), saved.routine.members), ("Morning", vec!["c1".into(), "c2".into()]));
    let (board, project) = (&group.board, &group.project);
    for name in ["chief", "lead", "c1"] {
        let caller = group.who(name);
        not_allowed(board.routine_runs(&caller, project, saved.id, None, None));
        not_allowed(board.routine_preview(&caller, &good.schedule));
        not_allowed(board.routine_save(&caller, project, None, &good));
        not_allowed(board.routine_set_enabled(&caller, project, saved.id, false));
        not_allowed(board.routine_remove(&caller, project, saved.id));
        not_allowed(board.routine_run_now(&caller, project, saved.id));
    }
    let why = |change: fn(&mut RoutineSpec)| {
        let mut asked = asks("Morning", &["c1", "c2"], true);
        change(&mut asked);
        refusal(group.saves(&asked))
    };
    assert!(why(|one| one.name = " ".into()).contains("name is one line"));
    assert!(why(|one| one.name = "Two\nlines".into()).contains("name is one line"));
    assert!(why(|one| one.prompt = "\n".into()).contains("say what the routine asks"));
    assert!(why(|one| one.timeout_minutes = 4).contains("5 to 240 minutes"));
    assert!(why(|one| one.timeout_minutes = 241).contains("5 to 240 minutes"));
    assert!(why(|one| one.schedule.days.clear()).contains("one day of the week"));
    assert!(why(|one| one.schedule.timezone = "Etc/Unknown".into()).contains("no time zone"));
    for other in ["chief", "lead", "nobody"] {
        let asked = asks("Morning", &["c1", other], false);
        assert!(refusal(group.saves(&asked)).contains(&format!("@{other} is none")), "{other}");
    }
    assert!(why(|one| one.members.clear()).contains("at least one Counsel"));
    assert!(why(|one| one.members.truncate(1)).contains("at least two Counsels"));
    board.member_remove(&YOU, project, "lead").unwrap();
    assert!(why(|_| ()).contains("no Consensus Coordinator"));
    for id in [saved.id + 1, 0] {
        assert!(matches!(board.routine_run_now(&YOU, project, id), Err(BoardError::NotFound(_))));
    }
    assert_eq!(board.routine_preview(&YOU, &good.schedule).unwrap(), [EIGHT, EIGHT + DAY, EIGHT + 2 * DAY]);
}
