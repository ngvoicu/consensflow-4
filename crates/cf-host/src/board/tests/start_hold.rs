//! What holds a terminal back, over every combination of what may: whether the board starts it by
//! itself, what it shows of it, and what the person's own acts do all the same. Each combination is
//! checked against the rules as they are stated here, once for each place that decides:
//!
//! | | closed | woken | stopped | blocked | ending | switching | resting | gave up | reserved |
//! |---|---|---|---|---|---|---|---|---|---|
//! | started by the board | no | yes | no | no | no | no | no | no | yes |
//! | the person's Start | no | no | yes | no | no | on the new one | yes | yes | yes |
//! | the project's Resume | yes | yes | no | no | no | no | no | yes | yes |
//! | Try again | no | yes | no | only then | no | no | no | yes | yes |
//! | Try again, all or by the clock | no | no | no | only then | no | no | no | yes | yes |
//! | asked by a routine | yes | yes | no | no | yes | yes | no | yes | yes |
//! | given new work, a worker alone | no | | no | no | no | | no | yes | no |
//!
//! Closed is paused or archived: an archived project is not resumed, nor does a routine run in it.
//! Woken is a member of a paused project whom a routine waits for.
//!
//! Only what a caller, a reader or a delivery pass can see is asked, never how it is decided.

use cf_proto::{Availability, BlockAction, BoardLinkAction, MemberView, Off, SlotWait, TaskState};

use super::recovery::unread_in;
use super::*;
use crate::board::member_link::{LinkLoss, LinkState};

/// Why a terminal may be held back, besides its project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fact {
    /// The person stopped its member.
    Stopped,
    /// Its member's usage or credit is out, and nobody tried again.
    Blocked,
    /// The end of the terminal before is not confirmed.
    Ending,
    /// A Switch of its member waits. Only a standing seat has one.
    Switching,
    /// Its member rests for a while after an error.
    Resting,
    /// It failed to start as often as the board tries.
    GaveUp,
    /// The account its member runs on is over the threshold the person set for new work.
    Reserved,
}
use Fact::{Blocked, Ending, GaveUp, Reserved, Resting, Stopped, Switching};

const FACTS: [Fact; 7] = [Stopped, Blocked, Ending, Switching, Resting, GaveUp, Reserved];

/// Some of the [`FACTS`], together.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Facts(u8);

impl Facts {
    fn of(facts: &[Fact]) -> Self {
        Self(facts.iter().fold(0, |all, fact| all | 1 << *fact as u8))
    }

    fn every() -> impl Iterator<Item = Self> {
        (0..1 << FACTS.len()).map(Self)
    }

    fn has(self, fact: Fact) -> bool {
        self.0 & (1 << fact as u8) != 0
    }

    fn any(self, facts: &[Fact]) -> bool {
        facts.iter().any(|fact| self.has(*fact))
    }
}

