//! Project Routines over a host: whom a run wakes in a paused project, what closing, resuming and a
//! restart do to it, and when a pass looks again. When a routine runs and what comes of it are the
//! engine's (`cf_engine`'s `consensus_rounds::routines` tests).

use cf_proto::{RoutineRunState as Ran, RoutineRunView, RoutineSchedule, RoutineSpec, RoutineWeekday};

use super::blocks::quota_at;
use super::projects::project_task;
use super::recovery::unread_in;
use super::teardown::{record_steps, steps_in, Stand};
use super::*;

const MINUTE: u64 = 60_000;
/// The first time a routine of these tests runs: 08:00 of the day the clock begins on.
const EIGHT: u64 = 8 * HOUR_MS;
const DAY: u64 = 24 * HOUR_MS;

/// Runs until it is ended; "gone" is not installed.
struct Waits(&'static str);

impl Harness for Waits {
    fn id(&self) -> &'static str {
        self.0
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let program = if self.0 == "gone" { "cf4-test-not-installed" } else { "/bin/cat" };
        LaunchSpec { program: program.to_owned(), ..MockHarness(self.0).launch(member) }
    }
}

/// Every day at 08:00, waiting 45 minutes.
pub(super) fn daily(name: &str, members: &[&str], coordinated: bool) -> RoutineSpec {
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

fn opened(dir: &Path, clock: &Arc<ManualClock>) -> Arc<BoardRuntime> {
    let harnesses: Vec<Arc<dyn Harness>> =
        vec![Arc::new(Waits("waits")), Arc::new(Waits("gone")), Arc::new(Stand::default())];
    file_runtime_with(dir, Arc::clone(clock), harnesses).0
}

/// The project `p` as a host that was started again has it: paused, with nothing running. Its Chief and
/// `w1`, in the middle of a task, each have mail; so does the Coordinator, `lead`.
struct Office {
    rt: Arc<BoardRuntime>,
    clock: Arc<ManualClock>,
    project: cf_ledger::Project,
    tmp: tempfile::TempDir,
}

impl Drop for Office {
    fn drop(&mut self) {
        self.ends();
    }
}

impl Office {
    /// With `counsels` in its team, each on `waits`.
    fn new(counsels: &[&str]) -> Self {
        Self::on(&counsels.iter().map(|name| (*name, "waits")).collect::<Vec<_>>())
    }

    /// With each Counsel on a harness of its own.
    fn on(counsels: &[(&str, &str)]) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let rt = opened(tmp.path(), &clock);
        let project = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "waits", None);
        unread_in(&rt, &project, PaneKey::own(chief.id));
        let w1 = member_on(&rt, &project, "w1", MemberRole::Worker, "waits", None);
        unread_in(&rt, &project, routed_task_on(&rt, &project, &w1));
        for (name, harness) in counsels {
            let member = member_on(&rt, &project, name, MemberRole::Counsel, harness, None);
            if *name == "lead" {
                rt.board.ledger().member_set_consensus(member.id, true, false).unwrap();
                unread_in(&rt, &project, PaneKey::own(member.id));
            }
        }
        let mut office = Self { rt, clock, project, tmp };
        office.restarts();
        office
    }

    /// The host ends as one that is asked to, and its terminals with it.
    fn ends(&self) {
        self.rt.closing();
        self.rt.panes.kill_all();
        self.rt.closed();
    }

    fn restarts(&mut self) {
        self.ends();
        self.rt = opened(self.tmp.path(), &self.clock);
    }

    fn person(&self, call: BoardCall) -> BoardReply {
        self.rt.handle(None, Some("p"), None, None, call).unwrap()
    }

    /// A routine for every day at 08:00, waiting 45 minutes.
    fn saves(&self, name: &str, members: &[&str], coordinated: bool) -> i64 {
        self.saves_as(daily(name, members, coordinated))
    }

    fn saves_as(&self, routine: RoutineSpec) -> i64 {
        match self.person(BoardCall::RoutineSave { id: None, routine }) {
            BoardReply::Routine { routine } => routine.id,
            other => panic!("expected a routine, got {other:?}"),
        }
    }

    /// Its runs, the last first.
    fn runs(&self, id: i64) -> Vec<RoutineRunView> {
        match self.person(BoardCall::RoutineRuns { id, before: None, limit: None }) {
            BoardReply::RoutineRuns { runs, .. } => runs,
            other => panic!("expected its runs, got {other:?}"),
        }
    }

    fn states(&self, id: i64) -> Vec<Ran> {
        self.runs(id).into_iter().map(|run| run.state).collect()
    }

    /// It is `at_ms`, and the computer was awake until then: a pass is made.
    fn comes_to(&self, at_ms: u64) {
        self.clock.advance(at_ms - self.rt.board.now());
        // The time it was awake did not go on with this clock.
        *self.rt.seen_to_begin_ms.lock().unwrap() = self.rt.wall_now().saturating_sub_ms(self.rt.awake_ms());
        self.rt.deliver();
    }

    fn member(&self, name: &str) -> Member {
        self.rt.board.ledger().member_by_name(self.project.id, name).unwrap().unwrap()
    }

    /// Whose terminals run, by name.
    fn running(&self) -> Vec<String> {
        let live: HashSet<i64> =
            self.rt.slots().iter().filter(|(_, slot)| slot.live.is_some()).map(|(key, _)| key.member).collect();
        let team = self.rt.board.ledger().members(self.project.id).unwrap();
        let mut names: Vec<String> =
            team.into_iter().filter(|one| live.contains(&one.id)).map(|one| one.name).collect();
        names.sort_unstable();
        names
    }

    /// The pane `name` runs in, and the pass of its calls.
    fn terminal(&self, name: &str) -> (String, String) {
        let key = PaneKey::own(self.member(name).id);
        let slots = self.rt.slots();
        let live = slots.get(&key).and_then(|slot| slot.live.as_ref()).unwrap_or_else(|| panic!("{name} does not run"));
        (live.pane_id.clone(), live.grant.clone())
    }

    fn reports(&self, name: &str, state: ProgramState) {
        let key = PaneKey::own(self.member(name).id);
        if let Some(end) = self.rt.record_report(key, &self.terminal(name).0, Some((state, None))) {
            self.rt.turn_ended_as_known(end, None, None, None);
        }
    }

    fn call(&self, name: &str, call: BoardCall) -> BoardReply {
        self.rt.handle(Some(&self.terminal(name).1), Some("p"), None, None, call).unwrap()
    }

    /// `name` begins a turn and reads its inbox in it.
    fn reads(&self, name: &str) -> String {
        self.reports(name, ProgramState::Working);
        let BoardReply::Inbox { messages, .. } = self.call(name, BoardCall::Inbox) else { panic!("no inbox") };
        messages.into_iter().map(|message| message.body).collect::<Vec<_>>().join("\n")
    }

    /// `name` reads what it is asked and does `then`, and a pass is made.
    fn answers(&self, name: &str, then: BoardCall) -> String {
        let read = self.reads(name);
        self.call(name, then);
        self.reports(name, ProgramState::Done);
        self.rt.deliver();
        read
    }

    fn replies(&self, name: &str) {
        let read = self.answers(name, BoardCall::ConsensusReply { round: None, body: format!("{name}'s view") });
        assert!(read.contains("What of "), "{read}");
    }

    fn failed_starts(&self, name: &str) -> u32 {
        self.rt.slots()[&PaneKey::own(self.member(name).id)].failed_starts
    }

    fn closed_at(&self) -> Option<u64> {
        self.rt.board.ledger().project(self.project.id).unwrap().unwrap().closed_at_ms
    }

    /// What came to the person's Inbox since it was last read.
    fn brought(&self) -> String {
        let BoardReply::Inbox { messages, .. } = self.person(BoardCall::Inbox) else { panic!("no inbox") };
        messages.into_iter().map(|message| message.body).collect::<Vec<_>>().join("\n")
    }

    /// How long the host sleeps after a pass, in seconds; none where only an event wakes it.
    fn sleeps(&self) -> Option<u64> {
        let now = Instant::now();
        let until = self.rt.next_delivery_deadline(self.rt.uptime_ms(), now)?;
        Some((until - now).as_secs_f64().round() as u64)
    }
}

