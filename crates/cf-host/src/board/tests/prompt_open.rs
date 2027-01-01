//! agy 1.6.5 and Claude Code 2.1.358 can keep reporting `working` across turns during background
//! work. The board may deliver a message and must keep the terminal alive.

use cf_proto::Osc7501Record;

use super::*;

const CURRENT: &str = "rg-current";
/// Another run of the same member's, over by now.
const ENDED: &str = "rg-ended";

struct Terminal {
    rt: Arc<BoardRuntime>,
    project: cf_ledger::Project,
    key: PaneKey,
    pane_id: String,
    pane: Arc<PaneHandle>,
    _tmp: tempfile::TempDir,
}

impl Terminal {
    /// A member at work on a real pane that only echoes its input.
    async fn at_work(role: MemberRole) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let project = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &project, "chief", MemberRole::Chief, "mock", None);
        let key = if role == MemberRole::Chief {
            PaneKey::own(chief.id)
        } else {
            let worker = member_on(&rt, &project, "w1", role, "mock", None);
            routed_task_on(&rt, &project, &worker)
        };
        for grant in [CURRENT, ENDED] {
            rt.board.ledger().run_grant_issue(grant, key.member, key.task, 1, 10_000).unwrap();
        }
        let mut cfg = PaneConfig::new("/bin/cat", tmp.path().to_string_lossy().into_owned());
        cfg.inherit = Some(Vec::new());
        let pane_id = rt.panes.spawn(cfg).unwrap();
        let pane = rt.panes.get(&pane_id).unwrap();
        let live = dummy_live_pane(&pane_id, CURRENT, Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
        rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
        let it = Self { rt, project, key, pane_id, pane, _tmp: tmp };
        it.reports(ProgramState::Idle).await;
        it.reports(ProgramState::Working).await;
        it
    }

    async fn reports(&self, state: ProgramState) {
        self.reports_from("antigravity", state, None).await;
    }

    async fn reports_from(&self, app: &str, state: ProgramState, msg: Option<&str>) {
        let root = Osc7501Record {
            state,
            kind: None,
            app: Some(app.to_owned()),
            id: None,
            progress: None,
            msg: msg.map(str::to_owned),
            blocked_seq: None,
        };
        self.pane.inject_fallback_status(root);
        let snap = self.pane.snapshot();
        self.rt.heard(self.key, &self.pane_id, &self.pane, snap.root_status, &snap.sub_statuses).await;
    }

    fn arrives(&self, body: &str) -> i64 {
        let note = cf_ledger::NewMessage {
            project_id: self.project.id,
            to: Party::Member(self.key.member),
            from: Party::Person,
            task_id: self.key.task,
            kind: cf_proto::MessageKind::Note,
            body,
            reply_to: None,
            subject_member_id: None,
        };
        self.rt.board.ledger().message_add(&note, 1).unwrap().id
    }

    fn calls(&self, grant: &str, call: BoardCall) -> Result<BoardReply, BoardError> {
        self.rt.handle(Some(grant), Some("p"), None, None, call)
    }

    fn finish_task(&self) {
        let worker = self.rt.board.caller(Some(CURRENT)).unwrap();
        let task = self.key.task.unwrap();
        self.rt.board.task_finish(&worker, Some(task), "done").unwrap();
        assert!(matches!(self.rt.accept(&Caller::Person, &self.project, task), Err(BoardError::Refused(_))));
    }

    fn accept_and_check_closed(&self) {
        let accept =
            BoardCall::TaskAccept { task_id: cf_proto::board::task_label(self.key.task.unwrap()), outcome: None };
        let reply = self.rt.handle(None, Some("p"), None, None, accept).unwrap();
        assert!(matches!(reply, BoardReply::Accept { .. }));
        assert!(!self.rt.slots().contains_key(&self.key));
        assert!(self.pane.wait_ended());
    }

    /// Its hook before a turn's first model call.
    fn turn_starts(&self) {
        self.calls(CURRENT, BoardCall::TeamNews { told: None, compacted: false, starts: false, ends: false }).unwrap();
    }

    fn live<T>(&self, f: impl FnOnce(&LivePane) -> T) -> T {
        f(self.rt.slots()[&self.key].live.as_ref().unwrap())
    }

    /// The board looks at it twice: a line and its Enter, where both may go.
    fn told(&self) -> Option<i64> {
        self.rt.step(self.key);
        self.rt.step(self.key);
        self.live(|live| live.telling.told().0)
    }

    fn held(&self) -> Option<cf_engine::Hold> {
        let newest = self.rt.next_unread(self.key);
        self.live(|live| live.telling.held(self.rt.uptime_ms().as_u64(), newest))
    }

    /// What its inbox brings, and whether that is what this turn had already.
    fn reads(&self) -> (Vec<String>, bool) {
        match self.calls(CURRENT, BoardCall::Inbox).unwrap() {
            BoardReply::Inbox { messages, again, .. } => (messages.into_iter().map(|m| m.body).collect(), again),
            other => panic!("expected Inbox, got {other:?}"),
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.pane.kill();
    }
}