impl std::fmt::Debug for Facts {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_set().entries(FACTS.iter().filter(|fact| self.has(**fact))).finish()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProjectIs {
    Open,
    Paused,
    /// Paused, with a routine that waits for each of its members.
    Woken,
    Archived,
}
use ProjectIs::{Archived, Open, Paused as Closed, Woken};

const PROJECTS: [ProjectIs; 4] = [Open, Closed, Woken, Archived];

impl ProjectIs {
    /// Whether the board may start its members by itself.
    fn lets_start(self) -> bool {
        matches!(self, Open | Woken)
    }
}

/// Every standing seat, and a worker in the middle of a task.
const SEATS: [&str; 4] = ["chief", "coordinator", "counsel", "worker"];

/// What a member runs on whose account is not measured.
const UNMEASURED: &str = "mock";
/// What one runs on that is over its threshold.
const OVER_THRESHOLD: &str = "claude";
/// What a waiting Switch changes a seat to.
const SWITCHED_TO: &str = "other";
/// The account [`OVER_THRESHOLD`] runs on.
const ACCOUNT: &str = "claude:sub:default";
const MINUTE_MS: u64 = 60_000;
const NOT_STARTED: &str = "harness not installed";

/// A member of a team that all of `facts` are so of, in a project that is `project`.
#[derive(Clone, Debug)]
struct Seat {
    project: ProjectIs,
    facts: Facts,
    slug: String,
    name: &'static str,
    key: PaneKey,
}

impl Seat {
    fn standing(&self) -> bool {
        self.name != "worker"
    }
}

struct Host {
    rt: Arc<BoardRuntime>,
    clock: Arc<ManualClock>,
    tmp: tempfile::TempDir,
}

impl Drop for Host {
    fn drop(&mut self) {
        self.rt.closing();
        self.rt.panes.kill_all();
    }
}

impl Host {
    /// Whose person set a threshold of 80% for new work on [`ACCOUNT`], which has used 95%.
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let reading = serde_json::json!([{
            "scope_key": ACCOUNT, "label": "Claude Code", "profile_label": null, "billing_mode": "subscription",
            "observed_at_ms": NOW,
            "windows": [{"id": "five_hour", "label": "5 hours", "usedPct": 95.0, "observed_at_ms": NOW}],
        }]);
        std::fs::write(tmp.path().join("claude-quota-cache.json"), reading.to_string()).unwrap();
        let clock = Arc::new(ManualClock::at(NOW));
        let harnesses = [UNMEASURED, OVER_THRESHOLD, SWITCHED_TO];
        let harnesses = harnesses.map(|id| Arc::new(MockHarness(id)) as Arc<dyn Harness>).to_vec();
        let rt = make_runtime_with(tmp.path(), Arc::clone(&clock), harnesses);
        let threshold =
            cf_proto::HostRequest::QuotaThresholdSet { scope_key: ACCOUNT.into(), enabled: true, threshold_pct: 80 };
        let cf_proto::HostResponse::QuotaStatus { view } = rt.quota_request(threshold) else { panic!("not set") };
        assert!(view.sources[0].at_threshold, "{view:?}");
        Self { rt, clock, tmp }
    }

    fn ledger(&self) -> &Ledger {
        self.rt.board.ledger()
    }

