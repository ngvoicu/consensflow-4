//! A harness that has reported no status since its terminal started (`board::first_report`): when
//! that is judged, what is done about it and what ends it. Its program is a real one in a real
//! terminal, and the board's clock is the test's.

use super::super::first_report::Judged;
use super::*;
use crate::log::logged;

const NEVER_REPORTED: &str = "its harness has not reported its status since it started";
/// How long a real program is waited for.
const PATIENCE: Duration = Duration::from_secs(30);
/// The conversation a resumed terminal is started on.
const KEPT: &str = "kept";

/// What a case does to a terminal.
type Step = fn(&Silent);
/// How a terminal is used before its harness reported anything, if it is.
const USES: [(&str, Option<Step>); 3] = [
    ("typed in", Some(|s| s.rt.write_person_input(s.pane().pane_id(), b"/exit").unwrap())),
    ("its agent called", Some(|s| drop(s.calls(BoardCall::MidTurnCheck)))),
    ("untouched", None),
];

/// A harness that asks for status reports or not, and reports a state only once that is typed to it
/// ([`Silent::reports`]).
#[derive(Default)]
struct Mute {
    never_asks: bool,
    /// Its messages go in by a command of its own, and its board link is checked, as Codex's.
    as_codex: bool,
    /// It names its session itself, and writes it down where Codex does.
    names_itself: bool,
    /// Pace starts as for Claude Code.
    starts_alone: bool,
    /// One action during an off-turn conversation lookup.
    on_lookup: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// The conversation each launch took up.
    took_up: Mutex<Vec<Option<String>>>,
    /// The line each launch was given for what waits.
    waiting: Mutex<Vec<Option<String>>>,
}

impl Harness for Mute {
    fn id(&self) -> &'static str {
        "mute"
    }

    fn meta(&self) -> cf_harness::HarnessMeta {
        cf_harness::HarnessMeta {
            capabilities: cf_harness::HarnessCapabilities { supports_mcp: true, ..Default::default() },
            ..MockHarness("mute").meta()
        }
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn board_link(&self) -> bool {
        self.as_codex
    }

    fn starts_alone(&self) -> bool {
        self.starts_alone
    }

    fn record_at(
        &self,
        place: &cf_harness::record::RecordPlace<'_>,
        name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        let action = self.on_lookup.lock().unwrap().take();
        if let Some(action) = action {
            action();
        }
        MockHarness("mute").record_at(place, name)
    }

    fn session_scan(&self) -> Option<cf_harness::scan::SessionScan> {
        self.names_itself.then(|| cf_harness::Codex.session_scan()).flatten()
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.took_up.lock().unwrap().push(match member.conversation {
            Some(cf_harness::Conversation::TakeUp { name }) => Some(name.to_owned()),
            _ => None,
        });
        self.waiting.lock().unwrap().push(member.waiting.map(str::to_owned));
        let asks = if self.never_asks { "" } else { r"printf '\033]7501;?\007'" };
        let script = format!(
            r#"/bin/stty -echo
            {asks}
            while IFS= read -r state; do
                case "$state" in
                    idle | working | done | blocked | error | clear) printf '\033]7501;state=%s\007' "$state" ;;
                esac
            done"#
        );
        let mut spec = LaunchSpec {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), script],
            status: StatusSource { settle_ms: 0, first_turn_within_ms: 0, passive_permission_block: None },
            conversation: if self.names_itself { Named::FromTheAgent } else { Named::AsAsked },
            ..MockHarness("mute").launch(member)
        };
        if self.as_codex {
            spec.door = DeliveryDoor::Command {
                program: "cf4-test-not-installed".into(),
                args: vec!["{session}".into(), "{line}".into()],
                enter_after_ms: 300,
                taken_within_ms: 30_000,
            };
            spec.status.first_turn_within_ms = 180_000;
            spec.args.extend(member.waiting.map(str::to_owned));
        }
        spec
    }
}

/// One seat whose terminal the board started on a [`Mute`], and whoever answers for it.
struct Silent {
    rt: Arc<BoardRuntime>,
    harness: Arc<Mute>,
    project: cf_ledger::Project,
    key: PaneKey,
    tmp: Arc<tempfile::TempDir>,
}

impl Silent {
    /// Started by the person, with nothing to read. A Chief, or a worker with its task under way.
    async fn started(role: MemberRole, harness: Mute) -> Self {
        Self::started_after(role, harness, |_, _| {}).await
    }

    /// The same, on the conversation it has.
    async fn resumed(role: MemberRole) -> Self {
        Self::started_after(role, Mute::default(), |rt, key| {
            rt.board.ledger().conversation_set(key.member, key.task, "mute", KEPT, 1).unwrap();
        })
        .await
    }

    async fn started_after(role: MemberRole, harness: Mute, before: impl FnOnce(&BoardRuntime, PaneKey)) -> Self {
        let silent = Self::seated(role, harness);
        before(&silent.rt, silent.key);
        silent.start_with_nothing_to_read();
        silent.asks().await;
        silent
    }