#[tokio::test]
async fn messages_reach_an_open_prompt_one_a_turn_while_background_work_goes_on() {
    let t = Terminal::at_work(MemberRole::Chief).await;
    let first = t.arrives("first");
    assert_eq!((t.told(), t.held()), (None, Some(cf_engine::Hold::Working)));

    // Another run's hook, still on its way, says nothing of this one.
    assert!(matches!(t.calls(ENDED, BoardCall::PromptOpen), Ok(BoardReply::Heard)));
    assert_eq!(t.told(), None);

    assert!(matches!(t.calls(CURRENT, BoardCall::PromptOpen), Ok(BoardReply::Heard)));
    assert_eq!(t.told(), Some(first));
    t.turn_starts();
    assert!(t.live(|live| live.telling.about_to_read() && live.telling.at_work()));
    assert_eq!(t.reads(), (vec!["first".to_owned()], false));

    // In that same turn a second read gives the same, and nothing more is typed.
    let second = t.arrives("second");
    assert_eq!(t.reads(), (vec!["first".to_owned()], true));
    assert_eq!((t.told(), t.held()), (None, Some(cf_engine::Hold::Working)));
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    assert_eq!(t.told(), Some(second));
    t.turn_starts();
    assert_eq!(t.reads(), (vec!["second".to_owned()], false));

    // The person starts a turn before the board can type a line.
    t.arrives("third");
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    t.turn_starts();
    assert_eq!(t.reads(), (vec!["third".to_owned()], false));
    assert_eq!(t.reads(), (vec!["third".to_owned()], true));
    assert_eq!(t.pane.snapshot().root_status.map(|root| root.state), Some(ProgramState::Working));
}

#[tokio::test]
async fn a_session_start_or_compaction_leaves_the_prompt_open_for_the_next_line() {
    let t = Terminal::at_work(MemberRole::Chief).await;
    t.arrives("first");
    assert_eq!(t.reads(), (vec!["first".to_owned()], false));
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    let compact = BoardCall::TeamNews { told: None, compacted: true, starts: false, ends: false };
    let start = BoardCall::TeamNews { told: None, compacted: false, starts: true, ends: false };
    for (session, call) in [
        (Some("current"), compact.clone()),
        (None, compact),
        (Some("cleared"), BoardCall::Started),
        (Some("new"), start),
    ] {
        t.rt.handle(Some(CURRENT), Some("p"), session, None, call).unwrap();
        assert!(t.live(|live| !live.telling.at_work() && live.read_this_turn.is_some()), "{session:?}");
    }
    let next = t.arrives("next");
    assert_eq!(t.told(), Some(next));
    t.turn_starts();
    assert!(t.live(|live| live.telling.at_work()));
    assert_eq!(t.reads(), (vec!["next".to_owned()], false));
}

