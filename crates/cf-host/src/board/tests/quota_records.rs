//! QM-12 for the six harnesses' checked-in quota records
//! (`cf-harness/tests/fixtures/records/quota/`), rows QM-A01, QM-A03, QM-A05, QM-A06, QM-A07
//! and QM-A09.
//!
//! - Seeded: each record's text, read in memory by its own adapter's reader
//!   ([`cf_harness::Harness::record_refusal`]); Devin's with only its error step's words varied
//!   to its documented "Usage limit reached". Also the board's clock and its members.
//! - Settled by the host: what the reader returned, unchanged, at the turn's end
//!   ([`BoardRuntime::turn_ended_as_known`], where `turn_ended_unless_refused` hands on what
//!   the record said). The facts, notes, stops and launches are the host's own.
//! - Observed: each refused terminal is T-700's [`Ends`] child, ended and reaped by the
//!   board's own stop.
//!
//! No real harness runs, and none can: each adapter stands behind [`Adapter`], which gives the
//! host the adapter's own quota scope and model pick, and launches only [`Stand`]'s
//! `cat`. It reads no record on disk, lists no model and asks no reset.

use super::*;
use cf_harness::record::{Refusal as Observation, Refused as Kind};
use cf_ledger::{HeldWhy, RefusalCoverage, RefusalKind};
use teardown::{ControlledPane, Ends, Stand};

/// When each record says it was refused: 2026-12-01T16:00:00Z.
const AT: u64 = 1_796_140_800_000;
/// When the board settles it, after its error has stood.
const SETTLED: u64 = AT + 5_000;
const MIN: u64 = 60_000;

/// A real adapter's quota decisions, under its own name, with [`Stand`]'s launch.
struct Adapter {
    real: Arc<dyn Harness>,
    stand: Arc<Stand>,
}

impl Harness for Adapter {
    fn id(&self) -> &'static str {
        self.real.id()
    }

    fn flags(&self) -> &'static [Flag] {
        self.real.flags()
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.stand.launch(member)
    }

    fn pick_flags(&self) -> cf_harness::pick::PickFlags {
        self.real.pick_flags()
    }

    fn own_pick(&self, own_args: &[String]) -> cf_harness::pick::OwnPick {
        self.real.own_pick(own_args)
    }

    fn quota_scope(&self, model: Option<&str>, refusal: &Observation) -> cf_harness::QuotaScope {
        self.real.quota_scope(model, refusal)
    }
}

/// One checked-in record, and what it states itself.
struct Row {
    harness: Arc<dyn Harness>,
    model: Option<&'static str>,
    record: String,
    /// When its refusal's line was written.
    at: u64,
    /// The reset it states, where it states one.
    reset: Option<u64>,
    /// The host's fixed heading for its fact.
    heading: &'static str,
    /// Its own words, which no note carries.
    raw: &'static [&'static str],
}

/// Devin's export with its one error step's words changed to Devin's own usage alert, and
/// nothing else changed.
fn devin_usage() -> String {
    let native = include_str!("../../../../cf-harness/tests/fixtures/records/quota/devin.json");
    let (rate, usage) = ("\"Rate limit exceeded\"", "\"Usage limit reached\"");
    assert_eq!(native.matches(rate).count(), 1);
    let varied = native.replacen(rate, usage, 1);
    assert_eq!(varied.replace(usage, rate), native);
    varied
}