/// The rest of the team stays closed, whatever waits for it; the Coordinator comes with the last reply,
/// and not for its own mail before. Whoever was woken stays open once the run is over.
#[tokio::test]
async fn a_due_routine_wakes_whom_it_asks_in_a_paused_project_and_nobody_else() {
    let office = Office::new(&["lead", "c1", "c2", "c3"]);
    let id = office.saves("Morning", &["c1", "c2", "c3"], true);
    office.person(BoardCall::MemberStop { name: "c3".to_owned() });
    office.rt.deliver();
    assert_eq!(office.running(), [""; 0]);

    office.comes_to(EIGHT);
    assert_eq!(office.running(), ["c1", "c2"]);
    assert!(office.rt.is_paused(office.project.id));
    let BoardReply::Board { board } = office.person(BoardCall::Show { tasks: None }) else { panic!("no board") };
    let paused: Vec<&str> = board
        .members
        .iter()
        .filter(|one| one.off == Some(cf_proto::Off::Paused))
        .map(|one| one.name.as_str())
        .collect();
    assert_eq!(paused, ["chief", "w1", "lead"]);

    office.replies("c1");
    assert_eq!(office.running(), ["c1", "c2"]);
    office.replies("c2");
    assert_eq!(office.running(), ["c1", "c2", "lead"]);
    assert_eq!(office.reads("lead"), "go on", "its own mail came first");
    office.reports("lead", ProgramState::Done);
    let close = BoardCall::ConsensusClose { round: None, synthesis: Some("So it is.".to_owned()) };
    assert!(office.answers("lead", close).contains("c2's view"));

    assert_eq!(office.states(id), [Ran::Done]);
    assert!(office.brought().contains("So it is."));
    assert!(office.rt.paused().awake.is_empty());
    office.rt.deliver();
    assert_eq!(office.running(), ["c1", "c2", "lead"]);
}