/// A read before the open prompt is recovery evidence for the earlier turn alone.
/// The board's next line can fail before the agent reads it.
#[tokio::test]
async fn an_error_before_reading_the_next_line_at_an_open_prompt_retries_only_an_ordinary_failure() {
    use cf_engine::telling::ERROR_RETRY_DELAY_MS;

    for case in ["ordinary", "refused", "rested"] {
        let t = Terminal::at_work(MemberRole::Worker).await;
        let first = t.arrives("first");
        assert_eq!(t.reads(), (vec!["first".to_owned()], false));
        t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
        let second = t.arrives("second");
        assert_eq!(t.told(), Some(second));
        t.calls(CURRENT, BoardCall::Started).unwrap();
        assert!(t.live(|live| live.read_before_prompt == Some(first) && live.telling.about_to_read()));

        if case == "rested" {
            assert!(!t.rt.error_streaks.record(t.key.member, CONSECUTIVE_ERROR_COOLDOWN_AFTER));
        }
        let refused = (case == "refused").then(|| refusal(cf_harness::record::Refused::Rate));
        t.reports(ProgramState::Error).await;
        let seq = t.live(|live| live.error_seq);
        let stood = t.rt.uptime_ms().as_u64() + 3_000;
        t.rt.error_stood_at(t.key, &t.pane_id, seq, Some("API Error".into()), (refused, None), || UptimeMs(stood));
        assert_eq!(t.rt.next_unread(t.key), Some(second));
        let mut telling = t.live(|live| live.telling.clone());
        let due = stood + ERROR_RETRY_DELAY_MS;
        if case == "ordinary" {
            assert_eq!(telling.next(due - 1, Some(second), false), Step::Nothing);
            assert_eq!(telling.next(due, Some(second), false), Step::TypeLine { upto: second });
        } else {
            // Even a later Idle must not restore ordinary delivery retries.
            telling.status(stood + 1, Some(ProgramState::Idle));
            assert_eq!(telling.next(due, Some(second), false), Step::Nothing, "{case}");
            assert_eq!(telling.held(due, Some(second)), Some(cf_engine::Hold::Errored), "{case}");
        }
    }
}

#[tokio::test]
async fn claude_worker_prompt_submit_stops_enter_retries_before_the_first_tool_call() {
    let t = Terminal::at_work(MemberRole::Worker).await;
    let ledger = t.rt.board.ledger();
    ledger.task_set_blind(t.key.task.unwrap(), true).unwrap();
    let first = t.arrives("first");
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    t.reports_from("claude-code", ProgramState::Working, Some("1 shell still running")).await;
    assert_eq!(t.told(), Some(first));
    t.calls(CURRENT, BoardCall::Started).unwrap();
    // No next OSC state or tool use while the model thinks beyond the Enter grace.
    let later = t.rt.uptime_ms().as_u64() + cf_engine::telling::TYPED_GRACE_MS + 1;
    let mut telling = t.live(|live| live.telling.clone());
    assert!(telling.at_work() && telling.about_to_read());
    assert_eq!(telling.next(later, Some(first), false), Step::Nothing);
    assert_eq!(telling.held(later, Some(first)), Some(cf_engine::Hold::Working));
    assert_eq!(ledger.conversation_of(t.key.member, t.key.task).unwrap(), None);
    assert_eq!(t.reads(), (vec!["first".to_owned()], false));
}

/// A notification may start a turn without UserPromptSubmit. Its first board call can
/// itself be Inbox. Only the transition at the open prompt retires the previous replay.
#[tokio::test]
async fn a_worker_reads_fresh_at_an_open_prompt_even_without_board_input_or_a_start_hook() {
    for start in [Some(BoardCall::Started), Some(BoardCall::MidTurnCheck), None] {
        let t = Terminal::at_work(MemberRole::Worker).await;
        t.arrives("first");
        assert_eq!(t.reads(), (vec!["first".to_owned()], false));
        let second = t.arrives("second");
        assert_eq!(t.reads(), (vec!["first".to_owned()], true));
        t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
        t.calls(ENDED, BoardCall::Started).unwrap();
        assert!(t.live(|live| !live.telling.at_work() && live.read_this_turn.is_some()));
        if let Some(call) = start {
            t.calls(CURRENT, call).unwrap();
            assert!(t.live(|live| live.telling.at_work() && live.read_this_turn.is_none()));
        }
        assert_eq!(t.reads(), (vec!["second".to_owned()], false));
        t.arrives("third");
        t.calls(CURRENT, BoardCall::Started).unwrap();
        assert_eq!(t.reads(), (vec!["second".to_owned()], true));
        let marker = t.rt.board.ledger().turn_under_way(t.key.member).unwrap();
        assert_eq!(marker, Some((10_000, Some(second), text::CutBy::Host.code())));
        assert_eq!(t.live(LivePane::read_in_reported_turn), Some(second));
        t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
        t.reports(ProgramState::Idle).await;
        assert_eq!(t.live(LivePane::read_in_reported_turn), None);
    }
}