    /// A project with a member in each of `names`, and something for it to read in its terminal, of
    /// which nothing runs. All of `facts` are so of each: a worker has no Switch, so there is none
    /// where one is asked for.
    fn team(&self, project: ProjectIs, facts: Facts, names: &[&'static str]) -> Vec<Seat> {
        let slug = format!("{project:?}-{}", facts.0).to_lowercase();
        let row = project_of(&self.rt, self.tmp.path(), &slug);
        let harness = if facts.has(Reserved) { OVER_THRESHOLD } else { UNMEASURED };
        let mut seats = Vec::new();
        for &name in names.iter().filter(|name| **name != "worker" || !facts.has(Switching)) {
            let role = match name {
                "chief" => MemberRole::Chief,
                "worker" => MemberRole::Worker,
                _ => MemberRole::Counsel,
            };
            let member = member_on(&self.rt, &row, name, role, harness, None);
            if name == "coordinator" {
                self.ledger().member_set_consensus(member.id, true, false).unwrap();
            }
            let key =
                if role.takes_tasks() { routed_task_on(&self.rt, &row, &member) } else { PaneKey::own(member.id) };
            unread_in(&self.rt, &row, key);
            assert_eq!(self.rt.board.is_quota_reserved(&member), facts.has(Reserved));
            self.set(key, facts);
            seats.push(Seat { project, facts, slug: slug.clone(), name, key });
        }
        if project == Archived {
            self.ledger().project_set_archived(row.id, Some(NOW)).unwrap();
        }
        self.rt.set_paused(row.id, project != Open);
        if project == Woken {
            self.rt.paused().awake.extend(seats.iter().map(|seat| seat.key.member));
        }
        seats
    }

    fn set(&self, key: PaneKey, facts: Facts) {
        let ledger = self.ledger();
        if facts.has(Stopped) {
            ledger.member_set_stopped(key.member, true).unwrap();
        }
        if facts.has(Blocked) {
            block_on(ledger, key);
        }
        if facts.has(Ending) {
            self.ending(key);
        }
        if facts.has(Switching) {
            ledger.switch_set(key.member, &switch()).unwrap();
        }
        if facts.has(Resting) {
            self.rt.board.record_cooldown(key.member, NOW + HOUR_MS, REPEATED_ERRORS).unwrap();
        }
        if facts.has(GaveUp) {
            let mut slots = self.rt.slots();
            let slot = slots.entry(key).or_default();
            (slot.failed_starts, slot.start_error) = (START_TRIES, Some(NOT_STARTED.to_owned()));
        }
    }

    /// A run in `key` was to be ended, and the board did not see it end.
    fn ending(&self, key: PaneKey) {
        let ledger = self.ledger();
        let (pane_id, host_open) = (format!("before-{key:?}"), ledger.host_open());
        let run = cf_ledger::StopRun { member_id: key.member, task_id: key.task, pane_id, run_gen: 1, host_open };
        ledger.protect_stop(&run).unwrap();
    }

    /// Each of [`SEATS`] in every kind of project, with every combination that `of_interest` takes.
    fn every(&self, of_interest: impl Fn(Facts) -> bool) -> Vec<Seat> {
        let facts: Vec<Facts> = Facts::every().filter(|facts| of_interest(*facts)).collect();
        let teams = PROJECTS.iter().flat_map(|project| facts.iter().map(move |facts| (*project, *facts)));
        teams.flat_map(|(project, facts)| self.team(project, facts, &SEATS)).collect()
    }

    fn view(&self, seat: &Seat) -> MemberView {
        let member = self.ledger().member(seat.key.member).unwrap().unwrap();
        self.rt.member_view(&member, Viewer::Person).unwrap()
    }

    /// The person's `call` in the project of `seat`. Each looks anew whom a routine waits for.
    fn person(&self, seat: &Seat, call: BoardCall) -> Result<BoardReply, BoardError> {
        if seat.project == Woken {
            self.rt.paused().awake.insert(seat.key.member);
        }
        self.rt.handle(None, Some(&seat.slug), None, None, call)
    }

    /// What the board started in the terminal of `seat`, if it did. Its program ends by itself, which
    /// nothing here waits to hear of.
    fn started(&self, seat: &Seat) -> Option<String> {
        let live = self.rt.slots().get_mut(&seat.key)?.live.take()?;
        self.rt.panes.kill(&live.pane_id);
        Some(live.started_on.0)
    }
}

fn switch() -> cf_ledger::Switch {
    cf_ledger::Switch {
        harness: SWITCHED_TO.to_owned(),
        model: None,
        effort: None,
        model_name: None,
        asked_at_ms: NOW,
        skip_history: false,
    }
}

/// The harness `seat` runs on, as nothing but a Switch changes it.
fn own_harness(seat: &Seat) -> String {
    if seat.facts.has(Reserved) { OVER_THRESHOLD } else { UNMEASURED }.to_owned()
}

/// What the board says of `seat`, the first that applies: whether it can be given work, what its
/// terminal is off for, and why what waits there is not read.
fn shown(seat: &Seat) -> (&'static str, Option<Off>, Option<String>) {
    let has = |fact| seat.facts.has(fact);
    let held = |why: &str| Some(why.to_owned());
    let start = format!("stopped by you; start again with: cf4 team start {}", seat.name);
    let not_running = if has(GaveUp) { NOT_STARTED } else { "terminal has not started yet" };
    if has(Stopped) {
        ("stopped", Some(Off::Stopped), Some(start))
    } else if !seat.project.lets_start() {
        ("paused", Some(Off::Paused), None)
    } else if has(Blocked) {
        ("blocked", None, held(if has(Ending) { "Blocked until the previous terminal stops" } else { "Blocked" }))
    } else if has(Ending) {
        ("stopping", Some(Off::Ended), held(not_running))
    } else if has(Resting) {
        ("resting", None, held(not_running))
    } else {
        ("available", Some(if has(GaveUp) { Off::Ended } else { Off::Starting }), held(not_running))
    }
}

fn word(availability: &Availability) -> &'static str {
    match availability {
        Availability::Available => "available",
        Availability::Stopped => "stopped",
        Availability::Paused => "paused",
        Availability::Blocked { .. } => "blocked",
        Availability::Stopping { .. } => "stopping",
        Availability::Resting { .. } => "resting",
    }
}

