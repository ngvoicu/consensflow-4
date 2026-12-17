//! `BCC-01` / `BCC-A1` host tests: reassigning proven-exhausted, unread, non-quota `Queued`
//! dispatches through `BoardCall::TaskAssign`, retiring any live executor behind `StopGuard`
//! with atomic grant revocation, enforcing all host exclusions, preventing inbox receipt races,
//! handling unconfirmed stops (`teardown::inject_unconfirmed`), and replaying `op_id` receipts.
#![cfg(unix)]

use super::*;
use cf_engine::telling::{ENTER_AGAIN, PERSON_QUIET_MS, TOLD_AGAIN, TYPED_GRACE_MS};
use cf_ledger::{HeldWhy, Refusal, RefusalCoverage, RefusalKind};
use cf_proto::{MessageKind, TaskState, Withheld};
use member_link::{LinkLoss, LinkState};
use teardown::{inject_unconfirmed, with_delayed_result, ControlledPane, Ends, PATIENCE};

struct Scene {
    ends: Ends,
    w2: cf_ledger::Member,
    w3: cf_ledger::Member,
    owner_pass: String,
    task_id: i64,
    sole_id: i64,
}

impl Scene {
    fn new() -> Self {
        let ends = Ends::new(MemberRole::Worker);
        let ledger = ends.rt.board.ledger();
        let task_id = ends.key.task.unwrap();
        // Reset the task created by `Ends::new` to a clean unread `Queued` dispatch on `seat`.
        ledger.task_set_state(task_id, TaskState::Queued, 1).unwrap();
        let sole = ledger
            .message_add(
                &cf_ledger::NewMessage {
                    project_id: ends.project.id,
                    to: Party::Member(ends.seat),
                    from: Party::Member(ends.owner),
                    task_id: Some(task_id),
                    kind: MessageKind::Task,
                    body: &format!("T-{task_id}: Build\n\nBuild it."),
                    reply_to: None,
                    subject_member_id: None,
                },
                1,
            )
            .unwrap();
        let w2 = member_on(&ends.rt, &ends.project, "w2", MemberRole::Worker, "stand", None, None);
        let w3 = member_on(&ends.rt, &ends.project, "w3", MemberRole::Worker, "stand", None, None);
        // Live grant for the owning lead (`owner`), matching its dummy live pane.
        let owner_pass = format!("{GRANT_PREFIX}owner-{}", Uuid::new_v4());
        ledger.run_grant_issue(&owner_pass, ends.owner, None, 1, NOW).unwrap();
        ends.rt.slots().get_mut(&PaneKey::own(ends.owner)).unwrap().live.as_mut().unwrap().grant = owner_pass.clone();
        Self { ends, w2, w3, owner_pass, task_id, sole_id: sole.id }
    }

    fn key(&self) -> PaneKey {
        self.ends.key
    }

    fn label(&self) -> String {
        cf_proto::board::task_label(self.task_id)
    }

    /// Spawns a real controlled plain pane (no opted-in board link) on `self.key()`.
    fn plain_pane(&self) -> ControlledPane {
        let pane = self.ends.pane(self.key());
        self.ends.live(self.key(), |live| {
            live.link = None;
            live.supports_mcp = false;
        });
        pane
    }

    /// Drives `self.key()`'s live pane `Telling` to `NotStarted` (`GaveUp::Stuck`) and records
    /// the ledger's `task.told` + `sole.said_unreached` notice.
    fn exhaust_stuck(&self) {
        let sole_id = self.sole_id;
        let now = self.ends.rt.uptime_ms().as_u64();
        self.ends.live(self.key(), |live| {
            let mut t = now.saturating_sub(25_000);
            live.telling.status(t, Some(ProgramState::Idle));
            t += 1_000;
            assert_eq!(live.telling.next(t, Some(sole_id), false), Step::TypeLine { upto: sole_id });
            live.telling.line_typed(t, sole_id);
            t += 250;
            assert_eq!(live.telling.next(t, Some(sole_id), false), Step::PressEnter);
            live.telling.enter_pressed(t);
            for _ in 0..ENTER_AGAIN {
                t += TYPED_GRACE_MS;
                assert_eq!(live.telling.next(t, Some(sole_id), false), Step::PressEnter);
                live.telling.enter_pressed(t);
            }
            t += TYPED_GRACE_MS;
            assert_eq!(live.telling.next(t, Some(sole_id), false), Step::Nothing);
            assert_eq!(live.telling.exhausted_unread(now, Some(sole_id)), Some(GaveUp::Stuck));
        });
        assert!(self
            .ends
            .rt
            .board
            .tell_of(
                self.ends.seat,
                Some(self.task_id),
                &Trouble::NotReached { why: "notified, but no turn started", gave_up: GaveUp::Stuck },
            )
            .unwrap());
    }

