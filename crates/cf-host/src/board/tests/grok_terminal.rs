//! What the board types into Grok Build's terminal, and when it does not: in an error, where a card may
//! take the keys for its options, and in a screen the person's command opened. The terminal is one the
//! board started, on a program that reports what is typed to it and keeps every other line.

use cf_harness::record::{Refusal, Refused};

use cf_engine::telling::{ERROR_RETRY_DELAY_MS, PERSON_QUIET_MS};

use super::*;

const PATIENCE: Duration = Duration::from_secs(30);

/// `as_it` of what the board asks of its adapter; a program of the test's in its terminal.
struct StandIn {
    as_it: Arc<dyn Harness>,
    kept: PathBuf,
}

impl Harness for StandIn {
    fn id(&self) -> &'static str {
        self.as_it.id()
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn may_tell_in_error(&self) -> bool {
        self.as_it.may_tell_in_error()
    }

    fn no_screen_commands(&self) -> &'static [&'static str] {
        self.as_it.no_screen_commands()
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let script = r#"/bin/stty -echo
            printf 'started\n' >> "$0"
            printf '\033]7501;state=idle\007'
            while IFS= read -r line; do
                case "$line" in
                    7501*) printf '\033]%s\007' "$line" ;;
                    *) printf '%s\n' "$line" >> "$0" ;;
                esac
            done"#;
        LaunchSpec {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned(), self.kept.to_string_lossy().into_owned()],
            status: StatusSource { settle_ms: 0, first_turn_within_ms: 0, passive_permission_block: None },
            ..MockHarness(self.id()).launch(member)
        }
    }
}

/// A Chief on it, at its prompt with one message waiting. It began a turn of the board's, that fails.
struct Terminal {
    rt: Arc<BoardRuntime>,
    project: cf_ledger::Project,
    key: PaneKey,
    kept: PathBuf,
    _tmp: tempfile::TempDir,
}