#[tokio::test]
async fn interruption_keeps_the_last_read_across_a_background_turn_without_new_mail() {
    let t = Terminal::at_work(MemberRole::Chief).await;
    let first = t.arrives("first");
    assert_eq!(t.reads(), (vec!["first".to_owned()], false));
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    t.turn_starts();
    assert_eq!(t.reads(), (Vec::new(), false));
    assert!(t.rt.end_pane(t.key));
    let marker = t.rt.board.ledger().turn_under_way(t.key.member).unwrap();
    assert_eq!(marker, Some((10_000, Some(first), text::CutBy::Person.code())));
}

/// A worker's sessionless start or, if that hook failed, its own first call must close
/// the prompt before the next mid-turn check. A second message can already be waiting.
#[tokio::test]
async fn a_worker_without_quiet_keeps_the_second_message_out_of_the_live_turn() {
    for start in
        [Some(BoardCall::Started), Some(BoardCall::TaskShow { task_id: None }), Some(BoardCall::ProjectList), None]
    {
        let t = Terminal::at_work(MemberRole::Worker).await;
        let first = t.arrives("first");
        t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
        t.calls(ENDED, BoardCall::Started).unwrap();
        assert_eq!(t.told(), Some(first));
        if let Some(call) = start {
            t.calls(CURRENT, call).unwrap();
            assert!(t.live(|live| live.telling.at_work() && live.telling.about_to_read()));
        }
        let second = t.arrives("second");
        assert_eq!(t.reads(), (vec!["first".to_owned()], false));
        assert_eq!((t.told(), t.held()), (None, Some(cf_engine::Hold::Working)));
        assert_eq!(t.reads(), (vec!["first".to_owned()], true));
        assert_eq!(t.rt.next_unread(t.key), Some(second));

        t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
        assert_eq!(t.told(), Some(second));
    }
}

#[tokio::test]
async fn a_mid_turn_check_closes_the_prompt_when_no_start_hook_was_heard() {
    let t = Terminal::at_work(MemberRole::Worker).await;
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    t.calls(CURRENT, BoardCall::MidTurnCheck).unwrap();
    assert!(t.live(|live| live.telling.at_work()));
    t.arrives("first");
    assert_eq!((t.told(), t.held()), (None, Some(cf_engine::Hold::Working)));
}

#[tokio::test]
async fn an_open_prompt_revokes_the_desktop_lease_and_its_waiters() {
    use std::future::Future as _;
    use std::task::{Context, Waker};

    use crate::desktop::session_lock::DESKTOP_LOCK_PATH_ENV;
    use crate::lease::{LeaseAcquireRequest, LeaseError};

    let t = Terminal::at_work(MemberRole::Worker).await;
    let controller = t.rt.desktop().controller();
    let lock = t._tmp.path().join("desktop.lock");
    controller.configure_session_lock(&Env::from_pairs([(DESKTOP_LOCK_PATH_ENV, lock.as_os_str())]));
    controller.seed_identity("host", "boot", "Test");
    controller.supervise_arm(1, Some("host"), Some("boot"), None).unwrap();
    let request = LeaseAcquireRequest {
        host_id: "host".into(),
        host_label: "Test".into(),
        session_label: None,
        project_id: t.project.id,
        project_incarnation: t.rt.lookup_live_project_incarnation(&t.project).unwrap(),
        project_slug: t.project.slug.clone(),
        member_id: t.key.member,
        member: "w1".into(),
        task_db_id: t.key.task,
        task_id: t.key.task.map(cf_proto::board::task_label),
        run_gen: 1,
        turn_epoch: t.rt.slots()[&t.key].desktop_turn_seq,
        action_mode: None,
        ttl_ms: None,
    };
    let slot = controller.acquire_op_slot(request.clone()).await.unwrap();
    let mut waiter = std::pin::pin!(controller.acquire_op_slot(request));
    assert!(waiter.as_mut().poll(&mut Context::from_waker(Waker::noop())).is_pending());
    t.calls(ENDED, BoardCall::PromptOpen).unwrap();
    assert!(controller.snapshot().holder.is_some());
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    assert!(controller.snapshot().holder.is_none());
    assert!(matches!(waiter.await, Err(LeaseError::Revoked)));
    t.calls(CURRENT, BoardCall::Started).unwrap();
    assert!(matches!(controller.begin_op(slot, "listApps", false), Err(LeaseError::Revoked)));
}