/// An update closes the open projects and resumes them, which would start a whole team where a routine
/// woke one Counsel: that project is not one of them. The person's Resume starts the others beside it.
#[tokio::test]
async fn a_project_with_a_woken_counsel_is_not_open_until_the_person_resumes_it() {
    let office = Office::new(&["c1"]);
    office.saves("Morning", &["c1"], false);
    office.comes_to(EIGHT);
    office.reads("c1");
    let ready = office.rt.update_readiness().unwrap();
    assert!(ready.open_projects.is_empty(), "{ready:?}");
    assert_eq!((ready.active_turns, ready.blockers[0].member.as_str()), (1, "c1"), "an update waits for its turn");

    let before = office.terminal("c1");
    let BoardReply::ProjectResumed { started, not_started, .. } = office.person(BoardCall::ProjectResume) else {
        panic!("not resumed")
    };
    assert_eq!((started, not_started), (["chief", "w1", "c1"].map(str::to_owned).to_vec(), Vec::new()));
    assert_eq!(office.running(), ["c1", "chief", "w1"]);
    assert_eq!(office.terminal("c1"), before, "it runs on where it was");
    assert_eq!(office.rt.update_readiness().unwrap().open_projects, ["p"]);
}

/// Closed by the person, a project's run ends and none begins, over a restart and an archive, until the
/// person resumes it. A time that passed shortly before is run then.
#[tokio::test]
async fn a_closed_projects_routines_rest_until_it_is_resumed() {
    let mut office = Office::new(&["c1"]);
    let id = office.saves("Morning", &["c1"], false);
    office.comes_to(EIGHT);
    unread_in(&office.rt, &office.project, PaneKey::own(office.member("c1").id));
    let BoardReply::ProjectClosed { project, ended, all_ended: true } = office.person(BoardCall::ProjectClose) else {
        panic!("not closed")
    };
    assert!(project.closed && project.paused);
    assert_eq!((ended, office.closed_at()), (vec!["c1".to_owned()], Some(EIGHT)));
    assert_eq!(office.runs(id)[0].note.as_deref(), Some("Cancelled: the project was closed."));
    office.rt.deliver();
    assert_eq!((office.running(), office.sleeps()), (Vec::new(), None));

    office.restarts();
    office.person(BoardCall::ProjectArchive);
    office.person(BoardCall::ProjectRestore);
    assert_eq!(office.closed_at(), Some(EIGHT));
    office.comes_to(EIGHT + DAY + 20 * MINUTE);
    assert_eq!((office.running(), office.states(id)), (Vec::new(), vec![Ran::Cancelled]));

    let BoardReply::ProjectResumed { project, .. } = office.person(BoardCall::ProjectResume) else {
        panic!("not resumed")
    };
    assert!(!project.closed && !project.paused);
    office.rt.deliver();
    let run = &office.runs(id)[0];
    assert_eq!((run.state, run.slot_at_ms), (Ran::Running, Some(EIGHT + DAY)));
}