    /// Drives `self.key()`'s live pane `Telling` to `ToldNotRead` (`GaveUp::NotRead`) and records
    /// the ledger's `task.told` + `sole.said_unreached` notice.
    fn exhaust_not_read(&self) {
        let sole_id = self.sole_id;
        let now = self.ends.rt.uptime_ms().as_u64();
        self.ends.live(self.key(), |live| {
            let mut t = now.saturating_sub(25_000);
            live.telling.status(t, Some(ProgramState::Idle));
            for _ in 0..=TOLD_AGAIN {
                t += 500;
                assert_eq!(live.telling.next(t, Some(sole_id), false), Step::TypeLine { upto: sole_id });
                live.telling.line_typed(t, sole_id);
                t += 250;
                assert_eq!(live.telling.next(t, Some(sole_id), false), Step::PressEnter);
                live.telling.enter_pressed(t);
                t += 100;
                live.telling.status(t, Some(ProgramState::Working));
                t += 100;
                live.telling.status(t, Some(ProgramState::Done));
            }
            assert_eq!(live.telling.exhausted_unread(now, Some(sole_id)), Some(GaveUp::NotRead));
        });
        assert!(self
            .ends
            .rt
            .board
            .tell_of(
                self.ends.seat,
                Some(self.task_id),
                &Trouble::NotReached { why: "notified twice without reading its inbox", gave_up: GaveUp::NotRead },
            )
            .unwrap());
    }

    fn assign(&self, pass: Option<&str>, op_id: Option<&str>, to: &str) -> Result<BoardReply, BoardError> {
        self.ends.rt.handle(
            pass,
            Some("p"),
            None,
            op_id,
            BoardCall::TaskAssign { task_id: self.label(), member: to.to_owned() },
        )
    }

    fn deliveries_to(&self, member_id: i64) -> Vec<cf_ledger::Message> {
        self.ends
            .rt
            .board
            .ledger()
            .messages_of(self.ends.project.id)
            .unwrap()
            .into_iter()
            .filter(|m| {
                m.to == Party::Member(member_id)
                    && m.kind == MessageKind::Task
                    && m.task_id == Some(self.task_id)
                    && m.withheld.is_none()
            })
            .collect()
    }
}