/// Whether the held work of `seat` can be tried again.
fn retries(seat: &Seat) -> bool {
    seat.project.lets_start() && seat.facts.has(Blocked) && !seat.facts.any(&[Stopped, Ending, Switching, Resting])
}

#[tokio::test]
async fn every_combination_is_shown_as_the_first_that_applies_and_a_reservation_never_is() {
    let host = Host::new();
    for seat in host.every(|_| true) {
        let view = host.view(&seat);
        assert_eq!((word(&view.availability), view.off, view.held), shown(&seat), "{seat:?}");
        assert_eq!(view.pending_switch.is_some(), seat.facts.has(Switching), "{seat:?}");
        if let Availability::Blocked { actions, .. } = view.availability {
            let mut offered = Vec::new();
            if retries(&seat) {
                offered.extend([BlockAction::TryAgain, BlockAction::ScheduleRetry]);
            }
            if !seat.facts.any(&[Ending, Switching]) {
                offered.push(BlockAction::Switch);
            }
            if !seat.standing() {
                offered.push(BlockAction::Reassign);
            }
            assert_eq!(actions, offered, "{seat:?}");
        }
    }
}

#[tokio::test]
async fn the_board_starts_by_itself_only_what_nothing_holds_and_a_reservation_holds_nothing() {
    let host = Host::new();
    let mut started = 0;
    for seat in host.every(|_| true) {
        host.rt.start_for(seat.key);
        let held = seat.facts.any(&[Stopped, Blocked, Ending, Switching, Resting, GaveUp]);
        let starts = seat.project.lets_start() && !held;
        assert_eq!(host.started(&seat), starts.then(|| own_harness(&seat)), "{seat:?}");
        started += usize::from(starts);
    }
    // Each seat, in an open project and woken in a paused one, reserved and not.
    assert_eq!(started, SEATS.len() * 2 * 2);
}

/// Nothing waits for a member of an archived project, whatever this host still knows of a routine.
#[tokio::test]
async fn an_archived_project_starts_nobody_not_even_whom_a_routine_woke() {
    let host = Host::new();
    let team = host.team(Archived, Facts::of(&[]), &SEATS);
    host.rt.paused().awake.extend(team.iter().map(|seat| seat.key.member));
    for seat in &team {
        host.rt.start_for(seat.key);
        assert_eq!((host.started(seat), word(&host.view(seat).availability)), (None, "paused"), "{seat:?}");
    }
}

/// A pass does a waiting Switch first, once no end is awaited, in whatever project: a rest and a
/// spent start were of what the seat ran on before.
#[tokio::test]
async fn a_pass_starts_a_seat_on_what_its_waiting_switch_names_and_never_on_what_it_left() {
    let host = Host::new();
    let seats = host.every(|facts| facts.has(Switching) && !facts.has(Reserved));
    host.rt.deliver();
    for seat in seats {
        let starts = seat.project.lets_start() && !seat.facts.any(&[Stopped, Blocked, Ending]);
        assert_eq!(host.started(&seat), starts.then(|| SWITCHED_TO.to_owned()), "{seat:?}");
        assert_eq!(host.view(&seat).pending_switch.is_some(), seat.facts.has(Ending), "{seat:?}");
    }
}

/// The person's Start is of the member: it ends its Stop, its rest and its given up starts. One a
/// routine woke is refused like the rest of its paused project.
#[tokio::test]
async fn the_persons_start_crosses_a_stop_a_rest_and_a_spent_start_and_nothing_else() {
    let host = Host::new();
    for seat in host.every(|_| true) {
        let reply = host.person(&seat, BoardCall::MemberStart { name: seat.name.to_owned() });
        let has = |fact| seat.facts.has(fact);
        // A blocked member is let go of its Stop, and stays blocked.
        let accepted = seat.project == Open && !has(Ending) && (!has(Blocked) || has(Stopped));
        match reply {
            Ok(BoardReply::MemberStarted { member, failed }) => {
                assert!(accepted, "{seat:?}");
                assert_eq!((member.stopped, failed), (false, None), "{seat:?}");
            }
            other => assert!(!accepted && matches!(other, Err(BoardError::Refused(_))), "{seat:?}: {other:?}"),
        }
        let on = if has(Switching) { SWITCHED_TO.to_owned() } else { own_harness(&seat) };
        assert_eq!(host.started(&seat), (accepted && !has(Blocked)).then_some(on), "{seat:?}");
    }
}