/// Where a resumed project's work cannot be given out, it is not resumed: closed as before, its routines
/// rest on.
#[tokio::test]
async fn a_project_that_could_not_be_resumed_is_closed_still() {
    let office = Office::new(&["c1"]);
    office.saves("Morning", &["c1"], false);
    office.person(BoardCall::ProjectClose);
    member_on(&office.rt, &office.project, "w2", MemberRole::Worker, "waits", None);
    office.person(project_task("Next", None));
    let store = rusqlite::Connection::open(office.tmp.path().join("board.sqlite3")).unwrap();
    store
        .execute_batch("CREATE TRIGGER stuck BEFORE UPDATE ON tasks BEGIN SELECT RAISE(ABORT, 'injected'); END;")
        .unwrap();
    assert!(office.rt.handle(None, Some("p"), None, None, BoardCall::ProjectResume).is_err());
    assert_eq!((office.closed_at(), office.rt.is_paused(office.project.id)), (Some(NOW), true));
    assert_eq!(office.sleeps(), None);

    store.execute_batch("DROP TRIGGER stuck").unwrap();
    office.person(BoardCall::ProjectResume);
    assert_eq!((office.closed_at(), office.rt.is_paused(office.project.id)), (None, false));
}

/// Archived without being closed before, a project is closed with its run, and stays so once restored.
#[tokio::test]
async fn an_archived_project_is_closed_once_it_is_restored() {
    let mut office = Office::new(&["c1"]);
    let id = office.saves("Morning", &["c1"], false);
    office.comes_to(EIGHT);
    // Nothing of a paused project runs after a restart until a pass is made.
    office.restarts();
    office.person(BoardCall::ProjectArchive);
    office.rt.deliver();
    assert_eq!((office.running(), office.states(id)), (Vec::new(), vec![Ran::Cancelled]));
    let BoardReply::ProjectRestored { project } = office.person(BoardCall::ProjectRestore) else {
        panic!("not restored")
    };
    assert!(project.closed && office.closed_at() == Some(EIGHT));
}

/// The host ends after a Counsel read what it is asked: the next one brings it the same once more, and
/// begins no second run for that time.
#[tokio::test]
async fn a_restart_in_the_middle_of_a_run_asks_again_once() {
    let mut office = Office::new(&["c1"]);
    let id = office.saves("Morning", &["c1"], false);
    office.comes_to(EIGHT);
    let asked = office.reads("c1");
    let waiting = |office: &Office| office.rt.board.ledger().unread_for_member(office.member("c1").id).unwrap().len();
    assert_eq!(waiting(&office), 0);

    for _ in 0..2 {
        office.restarts();
        assert_eq!((waiting(&office), office.states(id)), (1, vec![Ran::Running]));
    }
    office.rt.deliver();
    assert_eq!(office.running(), ["c1"]);
    let again = office.answers("c1", BoardCall::ConsensusReply { round: None, body: "All is well.".to_owned() });
    assert_eq!(again, asked);

    office.restarts();
    office.rt.deliver();
    assert_eq!((office.running(), office.states(id)), (Vec::new(), vec![Ran::Done]));
    assert!(office.brought().contains("All is well."));
}

/// A run whose time ran out while no host ran is over as the next one opens: nobody is woken for it.
#[tokio::test]
async fn a_run_that_no_host_saw_to_in_time_is_over_as_one_opens() {
    let mut office = Office::new(&["c1"]);
    let id = office.saves("Morning", &["c1"], false);
    office.comes_to(EIGHT);
    office.ends();
    office.clock.advance(45 * MINUTE);
    office.restarts();
    assert_eq!(office.states(id), [Ran::NoReply]);
    office.rt.deliver();
    assert_eq!(office.running(), [""; 0]);
    assert!(office.brought().contains("No reply from @c1: it did not reply in time."));
}