/// The five spent-quota records, and Devin's varied one.
fn usage_rows() -> Vec<Row> {
    let quota = "quota reached";
    vec![
        Row {
            harness: Arc::new(cf_harness::Claude),
            model: Some("claude-fable-5-2"),
            record: include_str!("../../../../cf-harness/tests/fixtures/records/quota/claude.jsonl").to_owned(),
            at: AT,
            // "resets 4:20pm (UTC)", on the day of its line.
            reset: Some(AT + 20 * MIN),
            heading: "Fable limit reached",
            raw: &["You've hit your Fable limit", "4:20pm"],
        },
        Row {
            harness: Arc::new(cf_harness::Codex),
            model: None,
            record: include_str!("../../../../cf-harness/tests/fixtures/records/quota/codex.jsonl").to_owned(),
            at: AT,
            // Its snapshot's `"resets_at":1796144400`.
            reset: Some(1_796_144_400_000),
            heading: quota,
            raw: &["You've hit your usage limit", "usage_limit_exceeded"],
        },
        Row {
            harness: Arc::new(cf_harness::Agy),
            model: None,
            record: include_str!("../../../../cf-harness/tests/fixtures/records/quota/agy.jsonl").to_owned(),
            at: AT,
            // "Resets in 28h25m2s", from its line.
            reset: Some(AT + ((28 * 60 + 25) * 60 + 2) * 1_000),
            heading: quota,
            raw: &["Individual quota reached", "28h25m2s"],
        },
        Row {
            harness: Arc::new(cf_harness::Muse),
            model: None,
            record: include_str!("../../../../cf-harness/tests/fixtures/records/quota/muse.jsonl").to_owned(),
            at: AT,
            // "resets at 2026-12-01T18:00:00Z".
            reset: Some(AT + 120 * MIN),
            heading: quota,
            raw: &["Subscription quota exhausted", "18:00"],
        },
        Row {
            harness: Arc::new(cf_harness::Pi),
            model: None,
            record: include_str!("../../../../cf-harness/tests/fixtures/records/quota/pi.jsonl").to_owned(),
            // Its final message, after the interim rate line it retried.
            at: AT + 2_008,
            reset: None,
            heading: quota,
            raw: &["Google AI Ultra", "429"],
        },
        Row {
            harness: Arc::new(cf_harness::Devin),
            model: None,
            record: devin_usage(),
            at: AT,
            reset: None,
            heading: quota,
            raw: &["Usage limit reached", "Rate limit exceeded"],
        },
    ]
}

impl Row {
    fn name(&self) -> &'static str {
        self.harness.id()
    }

    /// What its own adapter reads of it: a spent quota, at its line's time, with its own reset.
    fn read(&self) -> Observation {
        let read = self.harness.record_refusal(&self.record).unwrap_or_else(|| panic!("{}", self.name()));
        assert_eq!(
            (read.refused, read.at_ms, read.resets_at_ms),
            (Kind::Usage, Some(self.at), self.reset),
            "{}",
            self.name()
        );
        read
    }

    /// Notes say the host's heading at most: none of the record's words, and no countdown
    /// where the record states no reset.
    #[track_caller]
    fn assert_clean(&self, notes: &[cf_ledger::Message]) {
        for note in notes {
            for raw in self.raw {
                assert!(!note.body.contains(raw), "{}: {raw:?} in {:?}", self.name(), note.body);
            }
            if self.reset.is_none() {
                for countdown in ["reset", "routing pause", " min"] {
                    assert!(!note.body.contains(countdown), "{}: {countdown:?} in {:?}", self.name(), note.body);
                }
            }
        }
    }
}

/// A worker on `row`'s adapter, with a task given by its owner, at [`SETTLED`].
fn seat_on(row: &Row, clock: &Arc<ManualClock>) -> Ends {
    let mut e = Ends::by_clock(MemberRole::Worker, clock.clone());
    let adapter = Adapter { real: row.harness.clone(), stand: e.stand.clone() };
    assert!(adapter.quota_reset_probe().is_none());
    Arc::get_mut(&mut e.rt).unwrap().harnesses.insert(row.name(), Arc::new(adapter));
    e.rt.board.ledger().member_change(e.seat, row.name(), row.model, None, None, &[]).unwrap();
    e
}

/// The end of the turn in `pane`, settled on `refusal`, as the host's record reader hands it.
fn settle(e: &Ends, pane: &ControlledPane, refusal: Observation) {
    e.live(pane.key, |live| {
        live.telling.status(1, Some(ProgramState::Working));
    });
    let end = e.rt.record_report(pane.key, &pane.id, Some((ProgramState::Done, None))).unwrap();
    e.rt.turn_ended_as_known(end, Some(refusal), None, None);
}

fn rest_of(e: &Ends, member: i64) -> Option<cf_ledger::MemberCooldown> {
    e.rt.board.active_cooldown(member).unwrap()
}

/// Whatever row is stored for `member`, history included (QM-11: none is written).
fn stored(e: &Ends, member: i64) -> Option<cf_ledger::MemberCooldown> {
    e.rt.board.ledger().member_cooldown_raw(member).unwrap()
}

/// The stop of `pane` was proven, for this terminal's own run.
#[track_caller]
fn assert_proven(e: &Ends, pane: &ControlledPane) {
    let stop = e.rt.board.ledger().latest_stop(pane.key.member, pane.key.task).unwrap().unwrap();
    assert_eq!((stop.run.pane_id.as_str(), stop.run.run_gen), (pane.id.as_str(), pane.run_gen));
    assert!(stop.proven_at_ms.is_some());
}