/// Resuming a project starts whom nobody stopped, and says of each other why it did not.
#[tokio::test]
async fn a_resumed_project_starts_each_that_nothing_holds_and_names_the_others() {
    let host = Host::new();
    for project in [Closed, Woken, Archived] {
        for facts in Facts::every() {
            let team = host.team(project, facts, &SEATS);
            let reply = host.person(&team[0], BoardCall::ProjectResume);
            if project == Archived {
                assert!(matches!(reply, Err(BoardError::Refused(_))), "{facts:?}: {reply:?}");
                assert!(team.iter().all(|seat| host.started(seat).is_none()), "{facts:?}");
                continue;
            }
            let Ok(BoardReply::ProjectResumed { started, not_started, .. }) = reply else {
                panic!("{facts:?}: {reply:?}")
            };
            for seat in &team {
                let why = not_started.iter().find(|one| one.member == seat.name).map(|one| one.why.as_str());
                let expected = if facts.has(Stopped) {
                    None
                } else if facts.has(Ending) {
                    Some("could not be confirmed stopped")
                } else if facts.has(Blocked) {
                    Some("member is blocked")
                } else if facts.has(Switching) {
                    Some("waiting for its pending switch")
                } else {
                    // That it rests is not said: only that it did not start.
                    facts.has(Resting).then_some("")
                };
                let starts = !facts.has(Stopped) && expected.is_none();
                assert_eq!(why.is_some(), expected.is_some(), "{seat:?}: {why:?}");
                assert!(why.unwrap_or_default().contains(expected.unwrap_or_default()), "{seat:?}: {why:?}");
                assert_eq!(started.iter().any(|name| name == seat.name), starts, "{seat:?}");
                assert_eq!(host.started(seat), starts.then(|| own_harness(seat)), "{seat:?}");
            }
        }
    }
}

/// Try again starts exactly where it is offered, a start the board gave up on included.
#[tokio::test]
async fn held_work_is_tried_again_only_where_the_board_offers_it() {
    let host = Host::new();
    for seat in host.every(|facts| facts.has(Blocked)) {
        let call = retry_call(host.ledger(), seat.key.member);
        let BoardCall::MemberRetry { key, .. } = call else { unreachable!() };
        let reply = host.person(&seat, BoardCall::MemberRetry { name: seat.name.to_owned(), key });
        assert_eq!(reply.is_ok(), retries(&seat), "{seat:?}: {reply:?}");
        assert_eq!(host.started(&seat), retries(&seat).then(|| own_harness(&seat)), "{seat:?}");
    }
}

/// All of a project's held work at once waits for its Resume, whomever a routine woke, and so does a
/// retry that falls due.
#[tokio::test]
async fn held_work_is_tried_together_or_by_the_clock_only_in_an_open_project() {
    let host = Host::new();
    for project in PROJECTS {
        for facts in Facts::every().filter(|facts| facts.has(Blocked)) {
            let team = host.team(project, facts, &SEATS);
            let reply = host.person(&team[0], BoardCall::ProjectRetryQuota);
            let requested = team.iter().filter(|seat| retries(seat)).count();
            match reply {
                Ok(BoardReply::QuotaRetries { requested: tried }) => {
                    assert_eq!((project, tried as usize), (Open, requested), "{facts:?}");
                }
                other => assert!(project != Open && other.is_err(), "{project:?} {facts:?}: {other:?}"),
            }
            for seat in &team {
                let starts = project == Open && retries(seat);
                assert_eq!(host.started(seat), starts.then(|| own_harness(seat)), "{seat:?}");
            }
        }
    }
}