/// The computer slept for hours in the middle of a run, and its agents with it: they have as long to
/// reply as before. Awake that long, they are waited for no more.
#[tokio::test]
async fn a_run_waits_out_a_sleep_of_the_computer() {
    let office = Office::new(&["c1"]);
    let id = office.saves("Morning", &["c1"], false);
    office.comes_to(EIGHT);
    office.clock.advance(3 * HOUR_MS);
    office.rt.deliver();
    assert_eq!(office.states(id), [Ran::Running]);
    office.comes_to(EIGHT + 3 * HOUR_MS + 44 * MINUTE);
    assert_eq!(office.states(id), [Ran::Running]);
    office.comes_to(EIGHT + 3 * HOUR_MS + 46 * MINUTE);
    assert_eq!(office.states(id), [Ran::NoReply]);
}

/// Two routines of a project at one time run one after the other, in the one terminal; one that has to
/// wait for more than half an hour is missed, once.
#[tokio::test]
async fn two_routines_due_at_once_run_one_after_the_other() {
    let office = Office::new(&["c1"]);
    let [first, second] = ["First", "Second"].map(|name| office.saves(name, &["c1"], false));
    office.comes_to(EIGHT);
    assert_eq!((office.states(first), office.states(second)), (vec![Ran::Running], Vec::new()));
    let terminal = office.terminal("c1");
    office.replies("c1");
    assert_eq!((office.states(first), office.states(second)), (vec![Ran::Done], vec![Ran::Running]));
    office.replies("c1");
    assert_eq!((office.states(second), office.terminal("c1")), (vec![Ran::Done], terminal));

    office.comes_to(EIGHT + 3 * DAY);
    office.comes_to(EIGHT + 3 * DAY + 31 * MINUTE);
    assert_eq!(office.states(first), [Ran::Running, Ran::Done]);
    assert_eq!(office.states(second), [Ran::Missed, Ran::Done]);
}

/// A pass looks again as the next thing is due, within a second to a minute. With no routine that is on
/// and none that runs, the host sleeps until something happens.
#[tokio::test]
async fn the_host_looks_again_within_a_minute_while_a_routine_is_on() {
    let office = Office::new(&["c1"]);
    assert_eq!(office.sleeps(), None);
    let id = office.saves("Morning", &["c1"], false);
    assert_eq!(office.sleeps(), Some(60));
    office.clock.advance(EIGHT - 20_000 - office.rt.board.now());
    assert_eq!(office.sleeps(), Some(20));
    office.clock.advance(HOUR_MS);
    assert_eq!(office.sleeps(), Some(1), "past already, and seen to by no pass yet");

    office.person(BoardCall::RoutineSetEnabled { id, enabled: false });
    assert_eq!(office.sleeps(), None);
    office.person(BoardCall::RoutineRunNow { id });
    assert!(office.sleeps().is_some_and(|wait| (1..=60).contains(&wait)), "it runs, though it is off");
    office.person(BoardCall::RoutineRemove { id });
    assert_eq!(office.sleeps(), None);
}

/// A draft wakes nobody: the project stays paused with nothing running but its author, and the host
/// has nothing to look at until the person turns it on.
#[tokio::test]
async fn a_draft_starts_nothing_in_a_paused_project() {
    let office = Office::new(&["lead", "c1", "c2"]);
    let id = office.saves("Morning", &["c1"], false);
    office.comes_to(EIGHT);
    office.replies("c1");
    assert_eq!(office.running(), ["c1"]);
    office.person(BoardCall::RoutineSetEnabled { id, enabled: false });
    let mut routine = daily("Drafted", &["c1", "c2"], true);
    routine.schedule.times = vec!["08:01".to_owned()];
    let BoardReply::Routine { routine: drafted } = office.call("c1", BoardCall::RoutineDraft { routine }) else {
        panic!("not drafted")
    };
    assert!(!drafted.routine.enabled && office.brought().contains("Routine draft \"Drafted\""));
    office.rt.deliver();
    office.comes_to(EIGHT + 5 * MINUTE);
    assert_eq!((office.running(), office.states(drafted.id)), (vec!["c1".to_owned()], Vec::new()));
    assert!(office.rt.is_paused(office.project.id) && office.rt.paused().awake.is_empty());
    assert_eq!(office.rt.next_routine_look(), None);

    office.person(BoardCall::RoutineSetEnabled { id: drafted.id, enabled: true });
    office.comes_to(EIGHT + DAY + MINUTE);
    assert_eq!((office.running(), office.states(drafted.id)), (vec!["c1".into(), "c2".into()], vec![Ran::Running]));
}

