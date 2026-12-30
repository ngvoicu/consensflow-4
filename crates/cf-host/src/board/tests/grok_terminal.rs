//! What the board types into Grok Build's terminal, and when it does not: in an error, where a card may
//! take the keys for its options, in a screen the person's command opened, and in the picker it opens
//! itself where it cannot take its conversation up. The terminal is one the board started, on a program
//! that reports what is typed to it and keeps every other line.

use cf_harness::record::{Refusal, Refused};

use cf_engine::telling::{ERROR_RETRY_DELAY_MS, PERSON_QUIET_MS};

use super::*;

const PATIENCE: Duration = Duration::from_secs(30);

const OLD: &str = "4f1c2d3e-0000-4000-8000-000000000001";
const NEW: &str = "4f1c2d3e-0000-4000-8000-000000000002";
const PICKED: &str = "4f1c2d3e-0000-4000-8000-000000000003";

/// `as_it` of what the board asks of its adapter; a program of the test's in its terminal.
struct StandIn {
    as_it: Arc<dyn Harness>,
    kept: PathBuf,
    conversation: Named,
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

    fn names_a_conversation(&self, args: &[String]) -> bool {
        self.as_it.names_a_conversation(args)
    }

    fn record_at(
        &self,
        place: &cf_harness::record::RecordPlace<'_>,
        name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        self.as_it.record_at(place, name)
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let script = r#"/bin/stty -echo
            printf '%s' "$GROK_CONFIG" > "${0%.*}.config"
            printf 'started\n' >> "$0"
            printf '\033]7501;state=idle\007'
            while IFS= read -r line; do
                case "$line" in
                    7501*) printf '\033]%s\007' "$line" ;;
                    *) printf '%s\n' "$line" >> "$0" ;;
                esac
            done"#;
        let launch = self.as_it.launch(member);
        LaunchSpec {
            program: "/bin/sh".to_owned(),
            args: vec!["-c".to_owned(), script.to_owned(), self.kept.to_string_lossy().into_owned()],
            status: StatusSource { settle_ms: 0, first_turn_within_ms: 0, passive_permission_block: None },
            conversation: self.conversation,
            env: launch.env,
            briefed: launch.briefed,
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
        Self::started_after(as_it, Named::NotKept, &[], |_, _| {}).await
    }

    /// A Chief whose last conversation was `OLD`, of which these are left in Grok's home.
    async fn started_on_old(transcript: bool, session: bool) -> Self {
        Self::started_after(Arc::new(cf_harness::Grok), Named::AsAsked, &[], |home, write_down| {
            let grok = home.join(".grok/agent-host");
            if transcript {
                let folder = grok.join("projects/p/agent-transcripts").join(OLD);
                std::fs::create_dir_all(&folder).unwrap();
                std::fs::write(folder.join(format!("{OLD}.jsonl")), "{}").unwrap();
            }
            if session {
                std::fs::create_dir_all(grok.join("sessions").join(OLD)).unwrap();
            }
            write_down(OLD);
        })
        .await
    }

    async fn started_after(
        as_it: Arc<dyn Harness>,
        conversation: Named,
        args: &[String],
        before: impl FnOnce(&Path, &dyn Fn(&str)),
    ) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let kept = tmp.path().join("kept.txt");
        let id = as_it.id();
        let harness = StandIn { as_it, kept: kept.clone(), conversation };
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(harness)]);
        let project = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, id, None);
        rt.board.ledger().member_change(chief.id, id, None, None, None, args).unwrap();
        before(tmp.path(), &|name| rt.board.ledger().conversation_set(chief.id, None, id, name, 1).unwrap());
        rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
        for waiting in rt.board.ledger().unread_for_member(chief.id).unwrap() {
            rt.board.ledger().mark_read(&[waiting.id], 1).unwrap();
        }
        let terminal = Self { rt, project, key: PaneKey::own(chief.id), kept, _tmp: tmp };
        terminal.until("its prompt", |t| t.live(|live| live.telling.idle_seen())).await;
        terminal.mail();
        terminal
    }

    /// Its harness's hook names the session it is in.
    fn hook_names(&self, session: &str) {
        let grant = self.live(|live| live.grant.clone());
        self.rt.handle(Some(&grant), None, Some(session), None, BoardCall::Started).unwrap();
    }

    /// Waits until what woke the board so far is past.
    async fn nothing_wakes_the_board(&self) {
        while tokio::time::timeout(Duration::from_millis(200), self.rt.wake.notified()).await.is_ok() {}
    }

    /// Whether the board was asked to look at its terminals since it last was: `Notify` keeps one.
    fn woke_the_board(&self) -> bool {
        std::pin::pin!(self.rt.wake.notified()).as_mut().enable()
    }

    /// The conversation it would be started on again, and those before it.
    fn conversations(&self) -> (Option<String>, Vec<String>) {
        let ledger = self.rt.board.ledger();
        let now = ledger.conversation_of(self.key.member, None).unwrap().map(|(_, name)| name);
        let before = ledger.earlier_conversations(self.key.member).unwrap();
        (now, before.into_iter().filter_map(|one| one.name).collect())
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

/// Its transcript alone is not what `--resume` opens: without the session beside it, a new conversation
/// is begun and the one before kept for the history.
#[tokio::test(flavor = "multi_thread")]
async fn grok_is_resumed_only_where_it_still_has_the_session() {
    for (transcript, session) in [(true, true), (true, false), (false, true), (false, false)] {
        let t = Terminal::started_on_old(transcript, session).await;
        let resumed = transcript && session;
        let took_up = t.live(|live| live.took_up.as_ref().map(|old| old.name.clone()));
        assert_eq!(took_up.as_deref(), resumed.then_some(OLD), "{transcript} {session}");
        assert_eq!(t.live(|live| live.expected_resume_id.clone()), took_up);
        assert_eq!(t.conversations().0.as_deref() == Some(OLD), resumed, "{transcript} {session}");
        // One it cannot take up is waited for by nobody: its first message is typed at once.
        t.passes(t.now(), &[0, 300]);
        t.is_entered(&[usize::from(!resumed)]).await;
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn manual_grok_resume_holds_the_role_and_mail_until_the_expected_session_starts() {
    for args in [vec![format!("-r{OLD}")], vec!["--resume".to_owned(), OLD.to_owned()]] {
        let t = Terminal::started_after(Arc::new(cf_harness::Grok), Named::NotKept, &args, |_, _| {}).await;
        assert!(t.live(|live| live.took_up.is_none() && live.expected_resume_id.as_deref() == Some(OLD)));
        assert!(t.live(|live| live.telling.role_boot_due()));
        t.passes(t.now(), &[0, 300, 5_000]);
        assert_eq!(t.held(t.now()), Some(cf_engine::Hold::Starting));
        assert_eq!(t.entered(), [0]);
        t.hook_names(NEW);
        t.passes(t.now(), &[0, 300, 600_000, 600_300]);
        assert_eq!(t.held(t.now()), Some(cf_engine::Hold::ScreenOpen));
        assert_eq!(t.entered(), [0]);
        t.hook_names(OLD);
        t.passes(t.now(), &[0, 300]);
        t.is_entered(&[1]).await;
        assert_eq!(t.conversations(), (None, vec![]));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_grok_fork_or_a_change_of_uuid_case_does_not_open_a_picker() {
    let resume = format!("-r{}", OLD.to_ascii_uppercase());
    for (args, session) in [(vec![resume.clone()], OLD), (vec![resume, "--fork-session".to_owned()], NEW)] {
        let t = Terminal::started_after(Arc::new(cf_harness::Grok), Named::NotKept, &args, |_, _| {}).await;
        assert_eq!(t.live(|live| live.telling.held_for_a_session()), session == OLD);
        t.hook_names(session);
        assert!(t.live(|live| live.expected_resume_id.is_none()));
        t.passes(t.now(), &[0, 300]);
        t.is_entered(&[1]).await;
    }
}

/// Grok reports idle before it is known whether it took its conversation up. Where the session it then
/// names is another, a picker is open on it: the conversation stays the one to come back to, and
/// nothing is typed.
#[tokio::test(flavor = "multi_thread")]
async fn nothing_is_typed_into_the_picker_of_a_resume_that_missed() {
    let t = Terminal::started_on_old(true, true).await;
    t.passes(t.now(), &[0, 300, 5_000]);
    assert_eq!(t.held(t.now()), Some(cf_engine::Hold::Starting));

    for _ in 0..2 {
        t.hook_names(NEW);
        t.passes(t.now(), &[0, 300, 600_000, 600_300]);
        assert_eq!(t.held(t.now() + 600_000), Some(cf_engine::Hold::ScreenOpen));
        assert_eq!((t.conversations(), t.entered()), ((Some(OLD.to_owned()), Vec::new()), vec![0]));
    }

    // The person closes the picker, and so stays in the new session: it is used, and written down.
    t.rt.write_person_input(t.pane().pane_id(), b"\x1b").unwrap();
    t.passes(t.now() + PERSON_QUIET_MS, &[0, 300]);
    t.is_entered(&[1]).await;
    assert_eq!(t.conversations().0.as_deref(), Some(OLD));
    t.reports("working", ProgramState::Working).await;
    t.hook_names(NEW);
    assert_eq!(t.conversations(), (Some(NEW.to_owned()), vec![OLD.to_owned()]));
}

/// A session picked there is the person's choice, and is told what waits.
#[tokio::test(flavor = "multi_thread")]
async fn the_session_picked_after_a_resume_that_missed_is_the_conversation() {
    let t = Terminal::started_on_old(true, true).await;
    t.nothing_wakes_the_board().await;
    t.hook_names(NEW);
    assert!(!t.woke_the_board(), "the picker is open");
    t.hook_names(PICKED);
    assert!(t.woke_the_board());
    assert_eq!(t.conversations(), (Some(PICKED.to_owned()), vec![OLD.to_owned()]));
    t.passes(t.now(), &[0, 300]);
    t.is_entered(&[1]).await;
}

/// On a real login Grok reports nothing after it has named the session it took up: that alone has the
/// board look at the terminal again, long before its wait for the name runs out.
#[tokio::test(flavor = "multi_thread")]
async fn the_line_is_typed_as_soon_as_a_resumed_grok_names_its_session() {
    let t = Terminal::started_on_old(true, true).await;
    t.passes(t.now(), &[0, 300]);
    assert_eq!(t.held(t.now()), Some(cf_engine::Hold::Starting));
    t.nothing_wakes_the_board().await;

    let named = t.now();
    t.hook_names(OLD);
    assert!(t.woke_the_board());
    t.passes(named, &[0, 300]);
    t.is_entered(&[1]).await;
    // Each later call names it too, and changes nothing.
    t.nothing_wakes_the_board().await;
    t.hook_names(OLD);
    assert!(!t.woke_the_board());
}

/// Its settings of the person's own, which the host was started with, reach it, with the model and the
/// effort of the member set in them.
#[tokio::test(flavor = "multi_thread")]
async fn grok_is_started_with_the_persons_own_settings_and_the_members_model() {
    let own = r#"{"models":{"default":"theirs","web_search":"theirs-too"},"ui":{"theme":"dark"}}"#;
    for (model, models) in [
        (None, serde_json::json!({"default": "theirs", "web_search": "theirs-too"})),
        (Some("grok-4.7"), serde_json::json!({"default": "grok-4.7", "web_search": "theirs-too"})),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let kept = tmp.path().join("kept.txt");
        let grok = StandIn { as_it: Arc::new(cf_harness::Grok), kept: kept.clone(), conversation: Named::NotKept };
        let env = Env::from_pairs([("HOME", tmp.path().to_str().unwrap()), ("GROK_CONFIG", own)]);
        let rt = make_runtime_in(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(grok)], env);
        let project = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "grok", model);
        rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
        let t = Terminal { rt, project, key: PaneKey::own(chief.id), kept, _tmp: tmp };
        t.until("its prompt", |t| t.live(|live| live.telling.idle_seen())).await;

        let config = std::fs::read(t.kept.with_extension("config")).unwrap();
        let config: serde_json::Value = serde_json::from_slice(&config).unwrap();
        assert_eq!(config, serde_json::json!({"models": models, "ui": {"theme": "dark"}}), "{model:?}");
    }
}

/// Once it is heard to be in the conversation it took up it is told, and the session a `/new` begins
/// then, also before any turn, takes that one's place.
#[tokio::test(flavor = "multi_thread")]
async fn a_new_session_after_a_resume_that_worked_is_the_conversation() {
    for message_first in [true, false] {
        let t = Terminal::started_on_old(true, true).await;
        t.hook_names(OLD);
        assert_eq!(t.conversations(), (Some(OLD.to_owned()), Vec::new()));
        if message_first {
            t.passes(t.now(), &[0, 300]);
            t.is_entered(&[1]).await;
            t.reports("working", ProgramState::Working).await;
            t.reports("idle", ProgramState::Idle).await;
        }
        t.person_types("/new");
        t.hook_names(NEW);
        assert_eq!(t.conversations(), (Some(NEW.to_owned()), vec![OLD.to_owned()]), "{message_first}");
        let before = 1 + usize::from(message_first);
        t.is_entered(&[before]).await;
        t.passes(t.now() + PERSON_QUIET_MS, &[0, 300]);
        t.is_entered(&[before + 1]).await;
    }
}