#[tokio::test]
async fn a_scheduled_retry_waits_for_its_project_to_be_resumed_though_a_routine_woke_its_member() {
    for project in [Open, Closed, Woken] {
        let host = Host::new();
        let seat = &host.team(Open, Facts::of(&[Blocked]), &["counsel"])[0];
        let BoardCall::MemberRetry { name, key } = retry_call(host.ledger(), seat.key.member) else { unreachable!() };
        host.person(seat, BoardCall::MemberRetrySchedule { name, key, at_ms: Some(NOW + MINUTE_MS) }).unwrap();
        let row = host.ledger().member(seat.key.member).unwrap().unwrap().project_id;
        host.rt.set_paused(row, project != Open);
        if project == Woken {
            host.rt.paused().awake.insert(seat.key.member);
        }
        host.rt.run_due_retries();
        assert_eq!(host.started(seat), None, "{project:?}: not due yet");
        host.clock.advance(MINUTE_MS);
        host.rt.run_due_retries();
        assert_eq!(host.started(seat), (project == Open).then(|| own_harness(seat)), "{project:?}");
    }
}

/// A terminal that runs is ended to be started again only where it then may be: for its lost board
/// link, as the board would start it; in its error, which the person's Try again asked for, also with
/// a Switch waiting (which is done in between) or its earlier starts spent.
#[tokio::test]
async fn a_running_terminal_is_started_again_only_where_the_board_may_start_it() {
    let host = Host::new();
    let seats = host.every(|_| true);
    let runs = |seat: &Seat, state: ProgramState, change: &dyn Fn(&mut TerminalSlot)| {
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
        telling.status(0, Some(state));
        let mut slots = host.rt.slots();
        let slot = slots.entry(seat.key).or_default();
        slot.live = Some(dummy_live_pane(&seat.slug, "rg-runs", telling));
        change(slot);
    };
    for seat in &seats {
        runs(seat, ProgramState::Idle, &|slot| {
            let mut link = MemberLink::pending(1, MemberRole::Worker, NOW_EPOCH);
            link.state = LinkState::Lost(LinkLoss::ConnectionClosed);
            slot.live.as_mut().unwrap().link = Some(link);
            slot.link_incident = Some(LinkIncident::new(text::BoardLinkNotice::Lost, NOW_EPOCH));
        });
        let links = host.view(seat).board_links.unwrap();
        let held = seat.facts.any(&[Stopped, Blocked, Ending, Switching, Resting, GaveUp]);
        let safe = seat.project.lets_start() && !held;
        let action = if safe { BoardLinkAction::BoardRestartsWhenSafe } else { BoardLinkAction::PersonInspect };
        assert_eq!(links.iter().map(|link| link.action).collect::<Vec<_>>(), [action], "{seat:?}");

        runs(seat, ProgramState::Error, &|slot| slot.live.as_mut().unwrap().quota_recover_now = true);
    }
    let due: HashSet<PaneKey> = host.rt.quota_recoveries_due().into_iter().map(|(key, _)| key).collect();
    for seat in &seats {
        let starts = seat.project.lets_start() && !seat.facts.any(&[Stopped, Blocked, Ending, Resting]);
        assert_eq!(due.contains(&seat.key) && host.rt.may_start_again(seat.key), starts, "{seat:?}");
    }
}