/// `BCC-01` / `BCC-A1`: `Telling::Stuck` and `Telling::NotRead` on a live pane retire the old
/// executor behind `StopGuard`, revoke its grant, deliver once to `w2`, withhold the old unread
/// message with `Withheld::Replaced`, and free `seat`'s slot for its next FIFO lined task.
#[tokio::test]
async fn bcc_host_reassigns_stuck_and_not_read_retiring_executor_behind_stop_guard() {
    for mode in ["stuck", "not_read"] {
        let s = Scene::new();
        // Queue a second task in `seat`'s line to verify FIFO dispatch when `seat`'s slot frees.
        let queued_next =
            s.ends.rt.board.task_new_given(&Caller::Person, &s.ends.project, "Follow-up", "After.", "seat").unwrap();
        assert_eq!(queued_next.state, TaskState::Lined);

        let pane = s.plain_pane();
        if mode == "stuck" {
            s.exhaust_stuck();
        } else {
            s.exhaust_not_read();
        }
        let reply = s.assign(Some(&s.owner_pass), None, "w2").unwrap_or_else(|e| panic!("{mode}: {e}"));
        let BoardReply::Task { task } = reply else { panic!("{reply:?}") };
        assert_eq!(task.state, TaskState::Queued, "{mode}");
        assert_eq!(task.assignee.as_deref(), Some("w2"), "{mode}");

        // Old executor was really stopped and its grant revoked.
        pane.assert_ended();
        let grant = s.ends.rt.board.ledger().run_grant_lookup(&pane.pass).unwrap().unwrap();
        assert!(grant.revoked_at_ms.is_some(), "{mode}: old grant must be revoked");
        assert!(s.ends.rt.slots().get(&s.key()).is_none(), "{mode}: old slot forgotten");

        // Delivered once to w2, old Task message is Withheld::Replaced (not read_at_ms).
        let msgs = s.deliveries_to(s.w2.id);
        assert_eq!(msgs.len(), 1, "{mode}");
        assert!(!msgs[0].body.contains("began this task"), "{mode}: {}", msgs[0].body);
        let old = s.ends.rt.board.ledger().message(s.sole_id).unwrap().unwrap();
        assert_eq!(old.withheld, Some(Withheld::Replaced), "{mode}");
        assert_eq!(old.read_at_ms, None, "{mode}");

        // Seat's freed slot dispatched `queued_next` in FIFO order.
        let next = s.ends.rt.board.ledger().task(queued_next.id).unwrap().unwrap();
        assert_eq!((next.state, next.assignee), (TaskState::Queued, Some(s.ends.seat)), "{mode}");
    }
}

/// `BCC-01` / `BCC-A1`: `StartFailed`, live `BoardLink::Unverified`, live `BoardLink::Lost`
/// (after `T-700` relaunch spent), and dead `BoardLink` (after failed `T-700` relaunch) all
/// reassign cleanly with one delivery to `w2`.
#[tokio::test]
async fn bcc_host_reassigns_start_failed_and_board_link_variants() {
    // 1. StartFailed (dead pane, failed_starts >= START_TRIES, start_error.is_some(), told & said_unreached).
    {
        let s = Scene::new();
        s.ends.slot(s.key(), |slot| {
            slot.live = None;
            slot.failed_starts = START_TRIES;
            slot.start_error = Some("harness not installed".to_owned());
        });
        assert!(s
            .ends
            .rt
            .board
            .tell_of(
                s.ends.seat,
                Some(s.task_id),
                &Trouble::NotReached { why: "harness not installed", gave_up: GaveUp::NotStarted },
            )
            .unwrap());
        let reply = s.assign(Some(&s.owner_pass), None, "w2").unwrap();
        assert!(matches!(reply, BoardReply::Task { ref task } if task.assignee.as_deref() == Some("w2")));
        assert_eq!(s.deliveries_to(s.w2.id).len(), 1);
    }

    // 2. Live BoardLink::Unverified with `incident.noticed == true` (T-700 never auto-restarts Unverified).
    {
        let s = Scene::new();
        let pane = s.ends.pane(s.key());
        let wall = s.ends.rt.wall_now();
        s.ends.slot(s.key(), |slot| {
            let live = slot.live.as_mut().unwrap();
            live.link.as_mut().unwrap().state = LinkState::Unverified;
            let mut inc = LinkIncident::new(text::BoardLinkNotice::Unverified, wall);
            inc.noticed = true;
            slot.link_incident = Some(inc);
        });
        let reply = s.assign(Some(&s.owner_pass), None, "w2").unwrap();
        assert!(matches!(reply, BoardReply::Task { ref task } if task.assignee.as_deref() == Some("w2")));
        pane.assert_ended();
        assert_eq!(s.deliveries_to(s.w2.id).len(), 1);
    }

    // 3. Live BoardLink::Lost after T-700 relaunch spent (`incident.relaunched == true`), settled.
    {
        let s = Scene::new();
        let pane = s.ends.pane(s.key());
        let now = s.ends.rt.uptime_ms();
        let wall = s.ends.rt.wall_now();
        s.ends.slot(s.key(), |slot| {
            let live = slot.live.as_mut().unwrap();
            let link = live.link.as_mut().unwrap();
            link.state = LinkState::Lost(LinkLoss::ConnectionClosed);
            link.lost_at = Some(UptimeMs::from_raw(now.as_u64().saturating_sub(5_000)));
            let mut inc = LinkIncident::new(text::BoardLinkNotice::Lost, wall);
            inc.noticed = true;
            inc.relaunched = true;
            slot.link_incident = Some(inc);
        });
        let reply = s.assign(Some(&s.owner_pass), None, "w2").unwrap();
        assert!(matches!(reply, BoardReply::Task { ref task } if task.assignee.as_deref() == Some("w2")));
        pane.assert_ended();
        assert_eq!(s.deliveries_to(s.w2.id).len(), 1);
    }

    // 4. Dead pane after failed T-700 relaunch (`restart_failed.is_some()`, `!link_start_owed`, `link_stop_since.is_none()`).
    {
        let s = Scene::new();
        let wall = s.ends.rt.wall_now();
        s.ends.slot(s.key(), |slot| {
            slot.live = None;
            let mut inc = LinkIncident::new(text::BoardLinkNotice::Lost, wall);
            inc.noticed = true;
            inc.relaunched = true;
            inc.restart_failed = Some("the terminal could not be started again");
            slot.link_incident = Some(inc);
            slot.link_start_owed = false;
            slot.link_stop_since = None;
        });
        let reply = s.assign(Some(&s.owner_pass), None, "w2").unwrap();
        assert!(matches!(reply, BoardReply::Task { ref task } if task.assignee.as_deref() == Some("w2")));
        assert_eq!(s.deliveries_to(s.w2.id).len(), 1);
    }
}