/// One on demand wakes nobody by the clock, and gives the host nothing to look at. Run by hand, it wakes
/// whom it asks in a paused project as any other does. It cannot be turned on.
#[tokio::test]
async fn a_routine_on_demand_wakes_its_counsels_only_as_it_is_run_by_hand() {
    let office = Office::new(&["lead", "c1", "c2", "c3"]);
    let on_demand =
        RoutineSpec { schedule: RoutineSchedule::on_demand(), enabled: false, ..daily("Audit", &["c1", "c2"], true) };
    let id = office.saves_as(on_demand);
    for day in 0..2 {
        office.comes_to(EIGHT + day * DAY);
        assert_eq!((office.running(), office.states(id), office.sleeps()), (Vec::new(), Vec::new(), None));
    }
    let turned_on =
        office.rt.handle(None, Some("p"), None, None, BoardCall::RoutineSetEnabled { id, enabled: true }).unwrap_err();
    assert!(turned_on.to_string().contains("an on-demand routine has no schedule"), "{turned_on}");

    assert!(office.rt.is_paused(office.project.id));
    office.person(BoardCall::RoutineRunNow { id });
    office.rt.deliver();
    assert_eq!(office.running(), ["c1", "c2"]);
    office.replies("c1");
    office.replies("c2");
    assert_eq!(office.running(), ["c1", "c2", "lead"]);
    office.reads("lead");
    office.reports("lead", ProgramState::Done);
    office.answers("lead", BoardCall::ConsensusClose { round: None, synthesis: Some("So it is.".to_owned()) });
    let run = &office.runs(id)[0];
    assert_eq!((run.state, run.slot_at_ms, run.answered), (Ran::Done, None, 2));
    assert!(office.brought().contains("So it is."));

    office.comes_to(EIGHT + 2 * DAY);
    assert_eq!((office.states(id), office.rt.next_routine_look()), (vec![Ran::Done], None));
    assert!(office.rt.is_paused(office.project.id));
}

/// A Counsel whose terminal does not start is tried twice and then not waited for; the person is told
/// and shown why. The next routine that asks it tries again.
#[tokio::test]
async fn a_terminal_that_does_not_start_holds_no_run_back() {
    let office = Office::on(&[("c1", "gone")]);
    let ids = ["First", "Second"].map(|name| office.saves(name, &["c1"], false));
    office.comes_to(EIGHT);
    for id in ids {
        assert_eq!((office.states(id), office.failed_starts("c1")), (vec![Ran::Running], 1));
        office.rt.deliver();
        assert_eq!((office.states(id), office.failed_starts("c1")), (vec![Ran::Running], 2));
        let BoardReply::Board { board } = office.person(BoardCall::Show { tasks: None }) else { panic!("no board") };
        let c1 = board.members.iter().find(|one| one.name == "c1").unwrap();
        assert!(c1.off == Some(cf_proto::Off::Ended) && c1.held.is_some(), "{c1:?}");
        assert!(office.brought().contains("c1"));
        office.rt.deliver();
        assert_eq!(office.states(id), [Ran::NoReply]);
        let note = office.runs(id)[0].note.clone().unwrap();
        assert!(note.starts_with("No reply from @c1: its terminal did not start ("), "{note}");
    }
}