#[tokio::test]
async fn qm_a01_six_native_quota_records_move_the_task_to_an_eligible_backup_observed() {
    for row in usage_rows() {
        let name = row.name();
        let e = seat_on(&row, &Arc::new(ManualClock::at(SETTLED)));
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        let backup = member_on(&e.rt, &e.project, "reserve", MemberRole::Worker, "stand", None, Some(e.seat));
        let pane = e.pane(e.key);
        let unread = e.queue(e.key, "keep this unread");
        settle(&e, &pane, row.read());
        pane.assert_ended();
        assert_proven(&e, &pane);
        let moved = ledger.task(task).unwrap().unwrap();
        assert_eq!((moved.assignee, moved.given_by), (Some(backup.id), Some(e.owner)), "{name}");
        let fact = ledger.task_refusal(task).unwrap().unwrap();
        assert_eq!(
            (fact.kind, fact.heading.as_str(), fact.at_ms, fact.provider_reset_ms),
            (RefusalKind::Usage, row.heading, SETTLED, row.reset),
            "{name}"
        );
        assert_eq!((fact.coverage, fact.to_member_id), (RefusalCoverage::Moved(Party::Board), Some(backup.id)));
        assert!(ledger.pending_handoff_get(task).unwrap().is_none());
        // The primary's unread note of the task is no longer its own: the backup is handed it.
        assert_eq!(ledger.message(unread).unwrap().unwrap().task_id, Some(task));
        let handed = ledger.unread_for_member(backup.id).unwrap();
        assert!(handed.iter().any(|m| m.task_id == Some(task) && m.body.contains("keep this unread")), "{name}");
        row.assert_clean(&handed);
        let notes = ledger.unread_for_member(e.owner).unwrap();
        assert_eq!(notes.len(), 1, "{name}");
        row.assert_clean(&notes);
        assert!(ledger.unread_for_person(e.project.id).unwrap().is_empty());
        assert!(e.launches().is_empty());
        e.passes();
        assert_eq!(e.launches().len(), 1, "{name}");
        assert_eq!(e.launches()[0].task, Some(task.to_string()));
        e.started(PaneKey { member: backup.id, task: Some(task) }).assert_runs();
        assert_eq!(ledger.unread_for_member(e.owner).unwrap(), notes);
        assert_eq!(ledger.member_refusals(e.seat).unwrap(), [fact]);
        // QM-11: no hold is stored on the original or its backup. Once the moved task leaves the
        // slot, the next new task for it tries the primary at once, and its terminal starts.
        assert!(stored(&e, e.seat).is_none() && stored(&e, backup.id).is_none(), "{name}");
        let cancel = BoardCall::TaskCancel { task_id: cf_proto::board::task_label(task), reason: None };
        assert!(matches!(e.call(cancel).unwrap(), BoardReply::TaskCancelled { .. }), "{name}");
        let next =
            e.rt.board
                .task_new_routed(&Caller::Person, &e.project, "Next", "Take this.", MemberRole::Worker, Tier::Standard)
                .unwrap();
        assert_eq!((next.assignee, next.state), (Some(e.seat), cf_proto::TaskState::Queued), "{name}");
        e.passes();
        assert_eq!(e.launches().len(), 2, "{name}");
        assert_eq!(e.launches()[1].task, Some(next.id.to_string()), "{name}");
        let started = e.live(PaneKey { member: e.seat, task: Some(next.id) }, |live| live.pane_id.clone());
        assert!(e.rt.panes.get(&started).unwrap().snapshot().alive, "{name}");
        assert!(stored(&e, e.seat).is_none() && stored(&e, backup.id).is_none(), "{name}");
    }
}