/// `BCC-01` / `BCC-A1`: all host refusal boundaries hold with zero changes and zero deliveries to `w2`:
/// ordinary `Queued`, `Working`, `Waiting`, `QM-05` quota hold (stays on `assign_held`),
/// `holder.stopped`, active turn, protected input (`draft.pending()`, recent typing, held
/// `PaneInputOwner` gate), `T-700` `LinkState::Lost` while auto-relaunch is still available, and
/// `ProjectClose` `LinkRestart::Held`.
#[tokio::test]
async fn bcc_host_refuses_ordinary_working_waiting_quota_stopped_active_protected_and_recoverable_link() {
    // 1. Ordinary Queued (pane idle, not exhausted).
    {
        let s = Scene::new();
        let pane = s.plain_pane();
        assert!(matches!(s.assign(Some(&s.owner_pass), None, "w2"), Err(BoardError::Refused(_))));
        pane.assert_runs();
        assert!(s.deliveries_to(s.w2.id).is_empty());
    }

    // 2. Working & Waiting.
    {
        let s = Scene::new();
        let pane = s.plain_pane();
        s.ends.rt.board.ledger().task_set_state(s.task_id, TaskState::Working, 2).unwrap();
        assert!(matches!(s.assign(Some(&s.owner_pass), None, "w2"), Err(BoardError::Refused(_))));
        s.ends.rt.board.ledger().task_set_state(s.task_id, TaskState::Waiting, 3).unwrap();
        assert!(matches!(s.assign(Some(&s.owner_pass), None, "w2"), Err(BoardError::Refused(_))));
        pane.assert_runs();
        assert!(s.deliveries_to(s.w2.id).is_empty());
    }

    // 3. QM-05 quota hold routes exclusively to `assign_held`, NOT `assign_exhausted`:
    // With a `Held` refusal and no stop protection recorded yet, `assign_held` refuses with the
    // QM-05 stop-confirmation refusal (never detaching the live pane via `assign_exhausted`).
    {
        let s = Scene::new();
        let pane = s.plain_pane();
        s.exhaust_stuck();
        s.ends
            .rt
            .board
            .ledger()
            .refusal_record(&Refusal {
                member_id: s.ends.seat,
                task_id: Some(s.task_id),
                kind: RefusalKind::Usage,
                heading: "quota reached".to_owned(),
                at_ms: NOW,
                provider_reset_ms: None,
                coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
                to_member_id: None,
                told: false,
                stage_id: None,
            })
            .unwrap();
        let err = s.assign(Some(&s.owner_pass), None, "w2").unwrap_err();
        assert!(err.to_string().contains("did not confirm its stop"), "expected QM-05 assign_held path: {err}");
        pane.assert_runs();
        assert!(s.deliveries_to(s.w2.id).is_empty());
    }

    // 4. Stopped member (`GaveUp::Stopped` trap — even with `task.told` + `said_unreached`).
    {
        let s = Scene::new();
        s.ends.rt.board.ledger().member_set_stopped(s.ends.seat, true).unwrap();
        s.ends
            .rt
            .board
            .tell_of(s.ends.seat, Some(s.task_id), &Trouble::NotReached { why: "", gave_up: GaveUp::Stopped })
            .unwrap();
        let err = s.assign(Some(&s.owner_pass), None, "w2").unwrap_err();
        assert!(err.to_string().contains("stopped"), "{err}");
        assert!(s.deliveries_to(s.w2.id).is_empty());
    }

    // 5. Active turn (`in_turn == true`), pending draft, recent human typing, held `PaneInputOwner` gate.
    {
        let s = Scene::new();
        let pane = s.plain_pane();
        s.exhaust_not_read();
        let now = s.ends.rt.uptime_ms().as_u64();

        // Active turn (independent Working turn during NotRead): refused!
        s.ends.live(s.key(), |live| {
            live.telling.status(now, Some(ProgramState::Working));
        });
        let err = s.assign(Some(&s.owner_pass), None, "w2").unwrap_err();
        assert!(err.to_string().contains("active turn"), "{err}");

        // Back to Done, settled, then draft pending: refused!
        s.ends.live(s.key(), |live| {
            live.telling.status(now, Some(ProgramState::Done));
            live.telling.keys(now, b"unsent draft");
        });
        let err = s.assign(Some(&s.owner_pass), None, "w2").unwrap_err();
        assert!(err.to_string().contains("unsent text") || err.to_string().contains("typing"), "{err}");

        // Enter clears draft, but recent human typing (< PERSON_QUIET_MS): still refused!
        s.ends.live(s.key(), |live| {
            live.telling.keys(now, b"\r");
        });
        let err = s.assign(Some(&s.owner_pass), None, "w2").unwrap_err();
        assert!(err.to_string().contains("typing"), "{err}");

        // Clear keys_at_ms window by placing keys earlier, then hold `PaneInputOwner` gate: refused!
        s.ends.live(s.key(), |live| {
            live.telling.keys(now.saturating_sub(PERSON_QUIET_MS + 1_000), b"\r");
        });
        let gate = s.ends.rt.input_owner.gate(&pane.id);
        let _held_gate = gate.lock().unwrap();
        let err = s.assign(Some(&s.owner_pass), None, "w2").unwrap_err();
        assert!(err.to_string().contains("protected input"), "{err}");
        drop(_held_gate);
        pane.assert_runs();
        assert!(s.deliveries_to(s.w2.id).is_empty());
    }

    // 6. T-700 `LinkState::Lost` when automatic relaunch is STILL available (`!incident.relaunched`
    // on `FirstAttempt::Unused | NotNeeded | Done`): MUST refuse!
    for first in [FirstAttempt::Unused, FirstAttempt::NotNeeded, FirstAttempt::Done] {
        let s = Scene::new();
        let pane = s.ends.pane(s.key());
        let now = s.ends.rt.uptime_ms();
        let wall = s.ends.rt.wall_now();
        s.ends.slot(s.key(), |slot| {
            let live = slot.live.as_mut().unwrap();
            live.first = first;
            let link = live.link.as_mut().unwrap();
            link.state = LinkState::Lost(LinkLoss::ConnectionClosed);
            link.lost_at = Some(UptimeMs::from_raw(now.as_u64().saturating_sub(5_000)));
            let mut inc = LinkIncident::new(text::BoardLinkNotice::Lost, wall);
            inc.noticed = true;
            inc.relaunched = false;
            slot.link_incident = Some(inc);
        });
        let err = s.assign(Some(&s.owner_pass), None, "w2").unwrap_err();
        assert!(err.to_string().contains("automatic board-link recovery is still available"), "{first:?}: {err}");
        pane.assert_runs();
        assert!(s.deliveries_to(s.w2.id).is_empty());
    }

    // 7. Dead pane held by `ProjectClose` (`LinkRestart::Held`): MUST refuse!
    {
        let s = Scene::new();
        let wall = s.ends.rt.wall_now();
        s.ends.slot(s.key(), |slot| {
            slot.live = None;
            let mut inc = LinkIncident::new(text::BoardLinkNotice::Lost, wall);
            inc.noticed = true;
            inc.relaunched = true;
            inc.restart_failed = Some("closed");
            slot.link_incident = Some(inc);
            slot.link_restart = Some(lifecycle::LinkRestart::Held);
        });
        let err = s.assign(Some(&s.owner_pass), None, "w2").unwrap_err();
        assert!(err.to_string().contains("project close"), "{err}");
        assert!(s.deliveries_to(s.w2.id).is_empty());
    }
}