/// So it is with the Coordinator, each time the replies are in: the reports come as they are.
#[tokio::test]
async fn a_coordinator_that_does_not_start_is_tried_again_with_the_next_replies() {
    let office = Office::on(&[("lead", "gone"), ("c1", "waits"), ("c2", "waits")]);
    let id = office.saves("Morning", &["c1", "c2"], true);
    for day in 0..2 {
        office.comes_to(EIGHT + day * DAY);
        office.replies("c1");
        office.replies("c2");
        assert_eq!((office.states(id)[0], office.failed_starts("lead")), (Ran::Running, 1), "day {day}");
        office.rt.deliver();
        office.rt.deliver();
        assert_eq!((office.states(id)[0], office.failed_starts("lead")), (Ran::Done, 2), "day {day}");
        let brought = office.brought();
        assert!(brought.contains("brought no synthesis: its terminal did not start ("), "{brought}");
        assert!(brought.contains("c2's view"), "{brought}");
    }
    assert_eq!(office.running(), ["c1", "c2"]);
}

/// The first prompt of a woken Counsel whose harness has the board's own connection is written, and not
/// where the run was over before it.
#[tokio::test]
async fn a_woken_counsel_is_given_its_first_prompt() {
    for over in [false, true] {
        let office = Office::on(&[("c1", "stand")]);
        let id = office.saves("Morning", &["c1"], false);
        office.comes_to(EIGHT);
        let key = PaneKey::own(office.member("c1").id);
        record_steps(&office.rt, key);
        unread_in(&office.rt, &office.project, key);
        if over {
            office.person(BoardCall::RoutineRemove { id });
        }
        office.rt.deliver();
        assert_eq!(steps_in(&office.rt, key).is_empty(), over);
    }
}

/// A woken Counsel's terminal is ended and started again where any other is: for a change of what it
/// runs on, once it is at rest, and out of an error with something left to read.
#[tokio::test]
async fn a_woken_counsels_terminal_is_seen_to_as_any() {
    let office = Office::on(&[("c1", "stand")]);
    let rt = &office.rt;
    office.saves("Morning", &["c1"], false);
    office.comes_to(EIGHT);
    let c1 = office.member("c1");
    let key = PaneKey::own(c1.id);
    assert!(rt.may_recover(&c1, key));

    let (first, _) = office.terminal("c1");
    office.reports("c1", ProgramState::Idle);
    office.person(BoardCall::MemberChange {
        name: "c1".to_owned(),
        new_name: None,
        harness: "stand".to_owned(),
        model: Some("m-2".to_owned()),
        effort: None,
        read: None,
        args: Vec::new(),
    });
    rt.change_at_rest(c1.id);
    let (second, _) = office.terminal("c1");
    assert_ne!(first, second);

    office.reports("c1", ProgramState::Error);
    rt.quota_recovery_now(c1.id);
    assert_eq!(rt.quota_recoveries_due(), [(key, second.clone())]);
    assert!(rt.recover_after_quota_rest(key, &second));
    rt.deliver();
    assert_ne!(office.terminal("c1").0, second);
    assert_eq!(office.running(), ["c1"]);
}

/// A woken Counsel is switched as in an open project, and goes on with what the routine asks. One that
/// is not waited for is switched too, and started once the project is resumed.
#[tokio::test]
async fn a_woken_counsel_is_switched_in_its_paused_project() {
    use cf_proto::SwitchStart::{HandoverQueued, NotStarted, Spawned};

    for skip_history in [false, true] {
        let office = Office::on(&[("c1", "stand"), ("c2", "stand")]);
        let id = office.saves("Morning", &["c1"], false);
        office.comes_to(EIGHT);
        let (before, _) = office.terminal("c1");
        let switches = |name: &str| {
            let switch = BoardCall::MemberSwitch {
                name: name.to_owned(),
                harness: "waits".to_owned(),
                model: None,
                effort: None,
                read: None,
                now: true,
                skip_history,
            };
            match office.person(switch) {
                BoardReply::MemberSwitched { start: Some(start), .. } => start,
                other => panic!("not switched: {other:?}"),
            }
        };
        assert_eq!(switches("c1"), if skip_history { Spawned } else { HandoverQueued });
        assert_eq!(switches("c2"), NotStarted { why: "project is paused".to_owned() });
        office.rt.deliver();
        assert_ne!(office.terminal("c1").0, before);
        assert_eq!((office.running(), office.states(id)), (vec!["c1".to_owned()], vec![Ran::Running]));
        if !skip_history {
            // The hand-over has a turn of its own.
            assert!(office.reads("c1").contains("The user switched Counsel @c1"));
            office.reports("c1", ProgramState::Done);
            office.rt.deliver();
        }
        office.replies("c1");
        assert_eq!(office.states(id), [Ran::Done]);
    }
}