#[tokio::test]
async fn qm_a03_a09_six_native_quota_records_hold_once_past_every_stated_reset_observed() {
    for row in usage_rows() {
        let name = row.name();
        let clock = Arc::new(ManualClock::at(SETTLED));
        let e = seat_on(&row, &clock);
        let ledger = e.rt.board.ledger();
        let task = e.key.task.unwrap();
        // Two more members on the same adapter and model: one free, one on an unrecognised hold.
        let free = member_on(&e.rt, &e.project, "w2", MemberRole::Worker, name, row.model, None);
        let kept = member_on(&e.rt, &e.project, "w3", MemberRole::Worker, name, row.model, None);
        let unknown = (SETTLED + 100 * 60 * MIN, "quota exceeded for key sk-SECRET".to_owned());
        ledger.member_cooldown_set(kept.id, unknown.0, &unknown.1).unwrap();
        let pane = e.pane(e.key);
        let unread = e.queue(e.key, "keep this unread");
        settle(&e, &pane, row.read());
        pane.assert_ended();
        assert_proven(&e, &pane);
        // QM-11: the refusal stores no hold, on the refused member or its siblings.
        assert!(stored(&e, e.seat).is_none() && stored(&e, free.id).is_none(), "{name}");
        assert!(ledger.task_held(task).unwrap(), "{name}");
        let held = ledger.task(task).unwrap().unwrap();
        assert_eq!((held.assignee, held.given_by, held.told), (Some(e.seat), Some(e.owner), true), "{name}");
        let fact = ledger.task_refusal(task).unwrap().unwrap();
        assert_eq!(
            (fact.kind, fact.heading.as_str(), fact.at_ms, fact.provider_reset_ms),
            (RefusalKind::Usage, row.heading, SETTLED, row.reset),
            "{name}"
        );
        assert_eq!(fact.coverage, RefusalCoverage::Held(HeldWhy::NoBackup), "{name}");
        let notes = ledger.unread_for_member(e.owner).unwrap();
        assert_eq!(notes.len(), 1, "{name}");
        assert!(!notes[0].body.contains(row.heading), "{name}: owner must not see heading: {:?}", notes[0].body);
        // T-1393 §4.2: the owner's held note says why it is held, how to retry/reassign/cancel,
        // and to keep assigning by role/tier; Person gets ONE technical diagnostic note.
        let label = cf_proto::board::task_label(task);
        let expected_owner = format!(
            "{label} is on hold with @seat: it could not run there, and it has no backup. @seat may be available \
             again at any time, and nothing retries {label} by itself. A new note from you to @seat about {label}, \
             or your answer to a question @seat asked on it, tries it again once; the reply says whether it was \
             taken. You can also reassign {label} to another worker, or cancel it. Keep assigning work by role and \
             tier as usual. Work given to @seat by name waits behind {label}."
        );
        assert_eq!(notes[0].body, expected_owner, "{name}: {:?}", notes[0].body);
        row.assert_clean(&notes);
        let person_notes = ledger.unread_for_person(e.project.id).unwrap();
        assert_eq!(person_notes.len(), 1, "{name}: {person_notes:?}");
        assert!(person_notes[0].body.contains(row.heading), "{name}: {:?}", person_notes[0].body);
        // QM-A09: what the hold's stop left, the ended pane's proven end and no guard or run.
        let (stopped, stop) = (teardown::Snapshot::of(&e.rt, e.key), ledger.latest_stop(e.seat, Some(task)).unwrap());
        assert!(stopped.pane(e.key).is_none() && stopped.stop_guard.is_none(), "{name}: {stopped:?}");
        // Past agy's 28 h 25 min 2 s, the latest any record states.
        clock.advance(48 * 60 * MIN);
        e.passes();
        // Nothing stopped the ended pane again: no new stop or guard, no start, all else the same.
        assert_eq!(teardown::Snapshot::of(&e.rt, e.key), stopped, "{name}");
        assert_eq!(ledger.latest_stop(e.seat, Some(task)).unwrap(), stop, "{name}");
        assert!(e.launches().is_empty(), "{name}");
        assert!(ledger.task_held(task).unwrap());
        assert_eq!(ledger.task(task).unwrap().unwrap(), held);
        assert_eq!(ledger.member_refusals(e.seat).unwrap(), [fact]);
        assert_eq!(ledger.unread_for_member(e.owner).unwrap(), notes);
        assert_eq!(ledger.message(unread).unwrap().unwrap().read_at_ms, None);
        assert_eq!(ledger.unread_for_person(e.project.id).unwrap(), person_notes);
        // Try again is the member's own: the held task starts once, and the sibling's
        // unrecognised hold stays. No note is added.
        let reply = e.call(BoardCall::MemberStart { name: "seat".to_owned() }).unwrap();
        assert!(matches!(&reply, BoardReply::MemberStarted { failed: None, .. }), "{name}: {reply:?}");
        let launches = e.launches();
        assert_eq!(launches.iter().map(|l| l.task.clone()).collect::<Vec<_>>(), [Some(task.to_string())], "{name}");
        let kept_hold = rest_of(&e, kept.id).map(|hold| (hold.until_ms, hold.reason));
        assert_eq!(kept_hold, Some(unknown), "{name}");
        assert!(stored(&e, e.seat).is_none() && stored(&e, free.id).is_none(), "{name}");
        assert_eq!(ledger.unread_for_member(e.owner).unwrap(), notes, "{name}");
        assert_eq!(ledger.unread_for_person(e.project.id).unwrap(), person_notes, "{name}");
    }
}