    /// Its seat, with nothing started in it.
    fn seated(role: MemberRole, harness: Mute) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let harness = Arc::new(harness);
        let harnesses: Vec<Arc<dyn Harness>> = vec![Arc::new(MockHarness("mock")), harness.clone()];
        let mut rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), harnesses);
        // Room for a start that was long before now.
        Arc::get_mut(&mut rt).unwrap().began = Instant::now() - Duration::from_secs(300);
        let project = project_of(&rt, tmp.path(), "p");
        let seat = member_on(&rt, &project, "seat", role, "mute", None);
        let key = if seat.standing() {
            PaneKey::own(seat.id)
        } else {
            let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None);
            let key = routed_task_on(&rt, &project, &seat);
            rt.board.ledger().task_set_given_by(key.task.unwrap(), Some(chief.id)).unwrap();
            key
        };
        Self { rt, harness, project, key, tmp: Arc::new(tmp) }
    }

    /// The Chief of another project of the same host, on the same harness, with nothing started in it.
    fn beside(&self) -> Self {
        let project = project_of(&self.rt, self.tmp.path(), "q");
        let seat = member_on(&self.rt, &project, "seat", MemberRole::Chief, "mute", None);
        let (rt, harness) = (Arc::clone(&self.rt), Arc::clone(&self.harness));
        Self { rt, harness, project, key: PaneKey::own(seat.id), tmp: Arc::clone(&self.tmp) }
    }

    fn start_with_nothing_to_read(&self) {
        self.person(BoardCall::MemberStart { name: "seat".into() });
        self.mark_all_read();
    }

    fn mark_all_read(&self) {
        for waiting in self.rt.board.ledger().unread_for_member(self.key.member).unwrap() {
            self.rt.board.ledger().mark_read(&[waiting.id], 1).unwrap();
        }
    }

    fn schedule_retry_now(&self) {
        let ledger = self.rt.board.ledger();
        proven_stop(ledger, self.key);
        let block = block_on(ledger, self.key);
        ledger.member_retry_schedule(block.key(), cf_ledger::RetryWhen::At(NOW)).unwrap();
    }

    async fn asks(&self) {
        if !self.harness.never_asks {
            self.until("it asked", |s| s.pane().snapshot().status_asked_at.is_some()).await;
        }
    }

    /// The same, with a message waiting.
    async fn with_mail(role: MemberRole, harness: Mute) -> Self {
        let silent = Self::started(role, harness).await;
        silent.mail();
        silent
    }

    fn mail(&self) -> i64 {
        let message = cf_ledger::NewMessage {
            project_id: self.project.id,
            to: Party::Member(self.key.member),
            from: Party::Person,
            task_id: self.key.task,
            kind: cf_proto::MessageKind::Note,
            body: "Look at this.",
            reply_to: None,
            subject_member_id: None,
        };
        self.rt.board.ledger().message_add(&message, 1).unwrap().id
    }

    async fn until(&self, what: &str, holds: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !holds(self) {
            if Instant::now() >= deadline {
                let slots = self.rt.slots();
                let slot = &slots[&self.key];
                panic!("not seen: {what} (start blocked: {:?}, {:?})", slot.start_blocked(), slot.start_error);
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[track_caller]
    fn person(&self, call: BoardCall) -> BoardReply {
        self.rt.handle(None, Some(&self.project.slug), None, None, call).unwrap()
    }

    /// A call from its own terminal.
    #[track_caller]
    fn calls(&self, call: BoardCall) -> BoardReply {
        self.rt.handle(Some(&self.live(|live| live.grant.clone())), None, None, None, call).unwrap()
    }

    #[track_caller]
    fn live<T>(&self, look: impl FnOnce(&mut LivePane) -> T) -> T {
        look(self.rt.slots().get_mut(&self.key).unwrap().live.as_mut().unwrap())
    }

    fn pane(&self) -> Arc<PaneHandle> {
        self.rt.panes.get(&self.live(|live| live.pane_id.clone())).unwrap()
    }

    /// Its harness reports `state`, and its watcher heard it.
    async fn reports(&self, state: &str) {
        self.pane().write_input(format!("\n{state}\n").as_bytes()).unwrap();
        self.until(state, |s| s.live(|live| live.telling.unreported_since().is_none())).await;
    }

    fn start(&self) -> u64 {
        self.live(|live| live.telling.unreported_since()).unwrap()
    }

    fn asked(&self) -> u64 {
        self.rt.uptime_at(self.pane().snapshot().status_asked_at.unwrap()).as_u64()
    }

    /// Judged at `at`, and not ended.
    #[track_caller]
    fn judged_at(&self, at: u64) {
        self.with_the_turn(|| assert_eq!(self.rt.judge_first_reports(UptimeMs::from_raw(at)), []));
    }

    /// The one start again it may be given is spent.
    fn restarted_before(self) -> Self {
        self.rt.slots().get_mut(&self.key).unwrap().unreported_restart_spent = true;
        self
    }

    /// A whole pass, made at `at`.
    fn pass_at(&self, at: u64) {
        self.with_the_turn(|| self.rt.deliver_at(UptimeMs::from_raw(at)));
    }

    fn with_the_turn(&self, pass: impl Fn()) {
        with_the_turn(&self.rt, pass);
    }

    /// The terminal that runs, if any.
    fn running(&self) -> Option<String> {
        self.rt.slots().get(&self.key)?.live.as_ref().map(|live| live.pane_id.clone())
    }

    /// Every pass that comes, until another terminal than `was` runs there and has asked.
    async fn started_again(&self, was: &PaneHandle) {
        self.until("another terminal", |s| {
            s.rt.deliver();
            s.running().is_some_and(|id| id != was.pane_id())
        })
        .await;
        assert!(!was.snapshot().alive);
        self.asks().await;
    }

    /// The conversation each start took up, the person's first.
    fn starts(&self) -> Vec<Option<String>> {
        self.harness.took_up.lock().unwrap().clone()
    }

    fn unread(&self) -> usize {
        self.rt.board.ledger().unread_for_member(self.key.member).unwrap().len()
    }

    /// `pane` is left running and given up on, and whoever answers for it has been told so
    /// `times` in all.
    #[track_caller]
    fn given_up(&self, pane: &PaneHandle, times: usize, why: &str) {
        assert!(self.running().as_deref() == Some(pane.pane_id()) && pane.snapshot().alive, "{why}");
        let told = self.told();
        assert_eq!((self.held(), told.len()), (Some(Hold::NeverReported), times), "{why}: {told:?}");
        assert!(told.iter().all(|told| told.contains(NEVER_REPORTED)), "{why}: {told:?}");
    }

    fn held(&self) -> Option<Hold> {
        self.live(|live| live.telling.held(self.rt.uptime_ms().as_u64(), Some(1)))
    }

    /// How long a pass made at `at` lets the board sleep.
    fn sleeps(&self, at: u64) -> Option<u64> {
        let made = Instant::now();
        let until = self.rt.next_delivery_deadline(UptimeMs::from_raw(at), made)?;
        Some(u64::try_from(until.duration_since(made).as_millis()).unwrap())
    }

    /// What whoever answers for the seat was told by the board.
    fn told(&self) -> Vec<String> {
        let ledger = self.rt.board.ledger();
        let unread = match self.key.task {
            None => ledger.unread_for_person(self.project.id).unwrap(),
            Some(_) => ledger.unread_for_member(ledger.chief(self.project.id).unwrap().unwrap().id).unwrap(),
        };
        unread.into_iter().map(|message| message.body).collect()
    }

    fn conversation(&self) -> Option<String> {
        let kept = self.rt.board.ledger().conversation_of(self.key.member, self.key.task).unwrap();
        kept.map(|(_, name)| name)
    }

    /// Why it is not getting on, as `viewer` is shown it: of the seat, and of each terminal of it.
    fn shown_held(&self, viewer: Viewer) -> (Option<String>, Vec<Option<String>>) {
        let seat = self.rt.board.ledger().member(self.key.member).unwrap().unwrap();
        let view = self.rt.member_view(&seat, viewer).unwrap();
        (view.held, view.terminals.into_iter().map(|one| one.held).collect())
    }

    /// Its harness ends by itself, and the board has looked at that.
    async fn ends_by_itself(&self) {
        let pane = self.pane();
        // The end of its input ends the program.
        pane.write_input(b"\n\x04").unwrap();
        self.until("its end", |s| s.running().as_deref() != Some(pane.pane_id())).await;
        for _ in 0..3 {
            self.rt.deliver();
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    fn untouched(&self) -> bool {
        self.live(|live| {
            !live.used() && live.ends_with_nothing_cut(UptimeMs::from_raw(live.telling.unreported_since().unwrap()))
        })
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_started_again_before_is_told_of_once_and_reads_after_a_late_idle() {
    let s = Silent::with_mail(MemberRole::Chief, Mute::default()).await.restarted_before();
    let due = s.asked() + 60_000;
    assert_eq!(s.sleeps(due - 1), Some(1));
    assert_eq!(logged(|| s.judged_at(due - 1)), Vec::<String>::new());
    assert_eq!((s.held(), s.told(), s.conversation()), (Some(Hold::Starting), vec![], None));

    let logged = logged(|| {
        for at in [due, due + 1, due + HOUR_MS] {
            s.judged_at(at);
            s.rt.deliver();
        }
    });
    let warned: Vec<_> = logged.iter().filter(|line| line.contains("harness has reported no status")).collect();
    let [warned] = warned[..] else { panic!("{logged:?}") };
    for part in ["WARN", "harness=mute", "asked_ms_ago=60000", "questions=1", "replies_dropped=0", "touched=false"] {
        assert!(warned.contains(part), "{part}: {warned}");
    }
    assert_eq!(s.held(), Some(Hold::NeverReported));
    let told = s.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains(NEVER_REPORTED) && told[0].contains("cf4 team stop seat"), "{told:?}");
    // It is left running, nothing was typed into it, and no clock wakes the board for it.
    assert!(s.pane().snapshot().alive);
    assert_eq!(s.live(|live| live.telling.told()), (None, 0));
    assert_eq!((s.sleeps(due), s.sleeps(due + HOUR_MS)), (None, None));
    // The person is shown why, and where to look.
    let member = s.rt.board.ledger().member(s.key.member).unwrap().unwrap();
    let held = s.rt.member_view(&member, Viewer::Person).unwrap().held.unwrap();
    assert!(held.contains(NEVER_REPORTED) && held.contains("cf4 screen seat"), "{held}");

    // Its harness reports after all: it is told what waits, and its read resolves the alert.
    s.reports("idle").await;
    assert_ne!(s.held(), Some(Hold::NeverReported));
    s.rt.deliver();
    assert!(s.live(|live| live.telling.told().0.is_some()));
    s.calls(BoardCall::Inbox);
    let told = s.told();
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(told[1].contains("The earlier alert is resolved."), "{told:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_never_asked_is_told_of_three_minutes_after_its_start() {
    let s = Silent::with_mail(MemberRole::Chief, Mute { never_asks: true, ..Mute::default() }).await;
    let start = s.start();
    assert_eq!((s.sleeps(start), s.sleeps(start + 60_000)), (Some(60_000), Some(120_000)));
    s.judged_at(start + 179_999);
    assert_eq!((s.held(), s.told()), (Some(Hold::Starting), vec![]));
    s.judged_at(start + 180_000);
    assert_eq!((s.held(), s.told().len()), (Some(Hold::NeverReported), 1));
    assert_eq!(s.sleeps(start + 180_000), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn with_nothing_unread_only_a_task_under_way_waits_for_it() {
    let s = Silent::started(MemberRole::Worker, Mute::default()).await.restarted_before();
    let due = s.asked() + 60_000;
    for at in [due, due + 1, due + HOUR_MS] {
        s.judged_at(at);
    }
    let told = s.told();
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains(&format!("cannot be sent messages: {NEVER_REPORTED}")), "{told:?}");
    let (held, terminals) = s.shown_held(Viewer::Person);
    assert!(held.as_ref().is_some_and(|held| held.contains(NEVER_REPORTED)), "{held:?}");
    assert_eq!(terminals, [held]);

    // One not started again yet is, and is written a line that has it read its task.
    let s = Silent::started(MemberRole::Worker, Mute::default()).await;
    let first = s.pane();
    s.pass_at(s.asked() + 60_000);
    s.started_again(&first).await;
    assert_eq!((s.starts().len(), s.unread(), s.told()), (2, 1, vec![]));

    // Nothing waits for a Chief or a Counsel with nothing unread, until something is written to it.
    for role in [MemberRole::Chief, MemberRole::Counsel] {
        let s = Silent::resumed(role).await;
        let (first, due) = (s.pane(), s.asked() + 60_000);
        s.pass_at(due + HOUR_MS);
        assert_eq!((s.running().as_deref(), s.told()), (Some(first.pane_id()), vec![]));
        assert_eq!((s.held(), s.sleeps(due)), (Some(Hold::Starting), None));
        s.mail();
        s.pass_at(due + HOUR_MS);
        s.started_again(&first).await;
        assert_eq!((s.starts(), s.told()), (vec![Some(KEPT.to_owned()); 2], vec![]));
    }
}

/// What the alert says is on the board as well for as long as it is so, whatever is unread.
#[tokio::test(flavor = "multi_thread")]
async fn one_given_up_on_is_shown_to_be_with_nothing_unread_until_it_reports() {
    // A report that it has no state to show is one too.
    for (role, report) in
        [MemberRole::Worker, MemberRole::Chief].into_iter().flat_map(|role| [(role, "idle"), (role, "clear")])
    {
        let s = Silent::with_mail(role, Mute::default()).await.restarted_before();
        assert_eq!(s.shown_held(Viewer::Person).0, Some(Hold::Starting.reason().to_owned()));
        s.judged_at(s.asked() + 60_000);
        for unread in [1, 0] {
            assert_eq!(s.unread(), unread);
            let screen = if role == MemberRole::Worker { "cf4 screen seat T-1" } else { "cf4 screen seat" };
            for (viewer, look) in [
                (Viewer::Person, format!("see: {screen}")),
                (Viewer::Member, "only the user can inspect the terminal".to_owned()),
            ] {
                let held = Some(format!("{NEVER_REPORTED}; {look}"));
                assert_eq!(s.shown_held(viewer), (held.clone(), vec![held]), "{role:?}, {unread} unread");
            }
            // Read by its agent all the same, in a turn of the person's.
            s.calls(BoardCall::Inbox);
        }
        s.reports(report).await;
        s.judged_at(s.asked() + HOUR_MS);
        assert_eq!(s.shown_held(Viewer::Person), (None, vec![None]), "{role:?}, {report}");
    }

    // One nobody waits for is not given up on, and nothing is said of it.
    let s = Silent::started(MemberRole::Chief, Mute::default()).await;
    s.judged_at(s.asked() + HOUR_MS);
    assert_eq!(s.shown_held(Viewer::Person), (None, vec![None]));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_board_link_still_pending_does_not_keep_the_alert_back() {
    let s = Silent::with_mail(MemberRole::Chief, Mute { as_codex: true, ..Mute::default() }).await;
    let (first, due) = (s.pane(), s.asked() + 60_000);
    assert_eq!(s.sleeps(due - 1), Some(1));
    s.pass_at(due);
    s.started_again(&first).await;
    let again = s.pane();
    s.pass_at(s.asked() + 60_000);
    s.live(|live| assert_eq!(live.link.as_ref().unwrap().state, member_link::LinkState::Pending));
    s.given_up(&again, 1, "its link is pending");
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_ever_reported_anything_is_never_judged() {
    let mut runs = tokio::task::JoinSet::new();
    for state in ["idle", "done", "working", "blocked", "error", "a fallback", "clear"] {
        runs.spawn(async move {
            let s = Silent::with_mail(MemberRole::Chief, Mute::default()).await.restarted_before();
            let (start, asked) = (s.start(), s.asked());
            if state == "a fallback" {
                let record = cf_proto::Osc7501Record {
                    state: ProgramState::Working,
                    kind: None,
                    app: None,
                    id: None,
                    progress: None,
                    msg: None,
                    blocked_seq: None,
                };
                assert!(s.pane().inject_fallback_status(record));
            } else {
                s.reports(state).await;
            }
            for at in [asked + 60_000, start + 180_000, start + HOUR_MS] {
                s.judged_at(at);
                assert_ne!(s.held(), Some(Hold::NeverReported), "{state}");
                let told = s.told();
                assert!(!told.iter().any(|body| body.contains(NEVER_REPORTED)), "{state}: {told:?}");
            }
            // Only one that got as far as its prompt may be started again for its next silence.
            let spent = s.rt.slots()[&s.key].unreported_restart_spent;
            assert_eq!(spent, !["idle", "done"].contains(&state), "{state}");
        });
    }
    while let Some(run) = runs.join_next().await {
        run.unwrap();
    }
}

/// The terminal's watcher may begin to listen only after its harness has reported, and a report that
/// it has no state to show leaves none behind to be found then.
#[tokio::test]
async fn a_report_of_no_state_made_before_its_watcher_listens_is_heard() {
    let s = Silent::seated(MemberRole::Chief, Mute::default());
    s.start_with_nothing_to_read();
    // The watcher runs on this one thread too, so not before the test first awaits.
    let pane = s.pane();
    pane.write_input(b"\nclear\n").unwrap();
    let deadline = Instant::now() + PATIENCE;
    while !pane.snapshot().status_seen {
        assert!(Instant::now() < deadline, "it never reported");
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(s.live(|live| live.telling.unreported_since().is_some()));
    s.until("its report", |s| s.live(|live| live.telling.unreported_since().is_none())).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_starts_slowly_is_given_its_minute_from_when_it_asked() {
    let s = Silent::with_mail(MemberRole::Chief, Mute::default()).await;
    // It asked 100 s after its start: late, and well within what is waited for.
    let asked = s.asked();
    s.live(|live| live.telling = Telling::new(Way::Typed { enter_after_ms: 250 }, 0, asked - 100_000));
    for at in [asked, asked + 59_999] {
        s.judged_at(at);
        assert_eq!((s.held(), s.told()), (Some(Hold::Starting), vec![]));
    }
    s.reports("idle").await;
    s.judged_at(asked + HOUR_MS);
    assert_ne!(s.held(), Some(Hold::NeverReported));
    assert_eq!(s.told(), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_chief_the_person_wrote_in_keeps_its_conversation_over_a_stop_and_start() {
    let s = Silent::started(MemberRole::Chief, Mute::default()).await;
    let name = s.live(|live| live.to_keep.as_ref().unwrap().2.clone());
    let due = s.asked() + 60_000;
    s.rt.write_person_input(s.pane().pane_id(), b"hello\r").unwrap();
    s.judged_at(due - 1);
    assert_eq!(s.conversation(), None);
    let logged = logged(|| {
        s.judged_at(due);
        s.judged_at(due + HOUR_MS);
    });
    assert_eq!(logged.len(), 1, "{logged:?}");
    assert!(logged[0].contains("touched=true") && logged[0].contains("conversation kept"), "{logged:?}");
    // Nothing waits for it: nobody is told, and it is not held.
    assert_eq!((s.conversation(), s.told()), (Some(name.clone()), vec![]));
    assert_eq!(s.held(), Some(Hold::Starting));

    s.person(BoardCall::MemberStop { name: "seat".into() });
    s.person(BoardCall::MemberStart { name: "seat".into() });
    assert_eq!(s.starts(), [None, Some(name)]);
}

/// One used there came up on its conversation, whatever it reported: its own end leaves it that
/// one. One nobody used may not have been able to take it up, and begins anew as ever.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_one_that_ends_by_itself_keeps_its_conversation_where_it_was_used() {
    let blind = |rt: &BoardRuntime, key: PaneKey| {
        let (ledger, task) = (rt.board.ledger(), key.task.unwrap());
        ledger.task_set_blind(task, true).unwrap();
        ledger.conversation_set(key.member, key.task, "mute", KEPT, 1).unwrap();
        let project = ledger.member(key.member).unwrap().unwrap().project_id;
        ledger.blind_session_mark(project, key.member, task, "mute", KEPT).unwrap();
    };
    let kept = || Some(KEPT.to_owned());
    for (case, is_used) in USES {
        // Ended before its first report was overdue, and after.
        for overdue in [false, true] {
            for (seat, s) in [
                ("chief", Silent::resumed(MemberRole::Chief).await),
                ("worker", Silent::resumed(MemberRole::Worker).await.restarted_before()),
                ("blind", Silent::started_after(MemberRole::Worker, Mute::default(), blind).await.restarted_before()),
            ] {
                let why = format!("{seat}, {case}, overdue: {overdue}");
                if let Some(used) = is_used {
                    used(&s);
                }
                if overdue {
                    s.judged_at(s.asked() + 60_000);
                }
                s.ends_by_itself().await;
                if is_used.is_none() {
                    assert_eq!(s.starts(), [kept(), None], "{why}");
                    continue;
                }
                assert_eq!((s.conversation(), s.starts()), (kept(), vec![kept()]), "{why}");
                let held = s.shown_held(Viewer::Person).0.unwrap_or_default();
                assert!(!held.contains(ENDED_AS_IT_STARTED), "{why}: {held}");
                s.person(BoardCall::MemberStart { name: "seat".into() });
                assert_eq!(s.starts(), [kept(), kept()], "{why}");
            }
        }
    }
}

/// A new conversation is one to come back to from its first use on, however soon after that its
/// harness ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_one_used_and_over_before_its_report_is_due_keeps_its_conversation() {
    let blind = |rt: &BoardRuntime, key: PaneKey| rt.board.ledger().task_set_blind(key.task.unwrap(), true).unwrap();
    for (case, is_used) in USES {
        for (seat, s) in [
            ("chief", Silent::started(MemberRole::Chief, Mute::default()).await),
            ("worker", Silent::started(MemberRole::Worker, Mute::default()).await),
            ("blind", Silent::started_after(MemberRole::Worker, Mute::default(), blind).await),
        ] {
            let why = format!("{seat}, {case}");
            let new = s.live(|live| live.to_keep.as_ref().unwrap().2.clone());
            if let Some(used) = is_used {
                used(&s);
            }
            assert_eq!(s.conversation(), None, "{why}");
            s.ends_by_itself().await;
            let kept = is_used.map(|_| new);
            assert_eq!((s.conversation(), s.starts()), (kept.clone(), vec![None]), "{why}");
            s.person(BoardCall::MemberStart { name: "seat".into() });
            assert_eq!(s.starts(), [None, kept], "{why}");
        }
    }
}

/// A harness that names its session itself, and whose agent did not say the name yet: it is looked
/// for on disk, as a report of its prompt would have had it.
#[tokio::test(flavor = "multi_thread")]
async fn the_session_of_one_that_names_it_itself_is_looked_for_once() {
    // The day before the session on disk was begun.
    let launched = EpochMs::from_raw(1_797_292_800_000);
    for waits in [false, true] {
        let s = Silent::started(MemberRole::Chief, Mute { names_itself: true, ..Mute::default() }).await;
        s.live(|live| {
            assert!(live.to_keep.is_none() && live.named_by_the_agent.is_some());
            live.launched_at_ms = launched;
        });
        s.rt.write_person_input(s.pane().pane_id(), b"hello\r").unwrap();
        sessions::codex_thread_proof::write_rollout(s.tmp.path(), "scanned", &s.project.dir, r#","source":"cli""#);
        if waits {
            s.mail();
        }
        let due = s.asked() + 60_000;
        let logged = logged(|| {
            for at in [due - 1, due, due + 1, due + HOUR_MS] {
                s.judged_at(at);
            }
        });
        let action = if waits { "left running, alert" } else { "left running" };
        let warned: Vec<_> = logged.iter().filter(|line| line.contains("harness has reported no status")).collect();
        assert!(warned.len() == 1 && warned[0].contains(action), "{logged:?}");
        assert_eq!(s.told().len(), usize::from(waits));
        s.until("its session", |s| s.conversation().is_some()).await;
        s.person(BoardCall::MemberStop { name: "seat".into() });
        s.person(BoardCall::MemberStart { name: "seat".into() });
        assert_eq!(s.starts(), [None, Some("scanned".to_owned())]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn the_first_call_from_one_overdue_has_its_conversation_kept_at_once() {
    let s = Silent::started(MemberRole::Chief, Mute { never_asks: true, ..Mute::default() }).await;
    // It started when this host began, five minutes ago.
    s.live(|live| live.telling = Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
    let woken = || async { tokio::time::timeout(Duration::from_millis(20), s.rt.wake.notified()).await.is_ok() };
    woken().await;
    s.rt.deliver();
    assert_eq!((woken().await, s.conversation()), (false, None));
    s.calls(BoardCall::MidTurnCheck);
    assert!(woken().await);
    s.rt.deliver();
    assert!(s.conversation().is_some());
    s.calls(BoardCall::MidTurnCheck);
    assert!(!woken().await);
}

#[tokio::test(flavor = "multi_thread")]
async fn only_what_uses_a_terminal_keeps_it_from_being_ended_before_its_first_prompt() {
    let news = || BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false };
    for (role, used) in [(MemberRole::Chief, news()), (MemberRole::Worker, BoardCall::MidTurnCheck)] {
        let s = Silent::started(role, Mute::default()).await;
        assert!(s.untouched());
        // What its harness does as a session starts, and what a window does by itself.
        s.calls(BoardCall::Started);
        s.calls(BoardCall::TeamNews { told: None, compacted: false, starts: true, ends: false });
        let pane = s.pane();
        s.rt.write_person_input(pane.pane_id(), b"\x1b[I").unwrap();
        s.rt.resize_pane(pane.pane_id(), 100, 30).unwrap();
        assert!(s.untouched());
        // It is started again for all that.
        s.mail();
        s.pass_at(s.asked() + 60_000);
        s.started_again(&pane).await;
        assert!(s.untouched());
        s.calls(used);
        assert!(!s.untouched());
        // A desktop call comes in by a door of its own.
        s.live(|live| live.called_board = false);
        let pass = s.live(|live| live.grant.clone());
        s.rt.resolve_desktop_call_init(&pass, None, &BoardCall::DesktopStatus).unwrap();
        assert!(!s.untouched());

        // Any key of the person's, a read, or a delivery under way.
        for touch in [
            (|live| live.had_person_input = true) as fn(&mut LivePane),
            |live| live.has_read = true,
            |live| live.set_command_running(true),
        ] {
            s.live(|live| live.called_board = false);
            assert!(s.untouched());
            s.live(touch);
            assert!(!s.untouched());
            s.live(|live| {
                (live.had_person_input, live.has_read) = (false, false);
                live.set_command_running(false);
            });
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_nobody_used_is_started_again_once_on_its_conversation_and_reads_its_message() {
    let s = Silent::resumed(MemberRole::Worker).await;
    s.mail();
    // What its first read is to tell, and its line said, is still to be told.
    let its = cf_process::identity::Identity { pid: 7, unique: 7, starter: 1, version: 1, forker_version: 0 };
    let left = LeftAlone::of(its);
    let said = || s.rt.left_alone_said.lock().unwrap().get(&s.key.member).is_some_and(|said| said.contains(&(7, 1)));
    s.rt.left_alone_said(s.key.member, &[left]);
    assert!(said());
    s.live(|live| {
        live.ended_at_start = vec!["node (12)".into()];
        live.cut_turn_at_start = Some("a turn was cut".into());
        live.left_alone_newly = vec![left];
    });
    let (first, due) = (s.pane(), s.asked() + 60_000);
    let logged = logged(|| {
        s.pass_at(due - 100);
        assert_eq!(s.running().as_deref(), Some(first.pane_id()));
        s.pass_at(due);
    });
    let warned: Vec<_> = logged.iter().filter(|line| line.contains("harness has reported no status")).collect();
    let [warned] = warned[..] else { panic!("{logged:?}") };
    for part in ["WARN", "harness=mute", "asked_ms_ago=60000", "touched=false", "restarting once"] {
        assert!(warned.contains(part), "{part}: {warned}");
    }
    // Before the next start, which forgets what runs no more.
    assert!(!said());
    s.started_again(&first).await;
    assert_eq!((s.starts(), s.told()), (vec![Some(KEPT.to_owned()); 2], vec![]));

    s.reports("idle").await;
    s.rt.deliver();
    let read = format!("{:?}", s.calls(BoardCall::Inbox));
    for part in ["Look at this.", "node (12)", "a turn was cut"] {
        assert!(read.contains(part), "{part}: {read}");
    }
    // It got as far as its prompt: the next loss may have it started again.
    assert!(!s.rt.slots()[&s.key].unreported_restart_spent);
}

#[tokio::test(flavor = "multi_thread")]
async fn one_that_stays_silent_again_is_left_running_and_no_stop_and_start_has_it_started_a_third_time() {
    let s = Silent::resumed(MemberRole::Chief).await;
    s.mail();
    let first = s.pane();
    s.pass_at(s.asked() + 60_000);
    s.started_again(&first).await;
    let second = s.pane();
    let due = s.asked() + 60_000;
    s.pass_at(due - 1);
    assert_eq!((s.held(), s.told()), (Some(Hold::Starting), vec![]));
    for at in [due, due + 1, due + HOUR_MS] {
        s.pass_at(at);
        s.given_up(&second, 1, "started again already");
    }

    // The person did as the alert says, and is told once that it came to nothing.
    s.person(BoardCall::MemberStop { name: "seat".into() });
    s.person(BoardCall::MemberStart { name: "seat".into() });
    s.asks().await;
    let third = s.pane();
    let due = s.asked() + 60_000;
    for at in [due, due + HOUR_MS] {
        s.pass_at(at);
        s.given_up(&third, 2, "the person's own start");
    }
    assert_eq!(s.starts(), vec![Some(KEPT.to_owned()); 3]);

    s.reports("idle").await;
    s.rt.deliver();
    assert!(format!("{:?}", s.calls(BoardCall::Inbox)).contains("Look at this."));
    let told = s.told();
    assert_eq!(told.len(), 3, "{told:?}");
    assert!(told[2].contains("The earlier alert is resolved."), "{told:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_fresh_task_starts_new_and_a_blind_one_goes_back_to_its_own_proven_session_alone() {
    let blind = |proven: bool| {
        move |rt: &BoardRuntime, key: PaneKey| {
            let (ledger, task) = (rt.board.ledger(), key.task.unwrap());
            ledger.task_set_blind(task, true).unwrap();
            ledger.conversation_set(key.member, key.task, "mute", KEPT, 1).unwrap();
            if proven {
                let project = ledger.member(key.member).unwrap().unwrap().project_id;
                ledger.blind_session_mark(project, key.member, task, "mute", KEPT).unwrap();
            }
        }
    };
    let role = MemberRole::Worker;
    for (s, takes_up) in [
        (Silent::started(role, Mute::default()).await, None),
        (Silent::started_after(role, Mute::default(), blind(false)).await, None),
        (Silent::started_after(role, Mute::default(), blind(true)).await, Some(KEPT.to_owned())),
    ] {
        s.mail();
        let first = s.pane();
        s.pass_at(s.asked() + 60_000);
        s.started_again(&first).await;
        assert_eq!(s.starts(), vec![takes_up; 2]);
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_in_use_or_about_to_change_is_never_ended() {
    let cases: [(&str, Step); 6] = [
        ("the person typed", |s| s.rt.write_person_input(s.pane().pane_id(), b"h").unwrap()),
        ("its hook asked in its turn", |s| drop(s.calls(BoardCall::MidTurnCheck))),
        ("a turn began", |s| {
            s.calls(BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false });
        }),
        ("it read, and more came", |s| {
            s.calls(BoardCall::Inbox);
            s.mail();
        }),
        ("a Switch waits", |s| {
            s.person(BoardCall::MemberSwitch {
                name: "seat".into(),
                harness: "mock".into(),
                model: None,
                effort: None,
                read: None,
                now: false,
                skip_history: true,
            });
        }),
        ("a change waits", |s| s.rt.slots().get_mut(&s.key).unwrap().change_at_rest = true),
    ];
    for (case, happens) in cases {
        let s = Silent::with_mail(MemberRole::Chief, Mute::default()).await;
        let (first, due) = (s.pane(), s.asked() + 60_000);
        happens(&s);
        for at in [due, due + HOUR_MS] {
            s.pass_at(at);
            s.given_up(&first, 1, case);
        }
        assert_eq!(s.starts().len(), 1, "{case}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn one_whose_input_is_held_is_let_be_until_it_is_free() {
    let s = Silent::with_mail(MemberRole::Chief, Mute::default()).await;
    let (first, due) = (s.pane(), s.asked() + 60_000);
    let gate = s.rt.input_owner.gate(first.pane_id());
    {
        let _held = gate.lock().unwrap();
        s.rt.deliver_at(UptimeMs::from_raw(due));
        assert_eq!((s.running().as_deref(), s.told()), (Some(first.pane_id()), vec![]));
        // Looked at again in a moment.
        assert!(s.sleeps(due).unwrap() <= 100);
    }
    s.pass_at(due);
    s.started_again(&first).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_report_that_races_the_restart_wins() {
    let s = Silent::with_mail(MemberRole::Chief, Mute::default()).await;
    let (first, due) = (s.pane(), s.asked() + 60_000);
    {
        // Its terminal has the report, and its watcher waits for the board's turn to take it.
        let _turn = s.rt.turn.lock().unwrap();
        first.write_input(b"\nidle\n").unwrap();
        let deadline = Instant::now() + PATIENCE;
        while !first.snapshot().status_seen {
            assert!(Instant::now() < deadline, "the report was not seen");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(s.live(|live| live.telling.unreported_since().is_some()));
        assert!(matches!(s.rt.judge_first_report(s.key, first.pane_id(), UptimeMs::from_raw(due)), Judged::LetBe));
    }
    s.pass_at(due);
    assert_eq!((s.running().as_deref(), s.told()), (Some(first.pane_id()), vec![]));
}

#[tokio::test(flavor = "multi_thread")]
async fn one_of_a_member_kept_from_starting_is_left_alone_until_that_is_over() {
    let cases: [(&str, Step, Step); 3] = [
        ("paused", |s| s.rt.set_paused(s.project.id, true), |s| s.rt.set_paused(s.project.id, false)),
        (
            "stopped",
            |s| s.rt.board.ledger().member_set_stopped(s.key.member, true).unwrap(),
            |s| s.rt.board.ledger().member_set_stopped(s.key.member, false).unwrap(),
        ),
        (
            "resting",
            |s| s.rt.board.ledger().member_cooldown_set(s.key.member, NOW + 5_000, "errors").unwrap(),
            |s| s.rt.board.ledger().member_cooldown_clear(s.key.member).unwrap(),
        ),
    ];
    for (case, begins, ends) in cases {
        let s = Silent::with_mail(MemberRole::Chief, Mute::default()).await;
        let (first, due) = (s.pane(), s.asked() + 60_000);
        begins(&s);
        s.pass_at(due);
        assert_eq!((s.running().as_deref(), s.told()), (Some(first.pane_id()), vec![]), "{case}");
        // The end of a rest is waited for by the clock. What ends the others wakes the board.
        assert_eq!(s.sleeps(due).is_some_and(|ms| ms <= 5_100), case == "resting", "{case}");
        ends(&s);
        s.pass_at(due);
        s.started_again(&first).await;
        assert_eq!(s.starts().len(), 2, "{case}");
    }

    let s = Silent::with_mail(MemberRole::Chief, Mute::default()).await;
    s.rt.closing.store(true, std::sync::atomic::Ordering::SeqCst);
    s.judged_at(s.asked() + 60_000);
    assert!(s.pane().snapshot().alive);
}

#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_started_beside_one_whose_end_is_not_confirmed() {
    let s = Silent::with_mail(MemberRole::Chief, Mute::default()).await;
    let first = s.pane();
    let taken = s.rt.judge_first_reports(UptimeMs::from_raw(s.asked() + 60_000));
    let [run] = &taken[..] else { panic!("{taken:?}") };
    // Taken and not ended yet, then looked at and not seen to be gone: its program runs on.
    for looked_at in [false, true] {
        if looked_at {
            s.rt.stop_guard_end(s.key, &run.pane_id, run.run_gen, false);
        }
        for _ in 0..3 {
            s.rt.deliver();
        }
        assert_eq!((s.running(), s.starts().len(), s.unread()), (None, 1, 1));
        assert!(s.rt.start_blocked(s.key).is_some() && first.snapshot().alive);
    }
    // Only its end, confirmed, has it started again.
    assert!(s.rt.end_to_start_again(run));
    s.started_again(&first).await;
    assert_eq!(s.starts().len(), 2);
}

/// As Codex: what waits is what its terminal is started on.
fn as_codex() -> Mute {
    Mute { as_codex: true, ..Mute::default() }
}

impl Silent {
    fn lines_started_on(&self) -> Vec<Option<String>> {
        self.harness.waiting.lock().unwrap().clone()
    }

    fn person_presses(&self, keys: &[u8]) {
        self.rt.write_person_input(self.pane().pane_id(), keys).unwrap();
    }

    /// Its board link is up, as Codex's is once it is at its prompt.
    fn links(&self) -> (BoundMember, LinkConn) {
        let (grant, role) = self.live(|live| (live.grant.clone(), live.link.as_ref().unwrap().role));
        let (pid, conn) = (self.pane().program().unwrap().pid, LinkConn::new());
        let scope = self.rt.bind_member(pid, conn.clone(), Some(grant), Some(role), None).unwrap();
        self.rt.ready_member(&scope).unwrap();
        (scope, conn)
    }

    /// What a pass does in its terminal once the person has left it alone for long enough. Gives when.
    fn left_alone(&self) -> u64 {
        let later = self.rt.uptime_ms().as_u64() + cf_engine::telling::PERSON_QUIET_MS + 1_000;
        self.step_at(later);
        later
    }

    fn step_at(&self, at: u64) {
        self.with_the_turn(|| self.rt.step_at(self.key, || UptimeMs::from_raw(at)));
    }

    /// A Chief's, idle on the conversation it has, its board link up, and nothing to read.
    async fn idle_as_codex() -> (Self, (BoundMember, LinkConn)) {
        let s = Self::started_after(MemberRole::Chief, as_codex(), |rt, key| {
            rt.board.ledger().conversation_set(key.member, key.task, "mute", KEPT, 1).unwrap();
        })
        .await;
        s.reports("idle").await;
        let link = s.links();
        (s, link)
    }
}

const CLICK: &[u8] = b"\x1b[<0;3;3M\x1b[<0;3;3m";

/// `T-3533`: what waits as a Codex terminal starts is what it is started on. A reminder that stands is
/// not repeated by it (`CID-I5`).
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_is_started_on_the_line_for_what_waits_there() {
    let line = Some(text::POINTER_MCP.to_owned());
    for (mail, reminded, expected) in [(false, false, None), (true, false, line), (true, true, None)] {
        let s = Silent::seated(MemberRole::Chief, as_codex());
        if mail {
            let head = s.mail();
            if reminded {
                let (member_id, task_id) = (s.key.member, s.key.task);
                let thread = "told".to_owned();
                let reminder = cf_ledger::Reminder { member_id, task_id, head, run_gen: 0, thread, sent_at_ms: 1 };
                assert_eq!(s.rt.board.ledger().reminder_set(&reminder).unwrap(), cf_ledger::ReminderSet::Written);
            }
            s.rt.start_for(s.key);
        } else {
            s.start_with_nothing_to_read();
        }
        s.asks().await;
        assert_eq!(s.lines_started_on().last(), Some(&expected), "mail {mail}, reminded {reminded}");
        assert_eq!(s.live(|live| live.telling.role_boot_submitted()), expected.is_some());
    }
}

/// `T-3533` as it was: its harness has a question of its own before it starts, which the person answers.
/// Nothing may be typed there from then on, and nothing needs to be.
#[tokio::test(flavor = "multi_thread")]
async fn a_question_answered_at_startup_holds_nothing_back() {
    let s = Silent::seated(MemberRole::Worker, as_codex());
    s.person(BoardCall::MemberStart { name: "seat".into() });
    s.asks().await;
    s.reports("blocked").await;
    s.person_presses(b"\x1b[B");
    s.person_presses(b"\r");
    s.reports("idle").await;
    let later = s.left_alone();
    let held = s.live(|live| live.telling.held(later, Some(1)));
    assert_eq!((held, s.lines_started_on()), (None, vec![Some(text::POINTER_MCP.to_owned())]));
    s.reports("working").await;
    s.until("its turn", |s| s.live(|live| live.telling.in_turn())).await;
    let (scope, _conn) = s.links();
    let (pass, before) = (s.live(|live| live.grant.clone()), s.unread());
    s.rt.handle_member(&scope, Some(&pass), None, Some("its own"), None, BoardCall::Inbox).unwrap();
    assert!(s.unread() < before);
}

/// A click, and no word of the person's (`T-3533`): no turn can prove the conversation, as only the line
/// would begin one. Left alone, the terminal is started again on it, and on its conversation.
#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_touched_before_any_turn_is_started_again_on_the_line() {
    let (s, _link) = Silent::idle_as_codex().await;
    let first = s.pane();
    s.person_presses(CLICK);
    s.mail();
    s.step_at(s.rt.uptime_ms().as_u64() + 1_000);
    assert_eq!(s.running().as_deref(), Some(first.pane_id()), "the person may be at it");
    s.left_alone();
    s.started_again(&first).await;
    assert_eq!(s.starts(), [Some(KEPT.to_owned()), Some(KEPT.to_owned())]);
    assert_eq!(s.lines_started_on(), [None, Some(text::POINTER_MCP.to_owned())]);
    assert_eq!(s.unread(), 1);

    // What they wrote and did not send, what they sent and Codex has yet to take up, the conversation they
    // asked for, and one that had a turn.
    let kept: [(bool, &[&[u8]]); 4] = [
        (false, &[CLICK, b"half a thought"]),
        (false, &[CLICK, b"do this", b"\r"]),
        (false, &[b"/new", b"\r"]),
        (true, &[CLICK]),
    ];
    for (turn, keys) in kept {
        let (s, _link) = Silent::idle_as_codex().await;
        let first = s.pane();
        if turn {
            s.reports("working").await;
            s.until("its turn", |s| s.live(|live| live.telling.in_turn())).await;
            s.reports("done").await;
            s.until("its end", |s| !s.live(|live| live.telling.in_turn())).await;
        }
        keys.iter().for_each(|keys| s.person_presses(keys));
        s.mail();
        s.left_alone();
        assert_eq!(s.running().as_deref(), Some(first.pane_id()), "turn {turn}, {keys:?}");
    }
}

/// Its member rests, or is kept from starting otherwise: the touched terminal is left running and held as
/// what it is, not as one told and not read, and it is started again once that is over, with no key of the
/// person's (`T-3546`).
#[tokio::test(flavor = "multi_thread")]
async fn a_touched_terminal_of_a_member_that_rests_is_started_again_once_the_rest_is_over() {
    let cases: [(bool, Step, Step); 2] = [
        (
            true,
            |s| s.rt.board.ledger().member_cooldown_set(s.key.member, NOW + 5_000, "errors").unwrap(),
            |s| s.rt.board.ledger().member_cooldown_clear(s.key.member).unwrap(),
        ),
        (false, |s| s.rt.set_paused(s.project.id, true), |s| s.rt.set_paused(s.project.id, false)),
    ];
    for (rests, begins, ends) in cases {
        let (s, _link) = Silent::idle_as_codex().await;
        let first = s.pane();
        s.person_presses(CLICK);
        s.mail();
        begins(&s);
        let later = s.left_alone();
        assert_eq!(s.running().as_deref(), Some(first.pane_id()), "rests {rests}");
        let (held, told) = s.live(|live| (live.telling.held(later, Some(1)), live.telling.told()));
        assert_eq!((held, told), (Some(Hold::ThreadUnconfirmed), (None, 0)), "rests {rests}");
        assert!(s.told().is_empty(), "rests {rests}: {:?}", s.told());
        // The end of a rest is waited for by the clock. What ends the other wakes the board.
        assert_eq!(s.sleeps(later).is_some_and(|ms| ms <= 5_100), rests);
        ends(&s);
        s.step_at(later);
        s.started_again(&first).await;
        assert_eq!(s.lines_started_on().last(), Some(&Some(text::POINTER_MCP.to_owned())), "rests {rests}");
    }
}

/// The harness runs a prompt's hook as it begins the turn, and the report of that turn waits for the board's
/// turn while the hook does not: the hook can be heard first (`T-3546`).
#[tokio::test(flavor = "multi_thread")]
async fn a_prompts_hook_heard_before_its_turns_report_proves_the_conversation() {
    for starts in [None, Some(false), Some(true)] {
        let harness = Mute { as_codex: true, names_itself: true, ..Mute::default() };
        let s = Silent::started(MemberRole::Chief, harness).await;
        s.reports("idle").await;
        let _link = s.links();
        let root = r#","source":"cli""#;
        sessions::codex_thread_proof::write_rollout(s.tmp.path(), "root-1", &s.project.dir, root);
        let hook = || {
            let call = starts.map_or(BoardCall::Started, |starts| BoardCall::TeamNews {
                told: None,
                compacted: false,
                starts,
                ends: false,
            });
            let pass = s.live(|live| live.grant.clone());
            s.rt.handle(Some(&pass), None, Some("root-1"), None, call).unwrap();
        };
        let proven = || s.live(|live| (live.telling.in_turn(), live.telling.thread_fresh()));
        s.person_presses(b"hi");
        s.person_presses(b"\r");
        // Of no turn its harness reports: it may be of a conversation left.
        hook();
        {
            let _turn = s.rt.turn.lock().unwrap();
            s.pane().write_input(b"\nworking\n").unwrap();
            let deadline = Instant::now() + PATIENCE;
            while s.pane().snapshot().root_status.is_none_or(|root| root.state != ProgramState::Working) {
                assert!(Instant::now() < deadline, "its report");
                std::thread::sleep(Duration::from_millis(5));
            }
            hook();
            assert_eq!((proven(), s.conversation()), ((false, false), None), "{starts:?}");
        }
        s.until("its turn", |s| s.live(|live| live.telling.in_turn())).await;
        assert_eq!(proven(), (true, true), "{starts:?}");
        s.until("its conversation written down", |s| s.conversation().as_deref() == Some("root-1")).await;
        assert!(proven().1, "{starts:?}");
    }
}

/// Two seats of one host, each with a message waiting and no terminal.
fn two_waiting(starts_alone: bool) -> (Silent, Silent) {
    let first = Silent::seated(MemberRole::Chief, Mute { starts_alone, ..Mute::default() });
    let second = first.beside();
    for seat in [&first, &second] {
        seat.mail();
    }
    (first, second)
}

/// The same, once a pass has started the first of them.
async fn one_coming_up() -> (Silent, Silent) {
    let (first, second) = two_waiting(true);
    first.with_the_turn(|| first.rt.deliver());
    first.asks().await;
    (first, second)
}

/// Any report releases the next start, even in another project. Waiting out the deadline is harmless.
#[tokio::test(flavor = "multi_thread")]
async fn one_that_starts_alone_waits_until_the_one_before_it_reports_or_ten_seconds() {
    for state in ["idle", "working", "blocked", "clear"] {
        let (first, next) = one_coming_up().await;
        let at = first.start() + 1;
        next.pass_at(at);
        assert_eq!(next.running(), None, "{state}");
        first.reports(state).await;
        next.pass_at(at);
        assert!(next.running().is_some(), "{state}");
    }

    let (first, next) = one_coming_up().await;
    let opens = first.start() + 10_000;
    assert_eq!(first.sleeps(first.start()), Some(10_000));
    next.pass_at(opens - 1);
    assert_eq!((next.running(), next.sleeps(opens - 1)), (None, Some(1)));
    assert_eq!((next.told(), next.rt.slots()[&next.key].failed_starts), (vec![], 0));
    assert!(!next.rt.slots()[&next.key].unreported_restart_spent);
    assert_eq!(next.shown_held(Viewer::Person).0.as_deref(), Some(Hold::NoPane.reason()));
    next.pass_at(opens);
    assert!(next.running().is_some());
    // The original terminal still has a minute from its query to report.
    let after_both = next.start() + 10_000;
    assert_eq!(first.sleeps(after_both), Some(first.asked() + 60_000 - after_both));
}

#[tokio::test(flavor = "multi_thread")]
async fn those_that_do_not_start_alone_are_started_together() {
    let (first, next) = two_waiting(false);
    first.pass_at(first.rt.uptime_ms().as_u64());
    assert!(first.running().is_some() && next.running().is_some());
}

/// A manual start in another project can publish a terminal while cleanup has the turn free.
#[tokio::test(flavor = "multi_thread")]
async fn a_manual_start_during_cleanup_defers_the_restart_and_keeps_its_process_notes() {
    let (waiting, manual) = two_waiting(true);
    let (rt, key) = (&waiting.rt, waiting.key);
    let prior = rt.previous_conversation(key);
    let incident = LinkIncident { relaunched: true, ..LinkIncident::new(text::BoardLinkNotice::Lost, rt.wall_now()) };
    rt.slots().insert(
        key,
        TerminalSlot {
            link_incident: Some(incident),
            link_start_owed: true,
            link_restart: Some(lifecycle::LinkRestart::Taken { run_gen: 1, prior }),
            ..Default::default()
        },
    );
    let now = rt.uptime_ms();
    assert!(!rt.waits_to_start(key, now));
    rt.start_for_with_cleanup(key, now, || {
        assert!(rt.turn.try_lock().is_ok());
        manual.start_with_nothing_to_read();
        assert!(rt.waits_to_start(key, now));
        SeenTo { ended: vec!["node (12)".into()], ..Default::default() }
    });
    assert_eq!((waiting.running(), waiting.starts().len()), (None, 1));
    {
        let slots = rt.slots();
        assert!(slots[&key].link_start_owed);
        assert_eq!(slots[&key].ended_before, ["node (12)"]);
    }
    manual.asks().await;
    manual.reports("idle").await;
    waiting.pass_at(now.as_u64());
    assert_eq!(waiting.starts().len(), 2);
    assert!(!rt.slots()[&key].link_start_owed);
    waiting.asks().await;
    waiting.reports("idle").await;
    assert!(format!("{:?}", waiting.calls(BoardCall::Inbox)).contains("node (12)"));
}

/// A quota retry checks its saved conversation before it claims the schedule.
#[tokio::test(flavor = "multi_thread")]
async fn a_manual_start_during_lookup_leaves_the_scheduled_retry_due() {
    let (waiting, manual) = two_waiting(true);
    let (rt, key) = (&waiting.rt, waiting.key);
    let ledger = rt.board.ledger();
    ledger.conversation_set(key.member, key.task, "mute", KEPT, 1).unwrap();
    waiting.schedule_retry_now();
    let manual = Arc::new(manual);
    let other = Arc::clone(&manual);
    *waiting.harness.on_lookup.lock().unwrap() = Some(Box::new(move || {
        assert!(other.rt.turn.try_lock().is_ok());
        other.start_with_nothing_to_read();
    }));
    waiting.with_the_turn(|| rt.run_due_retries());
    assert_eq!((waiting.running(), waiting.starts().len()), (None, 1));
    assert_eq!(ledger.member_retries_scheduled().unwrap().len(), 1);
    manual.asks().await;
    manual.reports("idle").await;
    waiting.with_the_turn(|| rt.run_due_retries());
    assert_eq!(waiting.starts(), [None, Some(KEPT.to_owned())]);
    assert!(ledger.member_retries_scheduled().unwrap().is_empty());
}

/// A failed `--after` resume leaves its predecessor available to ordinary conversation lookup.
#[tokio::test(flavor = "multi_thread")]
async fn a_report_before_unread_delivery_cannot_resume_a_failed_predecessor() {
    let worker = Silent::seated(MemberRole::Worker, Mute { starts_alone: true, ..Mute::default() });
    let (rt, key) = (&worker.rt, worker.key);
    let ledger = rt.board.ledger();
    let previous = ledger.task_add(worker.project.id, "Earlier", "Decide.", 1).unwrap();
    ledger.conversation_set(key.member, Some(previous.id), "mute", KEPT, 1).unwrap();
    ledger.conversation_archive_for_task(previous.id, 2, false).unwrap();
    ledger.task_set_continue_from(key.task.unwrap(), Some(previous.id)).unwrap();
    worker.mail();
    rt.start_for(key);
    worker.asks().await;
    assert_eq!(worker.starts(), [Some(KEPT.to_owned())]);
    let blocker = worker.beside();
    blocker.start_with_nothing_to_read();
    blocker.asks().await;
    worker.pane().write_input(b"\n\x04").unwrap();
    worker.until("fresh start owed", |s| s.rt.slots()[&key].start_as_new).await;
    assert!(
        matches!(rt.check_conversation_off_turn(key), Some(lifecycle::ConvCheck::Checked(name, true)) if name == KEPT)
    );
    let now = rt.uptime_ms();
    rt.deliver_with(now, || {
        assert!(rt.slots()[&key].start_as_new);
        assert!(rt.next_unread(key).is_some());
        assert!(rt.waits_to_start(key, now));
        rt.reported(blocker.key, &blocker.running().unwrap(), Some((ProgramState::Idle, None)));
        assert!(!rt.waits_to_start(key, now));
    });
    assert_eq!(worker.running(), None);
    rt.start_for(key);
    assert!(rt.slots()[&key].start_as_new);
    worker.pass_at(now.as_u64());
    assert!(worker.running().is_some());
    assert_eq!(worker.starts(), [Some(KEPT.to_owned()), None, None]);
}

/// A fresh conversation after a failed resume is still owed even with no mail to start it for.
#[tokio::test(flavor = "multi_thread")]
async fn start_as_new_waits_for_a_report_an_exit_or_ten_seconds_then_starts_once() {
    for release in ["report", "exit", "timeout"] {
        let first = Silent::started(MemberRole::Chief, Mute { starts_alone: true, ..Mute::default() }).await;
        let next = first.beside();
        next.rt.slots().entry(next.key).or_default().start_as_new = true;
        let start = first.start();
        for at in [start, start + 9_999] {
            next.pass_at(at);
            // A manual start could have arrived after the delivery loop's first check.
            next.rt.start_as_new_at(next.key, UptimeMs::from_raw(at));
            assert!(next.rt.slots()[&next.key].start_as_new, "{release}");
            assert_eq!((next.running(), next.starts().len()), (None, 1), "{release}");
        }

        let mut at = start + 9_999;
        match release {
            "report" => first.reports("idle").await,
            "exit" => first.ends_by_itself().await,
            _ => at += 1,
        }
        next.pass_at(at);
        assert!(next.running().is_some(), "{release}");
        assert!(!next.rt.slots()[&next.key].start_as_new, "{release}");
        next.pass_at(at + 1);
        assert_eq!(next.starts(), [None, None], "{release}");
    }
}

/// A report or exit alone wakes the running host well before its ten-second deadline.
#[tokio::test(flavor = "multi_thread")]
async fn a_report_or_the_end_of_the_one_before_it_wakes_the_host_for_the_next() {
    for ends in [false, true] {
        let (first, next) = two_waiting(true);
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let looping = tokio::spawn(Arc::clone(&first.rt).run(stopped));
        first.until("the first", |s| s.running().is_some()).await;
        first.asks().await;
        // It is not started again once it ends.
        first.mark_all_read();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(next.running(), None, "{ends}");
        let since = Instant::now();
        first.pane().write_input(if ends { b"\n\x04" } else { b"\nidle\n" }).unwrap();
        next.until("the next", |s| s.running().is_some()).await;
        assert!(since.elapsed() < Duration::from_secs(5), "{ends}: {:?}", since.elapsed());
        stop.send(true).unwrap();
        looping.await.unwrap();
    }
}

/// Both manual starts run at once. If both lose status, they restart one at a time without alerts.
#[tokio::test(flavor = "multi_thread")]
async fn two_that_lost_their_status_together_are_started_again_one_by_one() {
    let (first, next) = two_waiting(true);
    for seat in [&first, &next] {
        seat.person(BoardCall::MemberStart { name: "seat".into() });
        assert!(!seat.rt.slots()[&seat.key].unreported_restart_spent);
    }
    first.asks().await;
    next.asks().await;
    let (was, next_was) = (first.pane(), next.pane());
    first.pass_at(first.asked().max(next.asked()) + 60_000);
    // The end of each is confirmed on its own: the next pass may start either.
    let ended = |seat: &Silent| {
        let slots = seat.rt.slots();
        slots[&seat.key].live.is_none() && slots[&seat.key].start_blocked().is_none()
    };
    first.until("both ended", |_| ended(&first) && ended(&next)).await;

    assert!(!was.snapshot().alive && !next_was.snapshot().alive);
    let both_spent = || {
        let slots = first.rt.slots();
        slots[&first.key].unreported_restart_spent && slots[&next.key].unreported_restart_spent
    };
    assert!(both_spent());
    first.with_the_turn(|| first.rt.deliver());
    let (running, waiting, prior) =
        if first.running().is_some() { (&first, &next, &next_was) } else { (&next, &first, &was) };
    running.asks().await;
    for _ in 0..5 {
        first.with_the_turn(|| first.rt.deliver());
        assert!(both_spent());
    }
    assert_eq!((waiting.running(), waiting.told(), first.starts().len()), (None, vec![], 3));
    running.reports("idle").await;
    waiting.started_again(prior).await;
    assert!(waiting.rt.slots()[&waiting.key].unreported_restart_spent);
    waiting.reports("idle").await;
    for seat in [&first, &next] {
        seat.rt.deliver();
        assert!(format!("{:?}", seat.calls(BoardCall::Inbox)).contains("Look at this."));
        assert_eq!(seat.told(), Vec::<String>::new());
        assert!(!seat.rt.slots()[&seat.key].unreported_restart_spent);
    }
    assert_eq!(first.starts().len(), 4);
}

/// Resume starts every requested terminal immediately and returns the complete list.
#[tokio::test(flavor = "multi_thread")]
async fn a_resumed_project_starts_all_that_start_alone_at_once() {
    let first = Silent::seated(MemberRole::Chief, Mute { starts_alone: true, ..Mute::default() });
    member_on(&first.rt, &first.project, "counsel", MemberRole::Counsel, "mute", None);
    first.person(BoardCall::ProjectClose);
    let reply = first.person(BoardCall::ProjectResume);
    let BoardReply::ProjectResumed { started, not_started, .. } = reply else { panic!("{reply:?}") };
    assert_eq!((started, not_started.len(), first.starts().len()), (vec!["seat".into(), "counsel".into()], 0, 2));
}

/// When a shared limit resets, the second retry stays due until the first reports.
#[tokio::test(flavor = "multi_thread")]
async fn retries_that_fall_due_together_are_started_one_by_one() {
    let (first, next) = two_waiting(true);
    let ledger = first.rt.board.ledger();
    first.schedule_retry_now();
    next.schedule_retry_now();
    let pass = || first.with_the_turn(|| first.rt.run_due_retries());
    let due = || ledger.member_retries_scheduled().unwrap().len();
    pass();
    first.asks().await;
    pass();
    assert_eq!((next.running(), due()), (None, 1));
    first.reports("idle").await;
    pass();
    assert!(next.running().is_some());
    assert_eq!(due(), 0);
}