#[tokio::test]
async fn desktop_calls_require_the_current_active_turn_even_when_working_never_ends() {
    use cf_proto::{CapabilityMode, HarnessEffectiveIntegration};

    let t = Terminal::at_work(MemberRole::Chief).await;
    let rt = &t.rt;
    let project = rt.lookup_live_project_incarnation(&t.project).unwrap();
    let program = t.pane.program().unwrap();
    let pid = program.pid;
    rt.programs().known.push(MemberProgram {
        member_id: t.key.member,
        pane_id: t.pane_id.clone(),
        program,
        identity: None,
    });
    rt.host_capabilities_set(None, Some(CapabilityMode::ConsensFlow), None).unwrap();
    rt.record_launched_capabilities(
        t.key,
        LaunchedCapabilities {
            harness: "mock".into(),
            revision: 1,
            run_gen: 1,
            effective_browser: HarnessEffectiveIntegration::Native,
            effective_computer: HarnessEffectiveIntegration::ConsensFlow,
            custom_args_browser_fallback: false,
            custom_args_computer_fallback: false,
        },
    );
    let verify = |epoch| {
        rt.verify_desktop_peer_and_live_turn(
            t.project.id,
            "p",
            project,
            t.key.member,
            "chief",
            None,
            1,
            CURRENT,
            pid,
            Some(&t.pane_id),
            epoch,
        )
    };
    let first = verify(None).unwrap().turn_epoch;
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    t.reports(ProgramState::Working).await;
    assert!(t.live(|live| live.telling.in_turn()));
    assert!(verify(None).unwrap_err().to_string().contains("not in an active turn"));
    assert!(verify(Some(first)).is_err());

    // A background task can wake a standing seat without a prompt submission.
    t.arrives("next");
    assert!(matches!(
        t.calls(CURRENT, BoardCall::MidTurnCheck),
        Ok(BoardReply::MidTurn { count: 1, read_role: false })
    ));
    assert!(verify(Some(first)).unwrap_err().to_string().contains("turn ended"));
    let next = verify(None).unwrap().turn_epoch;
    assert_eq!(next, first + 1);
    t.calls(CURRENT, BoardCall::MidTurnCheck).unwrap();
    verify(Some(next)).unwrap();

    // A changed status may be the first indication of a new turn.
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    t.reports(ProgramState::Blocked).await;
    t.reports(ProgramState::Working).await;
    assert!(verify(Some(next)).is_err());
    assert_eq!(verify(None).unwrap().turn_epoch, next + 1);

    // A shell left running cannot claim a turn by calling desktop. When desktop
    // is Claude's first tool, its root PreToolUse hook marks the turn first.
    let status = || rt.call_for_desktop(Some(pid), Some(CURRENT), Some("p"), BoardCall::DesktopStatus, None);
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    assert!(status().await.unwrap_err().to_string().contains("not in an active turn"));
    t.calls(CURRENT, BoardCall::Started).unwrap();
    assert!(matches!(status().await.unwrap().reply, BoardReply::DesktopStatus { .. }));
    let current = verify(None).unwrap().turn_epoch;
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    rt.set_desktop_in_turn_for_test(t.key.member, t.key.task, true);
    assert!(verify(None).is_err());
    assert_eq!(rt.slots()[&t.key].desktop_turn_seq, current);
}

#[tokio::test]
async fn accepting_a_finished_task_ends_its_terminal_with_background_work_at_the_prompt() {
    let t = Terminal::at_work(MemberRole::Worker).await;
    t.finish_task();
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    assert!(t.live(|live| live.telling.in_turn() && !live.telling.at_work()));
    t.accept_and_check_closed();
}

#[tokio::test]
async fn a_finished_task_can_be_accepted_while_blocked_or_in_error() {
    for state in [ProgramState::Blocked, ProgramState::Error] {
        let t = Terminal::at_work(MemberRole::Worker).await;
        t.finish_task();
        t.reports(state).await;
        assert!(t.live(|live| live.telling.state() == Some(state) && live.telling.at_work()));
        t.accept_and_check_closed();
    }
}