impl Terminal {
    async fn started(as_it: Arc<dyn Harness>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let kept = tmp.path().join("kept.txt");
        let id = as_it.id();
        let harness = StandIn { as_it, kept: kept.clone() };
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(harness)]);
        let project = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, id, None);
        rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
        for waiting in rt.board.ledger().unread_for_member(chief.id).unwrap() {
            rt.board.ledger().mark_read(&[waiting.id], 1).unwrap();
        }
        let terminal = Self { rt, project, key: PaneKey::own(chief.id), kept, _tmp: tmp };
        terminal.until("its prompt", |t| t.live(|live| live.telling.idle_seen())).await;
        terminal.mail();
        terminal
    }

    fn mail(&self) {
        recovery::unread_in(&self.rt, &self.project, self.key);
    }

    async fn until(&self, what: &str, holds: impl Fn(&Self) -> bool) {
        let deadline = Instant::now() + PATIENCE;
        while !holds(self) {
            assert!(
                Instant::now() < deadline,
                "not seen: {what}; it was entered {:?}, and is {:?}",
                self.entered(),
                self.pane_id().map(|_| self.live(|live| live.telling.clone()))
            );
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    #[track_caller]
    fn live<T>(&self, look: impl FnOnce(&mut LivePane) -> T) -> T {
        look(self.rt.slots().get_mut(&self.key).unwrap().live.as_mut().unwrap())
    }

    fn pane_id(&self) -> Option<String> {
        self.rt.slots().get(&self.key).and_then(|slot| slot.live.as_ref()).map(|live| live.pane_id.clone())
    }

    fn pane(&self) -> Arc<PaneHandle> {
        self.rt.panes.get(&self.pane_id().unwrap()).unwrap()
    }

    fn person_types(&self, line: &str) {
        for keys in [line.as_bytes(), b"\r"] {
            self.rt.write_person_input(self.pane().pane_id(), keys).unwrap();
        }
    }

    /// Its harness reports `said`, in OSC 7501's words.
    fn says(&self, said: &str) {
        self.pane().write_input(format!("7501;{said}\n").as_bytes()).unwrap();
    }

    async fn reports(&self, state: &str, is: ProgramState) {
        self.says(&format!("state={state}"));
        self.until(state, |t| t.live(|live| live.telling.state() == Some(is))).await;
    }

    /// The turn of the board's line fails, in `refusal` or an error of no provider's, with
    /// `unread_as_it_stands` come to the head meanwhile, or the first message unread still. Gives when.
    async fn fails(&self, refusal: Option<Refusal>, unread_as_it_stands: bool) -> u64 {
        self.passes(self.now(), &[0, 300]);
        self.is_entered(&[1]).await;
        self.reports("working", ProgramState::Working).await;
        if unread_as_it_stands {
            let ledger = self.rt.board.ledger();
            ledger.mark_read(&[self.rt.next_unread(self.key).unwrap()], 1).unwrap();
            self.mail();
        }
        self.reports("error", ProgramState::Error).await;
        let seq = self.live(|live| live.error_seq);
        let stood = self.now();
        let said = refusal.is_none().then(|| "API Error: 500".to_owned());
        self.rt.error_stood_at(self.key, &self.pane_id().unwrap(), seq, said, (refusal, None), || {
            UptimeMs::from_raw(stood)
        });
        stood
    }

    /// How many lines that are no report were entered in it, in each of its runs.
    fn entered(&self) -> Vec<usize> {
        let kept = std::fs::read_to_string(&self.kept).unwrap_or_default();
        kept.split("started\n").skip(1).map(|run| run.lines().count()).collect()
    }

    fn now(&self) -> u64 {
        self.rt.uptime_ms().as_u64()
    }

    /// The board's passes `after` each of these from `from`: a line is typed by one and entered by
    /// the next.
    fn passes(&self, from: u64, after: &[u64]) {
        for at in after {
            with_the_turn(&self.rt, || {
                self.rt.more_may_have_arrived(self.key);
                self.rt.step_at(self.key, || UptimeMs::from_raw(from + at));
            });
        }
    }

    fn held(&self, at: u64) -> Option<cf_engine::Hold> {
        let newest = self.rt.next_unread(self.key);
        assert!(newest.is_some(), "a message waits for it");
        self.live(|live| live.telling.held(at, newest))
    }

    async fn is_entered(&self, lines: &[usize]) {
        self.until("the board's line", |t| t.entered() == lines).await;
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        if let Some(pane) = self.pane_id().and_then(|id| self.rt.panes.get(&id)) {
            pane.kill();
        }
    }
}

/// The turn its line began fails with nothing read. Another harness is told of the message again after a
/// minute, in its error. Grok Build is typed nothing there, and is told once its error is over.
#[tokio::test(flavor = "multi_thread")]
async fn grok_alone_is_typed_nothing_while_its_error_stands() {
    let harnesses: [(Arc<dyn Harness>, bool); 2] =
        [(Arc::new(cf_harness::Grok), false), (Arc::new(cf_harness::Devin), true)];
    for (harness, told_in_error) in harnesses {
        let t = Terminal::started(harness).await;
        let ran_on = t.pane_id();
        let stood = t.fails(None, false).await;
        t.passes(stood, &[0, 300, ERROR_RETRY_DELAY_MS, ERROR_RETRY_DELAY_MS + 300]);
        if told_in_error {
            t.is_entered(&[2]).await;
            continue;
        }
        assert_eq!(t.held(stood + 2_000_000), Some(cf_engine::Hold::Errored));
        t.reports("idle", ProgramState::Idle).await;
        assert_eq!((t.entered(), t.pane_id()), (vec![1], ran_on));
        t.mail();
        t.passes(t.now(), &[0, 300]);
        t.is_entered(&[2]).await;
    }
}

/// A message that comes while an error of no provider's stands, or came just before: the terminal is
/// ended with nothing typed to it, and the one that follows it is told.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_starts_an_errored_grok_again_and_is_told_there() {
    for unread_as_it_stands in [false, true] {
        let t = Terminal::started(Arc::new(cf_harness::Grok)).await;
        let failed = t.pane();
        let stood = t.fails(None, unread_as_it_stands).await;
        if !unread_as_it_stands {
            t.passes(stood, &[0]);
            assert_eq!(t.pane_id().as_deref(), Some(failed.pane_id()));
            t.mail();
        }
        t.passes(stood, &[0]);
        assert_eq!(t.pane_id(), None, "taken by the pass that would have typed the line");
        t.until("the line in the terminal that follows", |t| {
            t.rt.deliver();
            t.entered() == [1, 1]
        })
        .await;
        assert!(!failed.snapshot().alive);
    }
}