/// The threshold holds back new work alone, and only from who takes tasks: what a member holds goes
/// on. A spent start holds no work back.
#[tokio::test]
async fn new_work_waits_for_a_worker_that_is_held_and_says_for_what() {
    let host = Host::new();
    for project in [Open, Closed] {
        for facts in Facts::every().filter(|facts| !facts.has(Switching)) {
            let row = project_of(&host.rt, host.tmp.path(), &format!("{project:?}-{}", facts.0).to_lowercase());
            let harness = if facts.has(Reserved) { OVER_THRESHOLD } else { UNMEASURED };
            let worker = member_on(&host.rt, &row, "worker", MemberRole::Worker, harness, None);
            let own = PaneKey::own(worker.id);
            host.set(own, facts);
            // A stop of a task it holds no more is no longer its own: only what this host saw is.
            host.rt.slots().entry(own).or_default().ends_unconfirmed = facts.has(Ending);
            host.rt.set_paused(row.id, project != Open);

            let person = Caller::Person;
            let standard = Tier::Standard;
            host.rt.board.task_new_routed(&person, &row, "Build", "Build it.", MemberRole::Worker, standard).unwrap();
            let task = host.rt.view(&row, &person).unwrap().tasks.remove(0);
            let member = "worker".to_owned();
            let (state, wait) = if facts.has(Stopped) {
                (TaskState::Lined, Some(SlotWait::Stopped { member }))
            } else if project == Closed {
                (TaskState::Lined, None)
            } else if facts.has(Blocked) {
                (TaskState::Lined, Some(SlotWait::Blocked { member }))
            } else if facts.has(Ending) {
                (TaskState::Lined, Some(SlotWait::Busy { member, holding: Vec::new() }))
            } else if facts.has(Resting) {
                (TaskState::Lined, Some(SlotWait::Resting { member, until_ms: Some(NOW + HOUR_MS) }))
            } else if facts.has(Reserved) {
                (TaskState::Lined, Some(SlotWait::QuotaThreshold { member }))
            } else {
                (TaskState::Queued, None)
            };
            assert_eq!((task.state, task.slot_wait), (state, wait), "{project:?} {facts:?}");
        }
    }
}

/// One account over its threshold, and a team that is all on it: a worker with nothing to do is given
/// nothing new, while the Chief, the Coordinator, the Counsel and the worker in its task go on.
#[tokio::test]
async fn an_account_over_its_threshold_holds_no_standing_seat_and_no_work_under_way() {
    let host = Host::new();
    let team = host.team(Open, Facts::of(&[Reserved]), &SEATS);
    let row = host.ledger().project_by_slug(&team[0].slug).unwrap().unwrap();
    let spare = member_on(&host.rt, &row, "spare", MemberRole::Worker, OVER_THRESHOLD, None);
    let standard = Tier::Standard;
    let new = host
        .rt
        .board
        .task_new_routed(&Caller::Person, &row, "More", "Build more.", MemberRole::Worker, standard)
        .unwrap();
    host.rt.deliver();
    let new = host.ledger().task(new.id).unwrap().unwrap();
    assert_eq!((new.state, new.assignee), (TaskState::Lined, None));
    assert!(host.ledger().open_task_ids_of(spare.id).unwrap().is_empty());
    for seat in &team {
        assert_eq!(word(&host.view(seat).availability), "available", "{seat:?}");
        assert_eq!(host.started(seat).as_deref(), Some(OVER_THRESHOLD), "{seat:?}");
    }
}

/// However the end of the terminal before is awaited, nothing is started there by itself. The
/// person's Start looks once more for what a terminal left running, and starts it where that is gone.
#[tokio::test]
async fn an_end_that_is_awaited_holds_a_start_whatever_it_is_awaited_for() {
    let guard = |state| Some(StopGuard { pane_id: "before".to_owned(), run_gen: 1, state });
    let taken = |waiting| {
        let (run, live_cut) = (None, None);
        Some(lifecycle::PersonSwitch { request: switch(), run, had_terminal: true, live_cut, waiting })
    };
    type Awaits<'a> = &'a dyn Fn(&mut TerminalSlot);
    let awaited: [(&str, Awaits<'_>, &[&'static str]); 6] = [
        ("being ended", &|slot| slot.stop_guard = guard(StopState::Ending), &SEATS),
        ("not seen to end", &|slot| slot.stop_guard = guard(StopState::EndUnconfirmed), &SEATS),
        ("left running", &|slot| slot.ends_unconfirmed = true, &SEATS),
        ("ended for a Switch", &|slot| slot.person_switch = taken(true), &SEATS[..3]),
        ("a Switch not made", &|slot| slot.person_switch = taken(false), &SEATS[..3]),
        ("moved away", &|slot| slot.manual_owner = Some((1, std::sync::Weak::new())), &["worker"]),
    ];
    for (why, awaits, names) in awaited {
        let host = Host::new();
        for seat in host.team(Open, Facts::of(&[]), names) {
            awaits(host.rt.slots().entry(seat.key).or_default());
            let view = host.view(&seat);
            assert_eq!((word(&view.availability), view.off), ("stopping", Some(Off::Ended)), "{why}: {seat:?}");
            host.rt.start_for(seat.key);
            assert_eq!(host.started(&seat), None, "{why}: {seat:?}");
            let _ = host.person(&seat, BoardCall::MemberStart { name: seat.name.to_owned() });
            assert_eq!(host.started(&seat).is_some(), why == "left running", "{why}: {seat:?}");
        }
    }
}