#[tokio::test]
async fn an_open_prompt_wakes_delivery_and_announces_the_change() {
    let t = Terminal::at_work(MemberRole::Chief).await;
    // Drain the status report's permit before listening for the hook.
    let _ = std::pin::pin!(t.rt.wake.notified()).as_mut().enable();
    let mut wake = std::pin::pin!(t.rt.wake.notified());
    assert!(!wake.as_mut().enable());
    let mut changes = t.rt.subscribe();

    t.calls(ENDED, BoardCall::PromptOpen).unwrap();
    assert!(!wake.as_mut().enable() && changes.is_empty());
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    assert!(wake.as_mut().enable());
    assert_eq!(changes.try_recv().unwrap().0, t.project.slug);
    assert!(changes.is_empty());
}

/// Ending its terminal would end the work (agy 1.6.5 has its commands end with it).
#[tokio::test]
async fn background_work_keeps_its_terminal_from_every_end_that_waits_for_rest() {
    let t = Terminal::at_work(MemberRole::Chief).await;
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    let now = UptimeMs(t.rt.uptime_ms().as_u64() + 4_800_000);
    assert!(t.live(|live| live.telling.in_turn() && !live.is_at_rest(now) && !live.ends_with_nothing_cut(now)));
    assert!(t.rt.slot_rest_blocker(t.key, now).is_some());
    t.reports(ProgramState::Done).await;
    assert!(t.live(|live| !live.telling.in_turn() && live.is_at_rest(now)));
}

#[tokio::test]
async fn say_reports_a_queue_only_during_the_agents_own_turn() {
    let t = Terminal::at_work(MemberRole::Chief).await;
    let queued = || {
        let call = BoardCall::Say { to: "chief".to_owned(), body: "hello".to_owned(), task_id: None };
        let BoardReply::Message { queued_while_working, .. } = t.rt.handle(None, Some("p"), None, None, call).unwrap()
        else {
            panic!("expected Message");
        };
        queued_while_working
    };
    assert!(queued());
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    assert!(!queued());
    t.turn_starts();
    assert!(queued());
}

/// A report with no live pass cannot open a prompt or restart a different seat (`M-302`).
#[tokio::test]
async fn an_open_prompt_does_not_rearm_failed_starts_or_start_a_stopped_seat() {
    let t = Terminal::at_work(MemberRole::Chief).await;
    let rt = &t.rt;
    let counsel = member_on(rt, &t.project, "counsel", MemberRole::Counsel, "mock", None);
    rt.board.ledger().member_set_stopped(counsel.id, true).unwrap();
    let worker = member_on(rt, &t.project, "w1", MemberRole::Worker, "mock", None);
    let held = routed_task_on(rt, &t.project, &worker);
    rt.slots().entry(held).or_default().failed_starts = START_TRIES;
    super::recovery::message_in(rt, &t.project, held, Party::Person, held.task, cf_proto::MessageKind::Note);
    let refused = rt.handle(None, Some("p"), None, None, BoardCall::PromptOpen);
    assert!(matches!(refused, Err(BoardError::NotAllowed(_))), "{refused:?}");
    assert!(t.live(|live| live.telling.at_work()));
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    rt.deliver();
    assert_eq!(rt.slots()[&held].failed_starts, START_TRIES);
    assert!(rt.slots()[&held].live.is_none());
    assert!(rt.slots().get(&PaneKey::own(counsel.id)).is_none_or(|slot| slot.live.is_none()));
    assert!(rt.board.ledger().member(counsel.id).unwrap().unwrap().stopped);
}

#[tokio::test]
async fn done_after_an_open_prompt_turn_still_counts_earlier_read_as_read_work() {
    let t = Terminal::at_work(MemberRole::Worker).await;
    t.arrives("first");
    assert_eq!(t.reads(), (vec!["first".to_owned()], false));
    t.calls(CURRENT, BoardCall::PromptOpen).unwrap();
    t.calls(CURRENT, BoardCall::Started).unwrap();
    assert!(t.live(|live| live.read_this_turn.is_none() && live.read_before_prompt.is_some()));
    let end = t.rt.record_report(t.key, &t.pane_id, Some((ProgramState::Done, None))).expect("turn end");
    assert!(end.read_work);
}