/// What its provider refused is not tried again for a message, whether that waited as the turn was
/// refused or comes later. A rate limit is over in a moment: a later message starts it again.
#[tokio::test(flavor = "multi_thread")]
async fn no_message_starts_a_refused_grok_again() {
    for (words, refused, runs_on) in [
        (
            "Example is not included in your weekly usage: Buy credits or switch to a Grok model to continue.",
            Refused::ModelUnavailable,
            true,
        ),
        ("You hit your weekly limit: Buy credits or upgrade to continue.", Refused::Usage, false),
        ("You've hit your spending cap.", Refused::Credits, false),
        ("Rate limit exceeded", Refused::Rate, true),
    ] {
        let t = Terminal::started(Arc::new(cf_harness::Grok)).await;
        let ran_on = t.pane_id();
        let refusal = Refusal::of(None, None, words, Some(NOW)).unwrap();
        assert_eq!(refusal.refused, refused, "{words}");
        let stood = t.fails(Some(refusal), true).await;
        for later_message in [false, true] {
            if later_message && refused == Refused::Rate {
                break;
            }
            if later_message {
                t.mail();
            }
            t.passes(stood, &[0, 300, ERROR_RETRY_DELAY_MS]);
            t.rt.deliver();
            let runs = t.pane_id();
            assert_eq!(runs, ran_on.clone().filter(|_| runs_on), "{words}: {later_message}");
            assert_eq!(t.entered(), [1], "{words}: {later_message}");
        }
    }
}

/// Grok Build 2.0.31 reports nothing as it draws its Welcome page for `/new` and `/clear`, and the
/// board's line begins a turn there. After any other command, and after `/new` of another harness,
/// a screen may be open.
#[tokio::test(flavor = "multi_thread")]
async fn the_line_is_typed_after_groks_new_and_after_no_other_command() {
    let cases: [(Arc<dyn Harness>, &str, bool); 7] = [
        (Arc::new(cf_harness::Grok), "/new", true),
        (Arc::new(cf_harness::Grok), "/clear", true),
        (Arc::new(cf_harness::Grok), "/new extra", false),
        (Arc::new(cf_harness::Grok), "/model", false),
        (Arc::new(cf_harness::Grok), "/resume", false),
        (Arc::new(cf_harness::Grok), "/dashboard", false),
        (Arc::new(cf_harness::Devin), "/new", false),
    ];
    for (harness, command, typed) in cases {
        let id = harness.id();
        let t = Terminal::started(harness).await;
        t.person_types(command);
        t.is_entered(&[1]).await;
        let quiet = t.now() + PERSON_QUIET_MS;
        assert_eq!(t.held(t.now()), Some(cf_engine::Hold::PersonAtIt), "{id} {command}");
        assert_eq!(t.held(quiet), (!typed).then_some(cf_engine::Hold::ScreenOpen), "{id} {command}");
        t.passes(quiet, &[0, 300]);
        if typed {
            t.is_entered(&[2]).await;
        }
    }
}

/// If the person types `/new` or `/clear` while Grok stands in an error, a later message must not
/// end the terminal and take up the old errored conversation again.
#[tokio::test(flavor = "multi_thread")]
async fn a_message_does_not_restart_a_grok_terminal_after_new_in_an_error() {
    for command in ["/new", "/clear"] {
        let t = Terminal::started(Arc::new(cf_harness::Grok)).await;
        let ran_on = t.pane_id();
        let stood = t.fails(None, true).await;
        t.person_types(command);
        t.is_entered(&[2]).await;
        t.mail();
        let quiet = stood.max(t.now()) + PERSON_QUIET_MS;
        assert_eq!(t.held(quiet), Some(cf_engine::Hold::Errored), "{command}");
        t.passes(quiet, &[0, 300, ERROR_RETRY_DELAY_MS]);
        t.rt.deliver();
        assert_eq!(t.pane_id(), ran_on, "{command}: terminal should stay open");
        assert_eq!(t.entered(), [2], "{command}: nothing typed in Error");
    }
}