#[tokio::test]
async fn qm_a05_a06_native_fable_and_pi_records_leave_the_other_member_free_observed() {
    for (row, other) in usage_rows().into_iter().filter_map(|row| match row.name() {
        "claude" => Some((row, Some("claude-opus-5-5"))),
        "pi" => Some((row, None)),
        _ => None,
    }) {
        let name = row.name();
        let e = seat_on(&row, &Arc::new(ManualClock::at(SETTLED)));
        let ledger = e.rt.board.ledger();
        let free = member_on(&e.rt, &e.project, "w1", MemberRole::Worker, name, other, None);
        let pane = e.pane(e.key);
        settle(&e, &pane, row.read());
        pane.assert_ended();
        assert!(ledger.task_held(e.key.task.unwrap()).unwrap(), "{name}");
        assert_eq!(ledger.member_refusals(e.seat).unwrap().len(), 1, "{name}");
        assert!(ledger.member_refusals(free.id).unwrap().is_empty(), "{name}");
        assert!(rest_of(&e, free.id).is_none(), "{name}");
        let next =
            e.rt.board
                .task_new_routed(&Caller::Person, &e.project, "Next", "Take this.", MemberRole::Worker, Tier::Standard)
                .unwrap();
        assert_eq!(next.assignee, Some(free.id), "{name}");
        e.passes();
        assert_eq!(e.launches(), [teardown::Launched { task: Some(next.id.to_string()), takes_up: None }], "{name}");
        // Its own terminal, which the fixture ends as it is dropped.
        let started = e.live(PaneKey { member: free.id, task: Some(next.id) }, |live| live.pane_id.clone());
        assert!(e.rt.panes.get(&started).unwrap().snapshot().alive, "{name}");
        assert!(ledger.member_refusals(free.id).unwrap().is_empty());
        assert_eq!(ledger.unread_for_member(e.owner).unwrap().len(), 1, "{name}");
    }
}

#[tokio::test]
async fn qm_a07_native_devin_rate_record_without_a_backup_is_one_note_and_no_fact_observed() {
    let record = include_str!("../../../../cf-harness/tests/fixtures/records/quota/devin.json");
    let rate = cf_harness::Devin.record_refusal(record).unwrap();
    assert_eq!((rate.refused, rate.at_ms, rate.resets_at_ms), (Kind::Rate, Some(AT), None));
    let row = Row {
        harness: Arc::new(cf_harness::Devin),
        model: None,
        record: record.to_owned(),
        at: AT,
        reset: None,
        heading: "temporary rate limit",
        raw: &["Rate limit exceeded", "Usage limit reached"],
    };
    let e = seat_on(&row, &Arc::new(ManualClock::at(SETTLED)));
    let ledger = e.rt.board.ledger();
    let task = e.key.task.unwrap();
    let pane = e.pane(e.key);
    settle(&e, &pane, rate);
    pane.assert_runs();
    assert!(e.slot(e.key, |slot| slot.rate_limited));
    assert!(ledger.member_refusals(e.seat).unwrap().is_empty());
    assert!(!ledger.task_held(task).unwrap());
    assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(e.seat));
    assert!(rest_of(&e, e.seat).is_none());
    // QM-11: a rate refusal writes no row at all, not even one read as history.
    assert!(stored(&e, e.seat).is_none());
    assert_eq!(e.rt.error_streaks.count(e.seat), 0);
    let notes = ledger.unread_for_member(e.owner).unwrap();
    assert_eq!(notes.len(), 1);
    assert!(
        notes[0].body.contains("T-1 did not run on @seat just now.")
            && notes[0].body.contains("A new note from you to @seat about T-1 tries it again once.")
            && !notes[0].body.contains(row.heading),
        "{:?}",
        notes[0].body
    );
    assert!(ledger.unread_for_person(e.project.id).unwrap().is_empty());
    row.assert_clean(&notes);
    e.passes();
    assert!(e.launches().is_empty());
    pane.assert_runs();
    assert_eq!(ledger.unread_for_member(e.owner).unwrap(), notes);
    assert!(ledger.member_refusals(e.seat).unwrap().is_empty());
    assert!(stored(&e, e.seat).is_none());
}