/// While a routine waits for it, a woken Counsel may use the computer and hears what came of a sign-in
/// it asked for. The rest of its paused project hears nothing, and neither does it once the run is over.
#[tokio::test]
async fn a_woken_counsel_may_use_the_computer_and_hears_of_its_sign_in() {
    use crate::browser::auth::{LoginResolution, PendingLoginRequest, PendingLoginRequester};
    use cf_proto::{CapabilityMode, HarnessEffectiveIntegration};

    let office = Office::new(&["c1"]);
    let rt = &office.rt;
    office.saves("Morning", &["c1"], false);
    office.comes_to(EIGHT);
    let incarnation = rt.lookup_live_project_incarnation(&office.project).unwrap();
    let hears = |name: &str| {
        let member = office.member(name);
        let notifier = BoardLoginNotifier {
            board: Arc::downgrade(&rt.board),
            turn: Arc::clone(&rt.turn),
            paused: Arc::clone(&rt.paused),
            project_incarnations: Arc::clone(&rt.project_incarnations),
            closing: Arc::clone(&rt.closing),
            wake: Arc::clone(&rt.wake),
            changed: rt.changed.clone(),
            changes: Arc::clone(&rt.changes),
        };
        let requester = PendingLoginRequester {
            project_id: office.project.id,
            project_incarnation: incarnation,
            project_slug: "p".to_owned(),
            member_id: Some(member.id),
            member_name: name.to_owned(),
            task_id: None,
            reason: "to read".to_owned(),
            url: "https://example.com".to_owned(),
        };
        let request = PendingLoginRequest {
            id: "l-1".to_owned(),
            origin: "https://example.com".to_owned(),
            requesters: vec![requester],
            created_at_ms: EIGHT,
            expires_at_ms: EIGHT,
            open_error: None,
        };
        let waiting = || rt.board.ledger().unread_for_member(member.id).unwrap().len();
        let before = waiting();
        notifier.notify(vec![request], LoginResolution::Expired);
        waiting() > before
    };
    assert_eq!((hears("c1"), hears("chief")), (true, false));

    let c1 = office.member("c1").id;
    let (pane, grant) = office.terminal("c1");
    let run_gen = rt.lookup_run_grant(&grant).unwrap().unwrap().run_gen;
    let program = rt.live_pane_pid_for_test(c1, None).unwrap();
    rt.host_capabilities_set(None, Some(CapabilityMode::ConsensFlow), None).unwrap();
    rt.set_launched_computer_for_test(c1, None, HarnessEffectiveIntegration::ConsensFlow);
    let uses_the_computer = || {
        rt.verify_desktop_peer_and_live_turn(
            office.project.id,
            "p",
            incarnation,
            c1,
            "c1",
            None,
            run_gen,
            &grant,
            program,
            Some(&pane),
            None,
        )
        .map(drop)
    };
    office.reads("c1");
    uses_the_computer().unwrap();
    office.call("c1", BoardCall::ConsensusReply { round: None, body: "All is well.".to_owned() });
    let refused = uses_the_computer().unwrap_err().to_string();
    assert!(refused.contains("closed or paused"), "{refused}");
    assert!(!hears("c1"));
}

/// What a Counsel's own harness says is heard of a woken one as of any: at its usage limit it is held,
/// and the run goes on without it.
#[tokio::test]
async fn a_woken_counsel_at_its_usage_limit_is_not_waited_for() {
    let office = Office::new(&["c1"]);
    let id = office.saves("Morning", &["c1"], false);
    office.comes_to(EIGHT);
    office.reads("c1");
    let key = PaneKey::own(office.member("c1").id);
    assert!(office.rt.on_refusal(key, &office.terminal("c1").0, &quota_at(EIGHT, None), |_| true));
    assert!(office.rt.board.ledger().member_block(key.member).unwrap().is_some());
    office.rt.deliver();
    let run = &office.runs(id)[0];
    assert_eq!((run.state, run.note.as_deref()), (Ran::NoReply, Some("No reply from @c1: it is at a usage limit.")));
    assert!(office.rt.is_member_paused(&office.member("c1")), "the run over, it waits for the person again");
}