/// A worker's terminals are each their task's: the end awaited of one holds no other back, and is no
/// cover for its member's rest. The person's Start, which is of all of them, is refused.
#[tokio::test]
async fn an_end_awaited_on_one_task_holds_back_that_task_alone() {
    for rests in [false, true] {
        let host = Host::new();
        let seat = &host.team(Open, Facts::of(if rests { &[Ending, Resting] } else { &[Ending] }), &["worker"])[0];
        let member = host.ledger().member(seat.key.member).unwrap().unwrap();
        let project = host.ledger().project(member.project_id).unwrap().unwrap();
        let other = Seat { key: routed_task_on(&host.rt, &project, &member), ..seat.clone() };
        unread_in(&host.rt, &project, other.key);
        assert!(host.person(seat, BoardCall::MemberStart { name: seat.name.to_owned() }).is_err());
        host.rt.deliver();
        assert_eq!(word(&host.view(seat).availability), "stopping");
        assert_eq!((host.started(seat), host.started(&other).is_some()), (None, !rests));
    }
}

/// The same of a routine that falls due in a paused project: it opens the project for whom it asks,
/// and lifts nothing else that holds them, but for a start the board had given up on.
#[tokio::test]
async fn a_routine_wakes_whom_it_asks_past_the_pause_alone() {
    let host = Host::new();
    let none = Facts::of(&[]);
    let mut teams = Vec::new();
    for facts in FACTS.iter().map(|fact| Facts::of(&[*fact])).chain([none]) {
        let team = host.team(Closed, facts, &["chief", "counsel"]);
        let mut routine = super::routines::daily("Morning", &["counsel"], false);
        routine.schedule.times = vec!["00:17".to_owned()];
        // One that asks a stopped member cannot be on: it is stopped afterwards.
        let stopped = |is| host.ledger().member_set_stopped(team[1].key.member, is).unwrap();
        stopped(false);
        host.person(&team[0], BoardCall::RoutineSave { id: None, routine }).unwrap();
        stopped(facts.has(Stopped));
        teams.push(team);
    }
    host.rt.deliver();
    assert!(teams.iter().flatten().all(|seat| host.started(seat).is_none()), "not due yet");

    host.clock.advance(17 * MINUTE_MS - NOW);
    // The computer was awake meanwhile, though its uptime did not go on with this clock.
    *host.rt.seen_to_begin_ms.lock().unwrap() = host.rt.wall_now().saturating_sub_ms(host.rt.awake_ms());
    host.rt.deliver();
    for team in teams {
        let [chief, counsel] = &team[..] else { unreachable!() };
        let on = if counsel.facts.has(Switching) { SWITCHED_TO.to_owned() } else { own_harness(counsel) };
        let held = counsel.facts.any(&[Stopped, Blocked, Ending, Resting]);
        assert_eq!(host.started(counsel), (!held).then_some(on), "{counsel:?}");
        assert_eq!(host.started(chief), None, "{chief:?}");
        // It asks nobody that is stopped, blocked or resting, and so wakes none of them.
        let shown = [chief, counsel].map(|seat| word(&host.view(seat).availability));
        let (stopped, asked) = (chief.facts.has(Stopped), !counsel.facts.any(&[Stopped, Blocked, Resting]));
        assert_eq!(shown[0], if stopped { "stopped" } else { "paused" }, "{chief:?}");
        assert_eq!(!["stopped", "paused"].contains(&shown[1]), asked, "{counsel:?}: {shown:?}");
    }
}