/// `BCC-01` / `BCC-A1` receipt races:
/// 1. An `Inbox` read committing just before `TaskAssign` refuses the move cleanly.
/// 2. A late `Inbox` read racing AFTER `detach_protected` (while `end_protected_run` is paused
///    off-turn) fails grant/pane validation and cannot commit a receipt, while `TaskAssign` finishes
///    cleanly and delivers once to `w2`.
#[tokio::test]
async fn bcc_host_receipt_race_before_and_after_detach_protected() {
    // Part A: Inbox commits right before TaskAssign -> TaskAssign refuses cleanly.
    {
        let s = Scene::new();
        let pane = s.plain_pane();
        s.exhaust_stuck();
        let read = s.ends.rt.handle(Some(&pane.pass), Some("p"), None, None, BoardCall::Inbox).unwrap();
        assert!(matches!(read, BoardReply::Inbox { ref messages, .. } if messages.len() == 1));
        let err = s.assign(Some(&s.owner_pass), None, "w2").unwrap_err();
        assert!(matches!(err, BoardError::Refused(_)), "{err:?}");
        assert_eq!(s.ends.rt.board.ledger().task(s.task_id).unwrap().unwrap().state, TaskState::Working);
        assert_eq!(s.ends.rt.board.ledger().task(s.task_id).unwrap().unwrap().assignee, Some(s.ends.seat));
        assert!(s.deliveries_to(s.w2.id).is_empty());
        pane.assert_runs();
    }

    // Part B: Late Inbox racing after `detach_protected` (during off-turn stop wait) fails grant/pane
    // validation and cannot commit a receipt!
    {
        let s = Scene::new();
        let pane = s.plain_pane();
        s.exhaust_stuck();
        let (paused_tx, paused_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let rt = Arc::clone(&s.ends.rt);
        let owner_pass = s.owner_pass.clone();
        let label = s.label();

        let assign_thread = std::thread::spawn(move || {
            let mut reply = None;
            with_delayed_result(paused_tx, release_rx, || {
                reply = Some(rt.handle(
                    Some(&owner_pass),
                    Some("p"),
                    None,
                    Some("op-race"),
                    BoardCall::TaskAssign { task_id: label, member: "w2".to_owned() },
                ));
            });
            reply.unwrap()
        });

        // Wait until `detach_protected` has detached the pane, revoked its grant, dropped `self.turn`,
        // and paused inside `end_protected_run` before publishing the stop result.
        paused_rx.recv_timeout(PATIENCE).expect("TaskAssign reached off-turn stop wait");

        // Late Inbox from the old worker's grant MUST be refused and leave `sole.read_at_ms == None`!
        let late_inbox = s.ends.rt.handle(Some(&pane.pass), Some("p"), None, None, BoardCall::Inbox);
        assert!(late_inbox.is_err(), "late Inbox must fail grant/pane check: {late_inbox:?}");
        assert_eq!(s.ends.rt.board.ledger().message(s.sole_id).unwrap().unwrap().read_at_ms, None);

        // Concurrent replay with the same `op_id` while still in-flight is refused cleanly (OpClaim).
        let concurrent = s.assign(Some(&s.owner_pass), Some("op-race"), "w2");
        assert!(
            matches!(concurrent, Err(BoardError::Refused(ref why)) if why.contains("still being carried out")),
            "{concurrent:?}"
        );

        // Release teardown -> TaskAssign commits and delivers once to w2!
        release_tx.send(()).unwrap();
        let reply = assign_thread.join().unwrap().unwrap();
        assert!(matches!(reply, BoardReply::Task { ref task } if task.assignee.as_deref() == Some("w2")));
        assert_eq!(s.deliveries_to(s.w2.id).len(), 1);
        let old = s.ends.rt.board.ledger().message(s.sole_id).unwrap().unwrap();
        assert_eq!(old.withheld, Some(Withheld::Replaced));
        assert_eq!(old.read_at_ms, None);
    }
}

/// `BCC-01` / `BCC-A1`: `teardown::inject_unconfirmed` returns `Err(BoardError::Refused)`, writes
/// NO `operation_receipts` row, keeps `StopGuard` in `EndUnconfirmed` (blocking delivery), freezes
/// the handoff stage as `blocked`, sends a truthful non-backup notice, leaves `w2` with zero
/// messages, and recovers end-to-end via real `BoardCall::MemberStop` -> immediate retry
/// `BoardCall::TaskAssign` while `seat` is still stopped (1 delivery to `w2`, 0 to `seat`).
#[tokio::test]
async fn bcc_host_unconfirmed_stop_refuses_blocks_and_recovers_after_confirmed_stop() {
    let s = Scene::new();
    // Queue a second task in `seat`'s line to verify 0 tasks dispatch to stopped `seat` on retry.
    let lined_on_seat =
        s.ends.rt.board.task_new_given(&Caller::Person, &s.ends.project, "Behind", "Wait.", "seat").unwrap();
    assert_eq!(lined_on_seat.state, TaskState::Lined);

    let pane = s.plain_pane();
    s.exhaust_stuck();
    inject_unconfirmed(&s.ends.rt, &pane.id, pane.run_gen);

    let err = s.assign(Some(&s.owner_pass), Some("op-unconfirmed"), "w2").unwrap_err();
    assert!(matches!(err, BoardError::Refused(ref why) if why.contains("could not be confirmed stopped")), "{err:?}");

    // Zero receipt saved, zero delivery to w2, stage frozen blocked, StopGuard EndUnconfirmed.
    let scope = format!("m:{}", s.ends.owner);
    assert!(s.ends.rt.board.ledger().operation_receipt_get(&scope, "op-unconfirmed").unwrap().is_none());
    assert!(s.deliveries_to(s.w2.id).is_empty());
    assert_eq!(s.ends.rt.board.ledger().task(s.task_id).unwrap().unwrap().assignee, Some(s.ends.seat));
    let staged = s.ends.rt.board.ledger().pending_handoff_get(s.task_id).unwrap().expect("frozen blocked stage");
    assert!(staged.blocked);
    assert!(s.ends.rt.start_blocked(s.key()).is_some());
    assert!(s
        .ends
        .rt
        .slots()
        .get(&s.key())
        .is_some_and(|slot| { slot.stop_guard.as_ref().is_some_and(|g| g.state == StopState::EndUnconfirmed) }));
    // Truthful reassignment-blocked notice was sent to both person and owning lead, never calling @w2 a backup.
    let notices: Vec<_> = s
        .ends
        .rt
        .board
        .ledger()
        .messages_of(s.ends.project.id)
        .unwrap()
        .into_iter()
        .filter(|m| {
            m.from == Party::Board && m.task_id == Some(s.task_id) && m.body.contains("could not be confirmed stopped")
        })
        .collect();
    assert_eq!(notices.len(), 2, "expected notices to person and owner: {notices:?}");
    let expected_body = format!(
        "{} was NOT reassigned to @w2 (exhausted delivery (stuck)) because @seat's previous terminal could not be confirmed stopped. \
         Stop its remaining processes before handing {} over so two agents do not write in the project folder at once.",
        s.label(),
        s.label(),
    );
    for notice in &notices {
        assert_eq!(notice.body, expected_body);
        assert!(!notice.body.contains("backup"), "notice must never call target a backup: {}", notice.body);
    }

    // Retrying while EndUnconfirmed is still refused!
    assert!(matches!(s.assign(Some(&s.owner_pass), Some("op-unconfirmed"), "w2"), Err(BoardError::Refused(_))));
    assert!(s.deliveries_to(s.w2.id).is_empty());

    // Real `BoardCall::MemberStop { name: "seat" }` (NOT `end_leftovers`) rechecks and proves
    // the BCC-01 stop protection, clearing StopGuard and recording stop proof while setting seat stopped!
    let stopped = s.ends.call(BoardCall::MemberStop { name: "seat".to_owned() }).unwrap();
    let BoardReply::MemberStopped { member: shown, all_ended } = stopped else { panic!("{stopped:?}") };
    assert!(all_ended, "MemberStop must confirm and prove the EndUnconfirmed BCC-01 stop");
    assert!(shown.stopped);
    assert!(
        !shown.board_links.iter().flatten().any(|link| matches!(link.state, cf_proto::BoardLinkState::EndUnconfirmed)),
        "MemberStopped view must clear EndUnconfirmed: {:?}",
        shown.board_links
    );
    assert!(s.ends.rt.start_blocked(s.key()).is_none());
    assert!(!s.ends.rt.board.ledger().stop_unproven(s.ends.seat, Some(s.task_id)).unwrap());
    assert!(s.ends.member().stopped);

    // Immediately retry `BoardCall::TaskAssign` while `seat` is STILL stopped — succeeds directly!
    let reply = s.assign(Some(&s.owner_pass), Some("op-unconfirmed"), "w2").unwrap();
    assert!(matches!(reply, BoardReply::Task { ref task } if task.assignee.as_deref() == Some("w2")));
    assert_eq!(s.deliveries_to(s.w2.id).len(), 1);
    assert!(s.deliveries_to(s.ends.seat).is_empty());
    assert!(s.ends.rt.board.ledger().pending_handoff_get(s.task_id).unwrap().is_none());
    // Stopped `seat`'s lined task stays `Lined` with zero deliveries!
    let still_lined = s.ends.rt.board.ledger().task(lined_on_seat.id).unwrap().unwrap();
    assert_eq!((still_lined.state, still_lined.assignee), (TaskState::Lined, Some(s.ends.seat)));
    let lined_msgs: Vec<_> = s
        .ends
        .rt
        .board
        .ledger()
        .messages_of(s.ends.project.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.task_id == Some(lined_on_seat.id))
        .collect();
    assert!(lined_msgs.is_empty(), "stopped seat must receive 0 deliveries: {lined_msgs:?}");

    // Receipt is now committed: replaying `op-unconfirmed` returns the exact cached reply with still 1 delivery!
    let replayed = s.assign(Some(&s.owner_pass), Some("op-unconfirmed"), "w2").unwrap();
    assert_eq!(serde_json::to_value(&replayed).unwrap(), serde_json::to_value(&reply).unwrap());
    assert_eq!(s.deliveries_to(s.w2.id).len(), 1);
}

/// `BCC-01` / `BCC-A1`: repeating the same `TaskAssign` with the same `op_id` returns the cached
/// `BoardReply::Task` with zero second delivery, and reusing that `op_id` for a different target
/// is refused.
#[tokio::test]
async fn bcc_host_op_id_replay_returns_cached_reply_with_zero_second_delivery() {
    let s = Scene::new();
    let pane = s.plain_pane();
    s.exhaust_stuck();

    let first = s.assign(Some(&s.owner_pass), Some("op-bcc-replay"), "w2").unwrap();
    pane.assert_ended();
    assert_eq!(s.deliveries_to(s.w2.id).len(), 1);

    let replayed = s.assign(Some(&s.owner_pass), Some("op-bcc-replay"), "w2").unwrap();
    assert_eq!(serde_json::to_value(&replayed).unwrap(), serde_json::to_value(&first).unwrap());
    assert_eq!(s.deliveries_to(s.w2.id).len(), 1);

    // Same op_id with a different target member -> refused as different request!
    let mismatch = s.assign(Some(&s.owner_pass), Some("op-bcc-replay"), &s.w3.name).unwrap_err();
    assert!(mismatch.to_string().contains("already used for a different request"), "{mismatch}");
    assert!(s.deliveries_to(s.w3.id).is_empty());
}
