//! A harness's error that stood with nothing of it said: what its record says the turn ended in
//! is told, its first turn too; and two such in a row of a member's that no backup took rest it.

use cf_harness::record::{RecordAt, RecordPlace, TurnError};

use super::*;

/// A harness that keeps its record in its terminal's launch folder and names the conversation
/// there (as Devin's export does): `session <name>`, then `error <at_ms> <words>` lines.
struct ExportHarness;

impl Harness for ExportHarness {
    fn id(&self) -> &'static str {
        "export"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        LaunchSpec { conversation: Named::FromItsRecord, ..MockHarness("export").launch(member) }
    }

    fn record_at(&self, place: &RecordPlace<'_>, _name: &str) -> Result<RecordAt, String> {
        place.launch_dir.map(|dir| RecordAt::File(dir.join("record.txt"))).ok_or_else(|| "no launch folder".to_owned())
    }

    fn record_names(&self, text: &str) -> Result<Option<String>, String> {
        Ok(text.lines().next().and_then(|line| line.strip_prefix("session ")).map(str::to_owned))
    }

    fn record_turn_error(&self, text: &str) -> Option<TurnError> {
        let (at, words) = text.lines().rev().find_map(|line| line.strip_prefix("error "))?.split_once(' ')?;
        TurnError::of(words, at.parse().ok())
    }
}

fn export_runtime(tmp: &Path) -> Arc<BoardRuntime> {
    make_runtime_with(
        tmp,
        Arc::new(ManualClock::at(NOW)),
        vec![Arc::new(ExportHarness), Arc::new(NamedHarness("shared"))],
    )
}

/// `key`'s terminal, `pane_id`, in its harness's error, in a turn that began at [`NOW`].
fn in_error(rt: &BoardRuntime, key: PaneKey, pane_id: &str) {
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    telling.status(0, Some(ProgramState::Error));
    let mut live = dummy_live_pane(pane_id, "rg-e", telling);
    live.has_read = true;
    live.turn_began_ms = Some(NOW_EPOCH);
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
}

/// The board's notes about `key`'s task to a member (excluding Person's diagnostic copy), in order.
fn notes_of(rt: &BoardRuntime, p: &cf_ledger::Project, key: PaneKey) -> Vec<String> {
    let all = rt.board.ledger().messages_of(p.id).unwrap();
    all.into_iter()
        .filter(|m| {
            m.from == cf_ledger::Party::Board && matches!(m.to, cf_ledger::Party::Member(_)) && m.task_id == key.task
        })
        .map(|m| m.body)
        .collect()
}

/// The board's technical diagnostic notes about `key`'s task to `Party::Person`, in order.
fn person_notes_of(rt: &BoardRuntime, p: &cf_ledger::Project, key: PaneKey) -> Vec<String> {
    let all = rt.board.ledger().messages_of(p.id).unwrap();
    all.into_iter()
        .filter(|m| m.from == cf_ledger::Party::Board && m.to == cf_ledger::Party::Person && m.task_id == key.task)
        .map(|m| m.body)
        .collect()
}

fn rest_of(rt: &BoardRuntime, member_id: i64) -> Option<(u64, String)> {
    rt.board.active_cooldown(member_id).unwrap().map(|rest| (rest.until_ms, rest.reason))
}

#[tokio::test]
async fn an_error_on_a_first_turn_is_told_with_what_the_record_found_by_its_launch_says() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "export", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    in_error(&rt, key, "p1");
    rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().named_by_its_record =
        Some((key.task, "export".to_owned()));
    // Its first turn: the board has not written its conversation down.
    assert_eq!(rt.board.ledger().conversation_of(w1.id, key.task).unwrap(), None);
    let record = rt.launch_dir(&p, &w1, key).join("record.txt");
    std::fs::create_dir_all(record.parent().unwrap()).unwrap();
    let write = |lines: &str| std::fs::write(&record, format!("session s-1\n{lines}")).unwrap();

    // An error of an earlier turn's is not this one's.
    write(&format!("error {} older trouble", NOW - 10_000));
    assert_eq!(rt.settled_failure_of(key, Some(NOW_EPOCH), None).unwrap(), (None, None));
    // This turn's, found by its launch, its words on one line as they were said.
    write(&format!("error {} upstream 500;  password: hunter2hunter2", NOW + 500));
    let failure = rt.settled_failure_of(key, Some(NOW_EPOCH), None).unwrap();
    assert_eq!(failure.1.as_ref().map(|error| error.said.as_str()), Some("upstream 500; password: hunter2hunter2"));
    assert_eq!(failure.0, None);

    rt.error_stood(key, "p1", 0, None, failure);
    let all_notes: Vec<_> = rt
        .board
        .ledger()
        .messages_of(p.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.from == cf_ledger::Party::Board && m.task_id == key.task)
        .collect();
    // Chief owns the task: Chief gets sanitized note (no harness quote), Person gets the single
    // technical diagnostic note with the full harness quote (`m-4431`).
    assert_eq!(all_notes.len(), 2, "{all_notes:?}");
    let chief_note = all_notes.iter().find(|m| m.to != cf_ledger::Party::Person).unwrap();
    let person_note = all_notes.iter().find(|m| m.to == cf_ledger::Party::Person).unwrap();
    assert!(
        !chief_note.body.contains("hunter2hunter2") && !chief_note.body.contains("upstream 500"),
        "{}",
        chief_note.body
    );
    assert!(
        person_note.body.contains("What the harness said (not a report):\n> upstream 500; password: hunter2hunter2"),
        "{}",
        person_note.body
    );
    // One error is no rest.
    assert_eq!(rest_of(&rt, w1.id), None);
    assert_eq!(rt.error_streaks.count(w1.id), 1);
}

#[tokio::test]
async fn a_second_error_in_a_row_on_a_new_task_rests_the_member_alone_for_fifteen_minutes() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    // On the same harness and quota bucket: a refusal would rest it too, its errors do not.
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);

    let first = routed_task_on(&rt, &p, &w1);
    in_error(&rt, first, "p1");
    rt.error_stood(first, "p1", 0, None, (None, None));
    assert_eq!(rest_of(&rt, w1.id), None);
    let told: Vec<_> = rt
        .board
        .ledger()
        .messages_of(p.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.from == cf_ledger::Party::Board && m.task_id == first.task)
        .collect();
    assert_eq!(told.len(), 2, "{told:?}");
    assert!(told.iter().all(|m| !m.body.contains("cooldown")), "{told:?}");
    // Its task is cancelled, and its terminal forgotten with it: the count is the member's.
    rt.board.ledger().task_set_state(first.task.unwrap(), cf_proto::TaskState::Cancelled, 4).unwrap();
    rt.forget_slot(first);

    let second = routed_task_on(&rt, &p, &w1);
    in_error(&rt, second, "p2");
    rt.error_stood(second, "p2", 0, Some("API Error: 500".to_owned()), (None, None));
    assert_eq!(rest_of(&rt, w1.id), Some((NOW + DEFAULT_QUOTA_COOLDOWN_MS, REPEATED_ERRORS.to_owned())));
    assert_eq!(rest_of(&rt, w2.id), None);
    let live = |key: PaneKey| rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|l| l.quota_recover_now);
    // Not started again when the rest ends: no time mends it.
    assert_eq!(live(second), Some(false));
    let told: Vec<_> = rt
        .board
        .ledger()
        .messages_of(p.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.from == cf_ledger::Party::Board && m.task_id == second.task)
        .collect();
    // Chief gets sanitized note (no harness quote, no cooldown duration); Person gets the single
    // technical diagnostic note with both (`m-4431`).
    assert_eq!(told.len(), 2, "{told:?}");
    let chief_note = told.iter().find(|m| m.to != cf_ledger::Party::Person).unwrap();
    let person_note = told.iter().find(|m| m.to == cf_ledger::Party::Person).unwrap();
    assert!(
        !chief_note.body.contains("API Error: 500")
            && !chief_note.body.contains("cooldown")
            && !chief_note.body.contains("15 min"),
        "{}",
        chief_note.body
    );
    assert!(
        person_note
            .body
            .contains("> API Error: 500\n> @w1 was placed in cooldown (15 min) after 2 consecutive harness errors."),
        "{}",
        person_note.body
    );
    assert_eq!(rt.error_streaks.count(w1.id), 0);
}

#[tokio::test]
async fn a_turn_that_ended_well_or_a_start_by_the_person_starts_the_count_again() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    in_error(&rt, key, "p1");
    rt.error_stood(key, "p1", 0, None, (None, None));
    assert_eq!(rt.error_streaks.count(w1.id), 1);

    // A turn of its, once it had read, that ended well.
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).unwrap();
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        telling.status(10, Some(ProgramState::Working));
        live.telling = telling;
    }
    rt.reported(key, "p1", Some((ProgramState::Idle, None)));
    assert_eq!(rt.error_streaks.count(w1.id), 0);

    // An error after it is the first in a row again: no rest.
    in_error(&rt, key, "p3");
    rt.error_stood(key, "p3", 0, None, (None, None));
    assert_eq!((rt.error_streaks.count(w1.id), rest_of(&rt, w1.id)), (1, None));

    // "Try again now" starts it again too.
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "w1".to_owned() }).unwrap();
    assert_eq!(rt.error_streaks.count(w1.id), 0);
}

/// An error in a task's terminal after its task was reported done is no error of work under way:
/// it counts toward no rest.
#[tokio::test]
async fn an_error_after_its_task_was_reported_done_counts_toward_no_rest() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    assert!(rt.board.work_under_way(w1.id, key.task).unwrap());
    rt.board.ledger().task_set_state(key.task.unwrap(), cf_proto::TaskState::Done, 4).unwrap();
    assert!(!rt.board.work_under_way(w1.id, key.task).unwrap());
    for pane in ["p1", "p2"] {
        in_error(&rt, key, pane);
        rt.error_stood(key, pane, 0, Some("API Error: 500".to_owned()), (None, None));
        assert_eq!((rt.error_streaks.count(w1.id), rest_of(&rt, w1.id)), (0, None), "after {pane}");
    }
}

/// What a terminal's status line said of its error is told as it was said (`BFR-09`).
#[tokio::test]
async fn what_a_terminal_said_of_its_error_is_told_as_it_was_said() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    in_error(&rt, key, "p1");
    let said = "Bad key: api_key = sk-live-51HfFzKQ2vX9wT8pL3mN".to_owned();
    rt.error_stood(key, "p1", 0, Some(said), (None, None));
    let notes = notes_of(&rt, &p, key);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(!notes[0].contains("sk-live-"), "Chief must not see raw harness quote: {}", notes[0]);
    let person = person_notes_of(&rt, &p, key);
    assert_eq!(person.len(), 1, "{person:?}");
    assert!(person[0].contains("Bad key: api_key = sk-live-51HfFzKQ2vX9wT8pL3mN"), "{}", person[0]);
    assert!(!person[0].contains("[masked]"), "{}", person[0]);
}

#[tokio::test]
async fn a_refusal_or_a_member_that_takes_no_tasks_is_no_error_in_a_row() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let lead = member_on(&rt, &p, "lead1", MemberRole::Lead, "shared", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    in_error(&rt, key, "p1");
    // A provider's refusal rests by its own rule, and counts for nothing here.
    let refused = cf_harness::record::Refusal {
        refused: cf_harness::record::Refused::ModelUnavailable,
        said: "model is not supported".to_owned(),
        at_ms: Some(NOW),
        resets_at_ms: None,
    };
    let error = TurnError::of("not said: a refusal's words are", Some(NOW));
    rt.error_stood(key, "p1", 0, None, (Some(refused), error));
    assert_eq!(rt.error_streaks.count(w1.id), 0);
    let told = notes_of(&rt, &p, key);
    assert!(told.len() == 1 && !told[0].contains("not said"), "{told:?}");
    // A lead's own terminal: twice, and no rest of its errors' own.
    let own = PaneKey::own(lead.id);
    for pane in ["l1", "l2"] {
        in_error(&rt, own, pane);
        rt.error_stood(own, pane, 0, None, (None, None));
    }
    assert_eq!(rt.error_streaks.count(lead.id), 0);
    assert!(rest_of(&rt, lead.id).is_none_or(|(_, reason)| reason != REPEATED_ERRORS));
}

#[tokio::test]
async fn a_long_quota_reset_rests_no_one_and_keeps_the_worker_held_past_it() {
    let reset = NOW + 48 * 60 * 60 * 1000;
    let quota = cf_harness::record::Refusal {
        refused: cf_harness::record::Refused::Usage,
        said: "limit".to_owned(),
        at_ms: Some(NOW),
        resets_at_ms: Some(reset),
    };
    assert_eq!(Refused::cooldown_until(&quota, NOW_EPOCH), None);
    #[cfg(unix)]
    {
        let clock = Arc::new(ManualClock::at(NOW));
        let e = teardown::Ends::by_clock(MemberRole::Worker, clock.clone());
        let pane = e.pane(e.key);
        e.live(e.key, |live| {
            live.telling.status(1, Some(ProgramState::Working));
            live.telling.status(2, Some(ProgramState::Error));
            live.error_check = true;
        });
        e.rt.error_stood(e.key, &pane.id, 0, None, (Some(quota), None));
        pane.assert_ended();
        let ledger = e.rt.board.ledger();
        assert_eq!(ledger.member_cooldown_raw(e.seat).unwrap(), None);
        let task = e.key.task.unwrap();
        assert_eq!(ledger.task_refusal(task).unwrap().unwrap().provider_reset_ms, Some(reset));
        e.queue(e.key, "pending");
        clock.advance(reset - NOW + 1);
        e.passes();
        assert!(ledger.task_held(task).unwrap());
        assert!(e.launches().is_empty());
    }
}

/// Codex names its own thread: on its first turn, before the agent's first call to the board,
/// the thread is found among its rollouts by the folder it runs in (and written down), and the
/// error its turn ended in is read there.
#[tokio::test]
async fn an_error_on_a_first_turn_is_told_with_what_the_thread_found_among_its_sessions_says() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(cf_harness::Codex)]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "codex", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    in_error(&rt, key, "p1");
    {
        let mut slots = rt.slots();
        let live = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).unwrap();
        live.named_by_the_agent = Some((key.task, "codex".to_owned()));
        live.launched_at_ms = NOW_EPOCH;
    }
    let cwd = cf_base::paths::canonical(Path::new(&p.dir)).unwrap();
    let day = tmp.path().join(".codex/sessions/2026/12/10");
    std::fs::create_dir_all(&day).unwrap();
    let event = |at: &str, payload: serde_json::Value| {
        serde_json::json!({"timestamp": at, "type": "event_msg", "payload": payload}).to_string()
    };
    let rollout = [
        serde_json::json!({"timestamp": "2026-12-10T10:00:00.000Z", "type": "session_meta",
                           "payload": {"id": "t-one", "cwd": cwd}})
        .to_string(),
        event("2026-12-10T10:00:01.000Z", serde_json::json!({"type": "task_started", "turn_id": "t1"})),
        event(
            "2026-12-10T10:00:02.000Z",
            serde_json::json!({"type": "error", "message": "stream disconnected before completion",
                               "codex_error_info": "response_stream_disconnected"}),
        ),
        event("2026-12-10T10:00:02.000Z", serde_json::json!({"type": "task_complete", "turn_id": "t1", "error": null})),
    ]
    .join("\n");
    std::fs::write(day.join("rollout-2026-12-10T10-00-00-t-one.jsonl"), rollout).unwrap();
    assert_eq!(rt.board.ledger().conversation_of(w1.id, key.task).unwrap(), None);

    let failure = rt.settled_failure_of(key, Some(NOW_EPOCH), None).unwrap();
    assert_eq!(failure.0, None);
    assert_eq!(failure.1.map(|error| error.said), Some("stream disconnected before completion".to_owned()));
    assert_eq!(
        rt.board.ledger().conversation_of(w1.id, key.task).unwrap(),
        Some(("codex".to_owned(), "t-one".to_owned()))
    );
}

/// Two errors in a row on one task with nothing written to its member between them: the member
/// rests, but whoever owns the task was told once for the round already, and is not told again.
#[tokio::test]
async fn a_second_error_on_the_same_task_in_the_same_round_rests_the_member_and_tells_no_one_again() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    for pane in ["p1", "p2"] {
        in_error(&rt, key, pane);
        rt.error_stood(key, pane, 0, None, (None, None));
    }
    assert_eq!(rest_of(&rt, w1.id), Some((NOW + DEFAULT_QUOTA_COOLDOWN_MS, REPEATED_ERRORS.to_owned())));
    let told = notes_of(&rt, &p, key);
    assert!(told.len() == 1 && !told[0].contains("cooldown"), "{told:?}");
}

/// What agy says in its terminal as it refuses a turn for its spent quota, before (or without)
/// writing it in a transcript.
const AGY_QUOTA_SAID: &str =
    "Individual quota reached. Please upgrade your subscription to increase your limits. Resets in 28h25m2s.";
/// When [`AGY_QUOTA_SAID`]'s quota resets, said at [`NOW`].
const AGY_QUOTA_RESETS: u64 = NOW + (28 * 3600 + 25 * 60 + 2) * 1000;

/// The refusal [`AGY_QUOTA_SAID`] is, said at [`NOW`].
fn agy_quota_said() -> cf_harness::record::Refusal {
    cf_harness::record::Refusal {
        refused: cf_harness::record::Refused::Usage,
        said: AGY_QUOTA_SAID.to_owned(),
        at_ms: Some(NOW),
        resets_at_ms: Some(AGY_QUOTA_RESETS),
    }
}

/// agy refuses a worker's turn for its spent quota and says so only in its terminal: there is
/// no transcript, and the worker has no backup. What it said is the refusal: its task stays
/// held, and no one rests, the worker and the members on agy's buckets alike (`QM-11`). Its
/// owner hears of the refusal once.
#[tokio::test]
async fn agy_quota_reached_said_only_in_its_terminal_holds_a_worker_with_no_backup_and_rests_no_one() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = named_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "agy", Some("gemini-3.1-pro-high"), None);
    let key = routed_task_on(&rt, &p, &w1);
    in_error(&rt, key, "p1");
    // No transcript: the board has not written its conversation down, nor can it find one.
    assert_eq!(rt.board.ledger().conversation_of(w1.id, key.task).unwrap(), None);
    // Words that are no refusal are none, and say nothing the record does not.
    assert_eq!(rt.settled_failure_of(key, Some(NOW_EPOCH), Some("API Error: 500")).unwrap(), (None, None));

    let failure = rt.settled_failure_of(key, Some(NOW_EPOCH), Some(AGY_QUOTA_SAID)).unwrap();
    assert_eq!(failure, (Some(agy_quota_said()), None));
    #[cfg(unix)]
    {
        let (e, pane) = worker_fixture(MemberRole::Worker, Arc::new(cf_harness::Agy), Some("gemini-3.1-pro-high"));
        let (rt, p, key, w1) = (e.rt.clone(), e.project.clone(), e.key, e.member());
        rt.board.ledger().conversation_forget(e.seat, key.task).unwrap();
        let lead2 = member_on(&rt, &p, "lead2", MemberRole::Lead, "agy", Some("gemini-3-flash"), None);
        let on_claude = member_on(&rt, &p, "c1", MemberRole::Worker, "agy", Some("claude-opus-4-6"), None);
        rt.error_stood(key, &pane.id, 0, Some(AGY_QUOTA_SAID.to_owned()), failure);
        pane.assert_ended();
        for member in [&w1, &lead2, &on_claude] {
            assert_eq!(rt.board.ledger().member_cooldown_raw(member.id).unwrap(), None, "{}", member.name);
        }
        let fact = rt.board.ledger().task_refusal(key.task.unwrap()).unwrap().unwrap();
        assert_eq!(fact.provider_reset_ms, Some(AGY_QUOTA_RESETS));
        assert_eq!(fact.heading, "quota reached");
        // A refusal is no error in a row.
        assert_eq!(rt.error_streaks.count(w1.id), 0);
        // Still the worker's: no backup took it.
        assert_eq!(rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap().assignee, Some(w1.id));
        let told: Vec<_> = rt
            .board
            .ledger()
            .messages_of(p.id)
            .unwrap()
            .into_iter()
            .filter(|m| m.from == cf_ledger::Party::Board && m.task_id == key.task)
            .collect();
        // Chief owns the task: Chief gets T-1393 §4.2 held wording without quota/provider text;
        // Person gets the single technical diagnostic note with quota reached + reset + raw text.
        assert_eq!(told.len(), 2, "{told:?}");
        let chief_note = told.iter().find(|m| m.to != cf_ledger::Party::Person).unwrap();
        let person_note = told.iter().find(|m| m.to == cf_ledger::Party::Person).unwrap();
        assert!(
            chief_note.body.contains("is on hold with @")
                && !chief_note.body.contains("quota")
                && !chief_note.body.contains(AGY_QUOTA_SAID),
            "{}",
            chief_note.body
        );
        assert!(
            person_note.body.contains("provider refused the turn")
                && person_note.body.contains("quota reached")
                && person_note.body.contains(AGY_QUOTA_SAID),
            "{}",
            person_note.body
        );
        assert!(!person_note.body.contains("harness reported an error"), "{}", person_note.body);
    }
}

/// A standing refusal stays on its seat and tells its coordinator once.
#[tokio::test]
async fn agy_quota_reached_said_only_in_its_terminal_holds_only_the_lead() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = named_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let lead1 = member_on(&rt, &p, "lead1", MemberRole::Lead, "agy", Some("gemini-3.1-pro-high"), None);
    let lead2 = member_on(&rt, &p, "lead2", MemberRole::Lead, "agy", Some("gemini-3-flash"), None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "agy", Some("gemini-3-flash"), None);
    let on_claude = member_on(&rt, &p, "c1", MemberRole::Worker, "agy", Some("claude-opus-4-6"), None);
    let own = PaneKey::own(lead1.id);
    in_error(&rt, own, "l1");
    rt.board.ledger().run_grant_issue("rg-e", lead1.id, None, 1, NOW).unwrap();

    let failure = rt.settled_failure_of(own, Some(NOW_EPOCH), Some(AGY_QUOTA_SAID)).unwrap();
    assert_eq!(failure, (Some(agy_quota_said()), None));
    rt.error_stood(own, "l1", 0, Some(AGY_QUOTA_SAID.to_owned()), failure);

    for member in [&lead1, &lead2, &w1, &on_claude] {
        assert_eq!(rest_of(&rt, member.id), None, "{}", member.name);
    }
    let ledger = rt.board.ledger();
    let fact = ledger.refusal(lead1.id, None).unwrap().unwrap();
    assert!(fact.told);
    assert_eq!(fact.provider_reset_ms, Some(AGY_QUOTA_RESETS));
    assert_eq!(ledger.switch_of(lead1.id).unwrap(), None);
    assert!(!rt.slots()[&own].live.as_ref().unwrap().quota_recover_now);
    let notes = ledger.messages_of(p.id).unwrap();
    // Chief gets the sanitized Lead attention note (no quota/reset/provider detail); Person gets
    // the single technical diagnostic note (`m-4431`).
    assert_eq!(notes.len(), 2, "{notes:?}");
    let chief_note = notes.iter().find(|m| m.to != cf_ledger::Party::Person).unwrap();
    let person_note = notes.iter().find(|m| m.to == cf_ledger::Party::Person).unwrap();
    let expected_cause = Cause::ProviderRefusal {
        kind: RefusalCause::Usage,
        detail: "quota reached",
        said: Some(AGY_QUOTA_SAID),
        backup_why: None,
    };
    assert_eq!(
        chief_note.body,
        text::coordinator_attention_body(MemberRole::Lead, "lead1", &expected_cause, false, text::Reader::Chief)
    );
    assert!(!chief_note.body.contains("quota") && !chief_note.body.contains(AGY_QUOTA_SAID), "{}", chief_note.body);
    assert!(
        person_note.body.contains("quota reached") && person_note.body.contains(AGY_QUOTA_SAID),
        "{}",
        person_note.body
    );
}

/// A harness whose quota's reset its own command says ([`cf_harness::QuotaResetProbe`]): it
/// prints the reset, for the model `m1` only.
#[cfg(unix)]
struct ProbedHarness;

#[cfg(unix)]
impl Harness for ProbedHarness {
    fn id(&self) -> &'static str {
        "probed"
    }

    fn program(&self) -> &'static str {
        "cf4-test-probed"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        MockHarness("probed").launch(member)
    }

    fn record_at(&self, place: &RecordPlace<'_>, name: &str) -> Result<RecordAt, String> {
        ExportHarness.record_at(place, name)
    }

    fn record_refusal(&self, text: &str) -> Option<cf_harness::record::Refusal> {
        let mut r = agy_quota_said();
        match text {
            "stated" => {}
            "stale" => {
                r.at_ms = Some(1);
                r.resets_at_ms = None;
            }
            "usage" => r.resets_at_ms = None,
            _ => return None,
        }
        Some(r)
    }

    fn quota_reset_probe(&self) -> Option<cf_harness::QuotaResetProbe> {
        fn parse(stdout: &str, model: Option<&str>, now_ms: u64) -> Option<u64> {
            let at: u64 = stdout.trim().parse().ok()?;
            (model == Some("m1") && at > now_ms).then_some(at)
        }
        Some(cf_harness::QuotaResetProbe { args: &["usage", "--json"], parse })
    }
}

/// A spent quota said in a terminal with no time it resets in is asked of its harness's own
/// command, for the model its member runs, as a refusal its record says is.
#[cfg(unix)]
#[tokio::test]
async fn a_quota_said_in_a_terminal_with_no_reset_asks_its_harnesss_own_command_when_it_resets() {
    use std::os::unix::fs::PermissionsExt as _;
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(ProbedHarness)]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "probed", Some("m1"), None);
    let key = routed_task_on(&rt, &p, &w1);
    in_error(&rt, key, "p1");
    // Found where programs are under the home.
    let resets = NOW + 2 * 60 * 60 * 1000;
    let bin = tmp.path().join(".bun/bin");
    std::fs::create_dir_all(&bin).unwrap();
    let program = bin.join("cf4-test-probed");
    std::fs::write(&program, format!("#!/bin/sh\n[ \"$1 $2\" = 'usage --json' ] && echo {resets}\n")).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();

    // A rate error never takes this fixture's reset, even when the command would return it.
    let rate = rt.settled_failure_of(key, Some(NOW_EPOCH), Some("429 Too Many Requests")).unwrap().0.unwrap();
    assert_eq!((rate.refused, rate.resets_at_ms), (cf_harness::record::Refused::Rate, None));
    let said = "Individual quota reached. Please upgrade your subscription to increase your limits.";
    let (refusal, error) = rt.settled_failure_of(key, Some(NOW_EPOCH), Some(said)).unwrap();
    assert_eq!(error, None);
    let refusal = refusal.expect("a quota refusal");
    assert_eq!(refusal.refused, cf_harness::record::Refused::Usage);
    assert_eq!((refusal.at_ms, refusal.resets_at_ms), (Some(NOW), Some(resets)));
    let credit = rt.settled_failure_of(key, Some(NOW_EPOCH), Some("credit balance is too low")).unwrap().0.unwrap();
    assert_eq!((credit.refused, credit.resets_at_ms), (cf_harness::record::Refused::Credits, None));
    assert_eq!(rt.settled_failure_of(key, Some(NOW_EPOCH), Some("ordinary error")).unwrap().0, None);

    // Check the record path independently, with the same model and attribution.
    rt.board.ledger().conversation_set(w1.id, key.task, "probed", "fixture", NOW).unwrap();
    let dir = rt.launch_dir(&p, &w1, key);
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("record.txt");
    std::fs::write(&file, "usage").unwrap();
    assert_eq!(rt.settled_refusal_of(key, Some(NOW_EPOCH)).unwrap().resets_at_ms, Some(resets));
    std::fs::write(&file, "stated").unwrap();
    assert_eq!(rt.settled_failure_of(key, Some(NOW_EPOCH), None).unwrap().0, Some(agy_quota_said()));
    std::fs::write(&file, "stale").unwrap();
    assert_eq!(rt.settled_refusal_of(key, Some(NOW_EPOCH)), None);
    std::fs::remove_file(file).unwrap();
    // An absent command leaves the reset unknown.
    std::fs::remove_file(&program).unwrap();
    let (refusal, _) = rt.settled_failure_of(key, Some(NOW_EPOCH), Some(said)).unwrap();
    assert_eq!(refusal.map(|r| (r.refused, r.resets_at_ms)), Some((cf_harness::record::Refused::Usage, None)));
}

#[tokio::test]
async fn claude_status_only_limit_uses_the_named_family_keeps_the_provider_reset_and_rests_no_one() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let source = member_on(&rt, &p, "fe2", MemberRole::Frontend, "claude", None, None);
    let key = routed_task_on(&rt, &p, &source);
    in_error(&rt, key, "p1");
    let said = "You've hit your Fable limit · resets in 68h · private details";
    let failure = rt.settled_failure_of(key, Some(NOW_EPOCH), Some(said)).unwrap();
    assert_eq!(failure.0.as_ref().unwrap().resets_at_ms, Some(NOW + 68 * HOUR_MS));
    #[cfg(unix)]
    {
        let (e, pane) = worker_fixture(MemberRole::Frontend, Arc::new(cf_harness::Claude), None);
        let (rt, p, key, source) = (e.rt.clone(), e.project.clone(), e.key, e.member());
        let same = member_on(&rt, &p, "w2", MemberRole::Worker, "claude", Some("claude-fable-5-2"), None);
        let free = member_on(&rt, &p, "w1", MemberRole::Worker, "claude", Some("claude-opus-5-5"), None);
        rt.error_stood(key, &pane.id, 0, Some(said.into()), failure);
        pane.assert_ended();
        // The same family's member and the other's alike: no one rests (`QM-11`).
        for member in [&source, &same, &free] {
            assert_eq!(rt.board.ledger().member_cooldown_raw(member.id).unwrap(), None, "{}", member.name);
        }
        let fact = rt.board.ledger().task_refusal(key.task.unwrap()).unwrap().unwrap();
        assert_eq!(fact.provider_reset_ms, Some(NOW + 68 * HOUR_MS));
        assert!(fact.heading.contains("Fable limit"));
        let notes = notes_of(&rt, &p, key);
        assert_eq!(notes.len(), 1);
        assert!(!notes[0].contains("Fable limit") && !notes[0].contains("private details"), "{}", notes[0]);
        let person = person_notes_of(&rt, &p, key);
        assert_eq!(person.len(), 1);
        assert!(person[0].contains("Fable limit") && person[0].contains("private details"), "{}", person[0]);
    }
}

#[tokio::test]
async fn qm_rate_neither_moves_nor_counts_as_an_error() {
    for (harness, backup) in [("claude", false), ("claude", true), ("devin", false), ("devin", true)] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(
            tmp.path(),
            Arc::new(ManualClock::at(NOW)),
            vec![Arc::new(MockHarness("mock")), Arc::new(cf_harness::Claude), Arc::new(cf_harness::Devin)],
        );
        let p = project_with_chief(&rt, tmp.path(), "p");
        let w = member_on(&rt, &p, "w1", MemberRole::Worker, harness, Some("opus"), None);
        if backup {
            member_on(&rt, &p, "w1-b", MemberRole::Worker, "mock", None, Some(w.id));
        }
        let key = routed_task_on(&rt, &p, &w);
        in_error(&rt, key, "p1");
        let said = "API Error: 429 Too Many Requests";
        let failure = rt.settled_failure_of(key, Some(NOW_EPOCH), Some(said)).unwrap();
        assert_eq!(failure.0.as_ref().unwrap().refused, cf_harness::record::Refused::Rate);
        rt.error_stood(key, "p1", 0, Some(said.into()), failure);
        assert_eq!(rest_of(&rt, w.id), None);
        // QM-11: no row at all, not even one read as history.
        assert_eq!(rt.board.ledger().member_cooldown_raw(w.id).unwrap(), None);
        assert_eq!(rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap().assignee, Some(w.id));
        assert_eq!(rt.error_streaks.count(w.id), 0);
        let notes = notes_of(&rt, &p, key);
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("did not run on @w1 just now") && !notes[0].contains("rate limit"), "{}", notes[0]);
        assert!(person_notes_of(&rt, &p, key).is_empty(), "rate limit sends 0 diagnostic notes to Person");
        assert!(!rt.slots()[&key].live.as_ref().unwrap().quota_recover_now);
    }
}

#[tokio::test]
async fn qm_completed_turn_with_a_rate_refusal_stays_on_its_worker() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(
        tmp.path(),
        Arc::new(ManualClock::at(NOW)),
        vec![Arc::new(MockHarness("mock")), Arc::new(cf_harness::Devin)],
    );
    let p = project_with_chief(&rt, tmp.path(), "p");
    let worker = member_on(&rt, &p, "w1", MemberRole::Worker, "devin", None, None);
    member_on(&rt, &p, "w1-b", MemberRole::Worker, "mock", None, Some(worker.id));
    let key = routed_task_on(&rt, &p, &worker);
    let mut telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    telling.status(0, Some(ProgramState::Idle));
    telling.status(10, Some(ProgramState::Working));
    let live = dummy_live_pane("p1", "rg-e", telling);
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    let end = rt.record_report(key, "p1", Some((ProgramState::Done, None))).unwrap();
    let log = include_str!("../../../../cf-harness/tests/fixtures/records/quota/devin.json");
    rt.turn_ended_as_known(end, cf_harness::Devin.record_refusal(log), None, None);
    assert_eq!(rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap().assignee, Some(worker.id));
    assert_eq!(rest_of(&rt, worker.id), None);
    assert_eq!(rt.error_streaks.count(worker.id), 0);
    let notes = notes_of(&rt, &p, key);
    assert_eq!(notes.len(), 1);
    assert!(notes[0].contains("did not run on @w1 just now") && !notes[0].contains("rate limit"), "{}", notes[0]);
    assert!(person_notes_of(&rt, &p, key).is_empty(), "rate limit sends 0 diagnostic notes to Person");
    assert!(!rt.slots()[&key].live.as_ref().unwrap().refusal_check);
}

#[tokio::test]
async fn qm_pi_status_cannot_revive_a_discarded_attempt() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(cf_harness::Pi)]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w = member_on(&rt, &p, "w1", MemberRole::Worker, "pi", None, None);
    let key = routed_task_on(&rt, &p, &w);
    let at = EpochMs::from_raw(1_796_140_800_000);
    let say = "429 Usage limit reached";
    let read = |since, words| rt.settled_failure_of(key, Some(since), Some(words));
    use cf_harness::record::Refused as R;
    assert_eq!(read(at, say).unwrap().0.unwrap().refused, R::Usage);
    for said in ["[BOARD_REFUSED] Usage limit reached", "CF4 connection unavailable", ""] {
        assert_eq!(read(at, said), Some((None, None)));
    }
    assert_eq!(rt.settled_failure_of(key, Some(at), None), Some((None, None)));
    let dir = tmp.path().join(".pi/agent/sessions/test");
    std::fs::create_dir_all(&dir).unwrap();
    rt.board.ledger().conversation_set(w.id, key.task, "pi", "fixture", 1).unwrap();
    let write = |log: &str| std::fs::write(dir.join("test_fixture.jsonl"), log).unwrap();
    let log = include_str!("../../../../cf-harness/tests/fixtures/records/quota/pi.jsonl");
    let pending = log.lines().take(4).collect::<Vec<_>>().join("\n");
    let interim = "429 Rate limit reached for requests";
    let stale = at.saturating_add_ms(10_000);
    let absent = pending.replace(r#","replacement":null"#, "");
    assert_ne!(absent, pending);
    for kept in [
        log.lines().take(3).collect::<Vec<_>>().join("\n"),
        pending.replace(r#""replacement":null"#, r#""replacement":{"text":"kept"}"#),
        absent.replace(r#""targetId":"aaa00002""#, r#""targetId":"aaa00001""#),
    ] {
        write(&kept);
        assert_eq!(read(at, say).unwrap().0.unwrap().refused, R::Rate);
    }
    for pending in [&pending, &absent] {
        for words in [say, "402 Out of credits", interim] {
            write(&pending.replace(interim, words));
            assert_eq!(
                (rt.refusal_of(key, Some(at)), read(at, words), rt.settled_failure_of(key, Some(at), None)),
                (None, None, None)
            );
            // An older edit does not veto an unrelated current status.
            assert_eq!(read(stale, "429 Too Many Requests").unwrap().0.unwrap().refused, R::Rate);
        }
        let mut answer: serde_json::Value = serde_json::from_str(log.lines().last().unwrap()).unwrap();
        answer["message"] =
            serde_json::json!({"role":"assistant","stopReason":"stop","content":[{"type":"text","text":"OK"}]});
        write(&format!("{pending}\n{answer}"));
        assert_eq!(read(at, say), None);
        assert_eq!(rt.settled_refusal_of(key, Some(at)), None);

        write(&format!("{pending}\n{}", log.lines().last().unwrap()));
        assert_eq!(read(at, interim).unwrap().0.unwrap().refused, R::Usage);
    }

    write(log);
    let last = rt.settled_refusal_of(key, Some(at)).unwrap();
    assert_eq!((last.refused, last.at_ms, last.resets_at_ms), (R::Usage, Some(1_796_140_802_008), None));
    assert_eq!(read(at, interim), Some((Some(last.clone()), None)));
    assert_eq!(rt.settled_failure_of(key, Some(stale), None), Some((None, None)));
    assert_eq!(read(stale, &last.said), None);
    assert_eq!(read(stale, "402 Out of credits").unwrap().0.unwrap().refused, R::Credits);

    let new_user = serde_json::json!({"type":"message","id":"aaa00005","parentId":"aaa00004",
        "message":{"role":"user","content":[{"type":"text","text":"Quota exhausted"}]}});
    write(&format!("{log}\n{new_user}"));
    assert_eq!(rt.refusal_of(key, Some(at)), None);
    assert_eq!(read(at, &last.said), None);
    assert_eq!(read(at, "402 Out of credits").unwrap().0.unwrap().refused, R::Credits);
}

#[tokio::test]
async fn qm_record_only_rate_never_falls_through_to_an_ordinary_error() {
    for (id, log) in [
        ("devin", r#"{"session_id":"s","steps":[{"source":"system","status_code":429,"message":""}]}"#),
        ("agy", r#"{"type":"ERROR_MESSAGE","code":"RESOURCE_EXHAUSTED"}"#),
    ] {
        for backup in [false, true] {
            let tmp = tempfile::tempdir().unwrap();
            let rt = make_runtime_with(
                tmp.path(),
                Arc::new(ManualClock::at(NOW)),
                vec![Arc::new(MockHarness("mock")), Arc::new(cf_harness::Devin), Arc::new(cf_harness::Agy)],
            );
            let p = project_with_chief(&rt, tmp.path(), "p");
            let worker = member_on(&rt, &p, "w1", MemberRole::Worker, id, None, None);
            if backup {
                member_on(&rt, &p, "w1-b", MemberRole::Worker, "mock", None, Some(worker.id));
            }
            let key = routed_task_on(&rt, &p, &worker);
            in_error(&rt, key, "p1");
            rt.board.ledger().conversation_set(worker.id, key.task, id, "s", 1).unwrap();
            let folders = crate::history::Folders::of(&rt.cfg.env).unwrap();
            let launch = rt.launch_dir(&p, &worker, key);
            let place = folders.place(Path::new(&p.dir), Some(&launch));
            let RecordAt::File(path) = rt.harnesses.get(id).unwrap().record_at(&place, "s").unwrap() else {
                panic!("expected a transcript file");
            };
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, log).unwrap();
            let failure = rt.settled_failure_of(key, Some(NOW_EPOCH), None).unwrap();
            assert_eq!(failure.1, None);
            let rate = failure.0.as_ref().map(|r| (r.refused, r.resets_at_ms));
            rt.error_stood(key, "p1", 0, None, failure);
            assert_eq!(rt.board.ledger().task(key.task.unwrap()).unwrap().unwrap().assignee, Some(worker.id));
            assert_eq!(rest_of(&rt, worker.id), None);
            assert_eq!(
                (rate, rt.error_streaks.count(worker.id)),
                (Some((cf_harness::record::Refused::Rate, None)), 0),
                "{id}"
            );
            assert!(!rt.slots()[&key].live.as_ref().unwrap().quota_recover_now);
            assert_eq!(notes_of(&rt, &p, key).len(), 1);
        }
    }
}

#[cfg(unix)]
fn worker_fixture(
    role: MemberRole,
    harness: Arc<dyn Harness>,
    model: Option<&str>,
) -> (teardown::Ends, teardown::ControlledPane) {
    let mut e = teardown::Ends::new(role);
    let id = harness.id();
    Arc::get_mut(&mut e.rt).unwrap().harnesses.insert(id, harness);
    let ledger = e.rt.board.ledger();
    ledger.member_change(e.seat, id, model, None, None, &[]).unwrap();
    let pane = e.pane(e.key);
    ledger.conversation_set(e.seat, e.key.task, id, "fixture", NOW).unwrap();
    e.live(e.key, |live| {
        live.started_on.0 = id.to_owned();
        live.telling.status(1, Some(ProgramState::Working));
        live.turn_began_ms = Some(NOW_EPOCH);
        live.telling.status(2, Some(ProgramState::Error));
        live.error_check = true;
    });
    (e, pane)
}

#[cfg(unix)]
async fn retry_pi(done: bool) {
    let (e, pane) = worker_fixture(MemberRole::Worker, Arc::new(cf_harness::Pi), None);
    let (rt, key) = (&e.rt, e.key);
    let dir = Path::new(rt.cfg.env.os("HOME").unwrap()).join(".pi/agent/sessions/test");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("test_fixture.jsonl");
    let log = include_str!("../../../../cf-harness/tests/fixtures/records/quota/pi.jsonl");
    std::fs::write(&path, log.lines().take(4).collect::<Vec<_>>().join("\n")).unwrap();
    let at = EpochMs::from_raw(1_796_140_800_000);
    e.live(key, |l| l.turn_began_ms = Some(at));
    rt.clone().told_of_an_error_that_stands(key, pane.id.clone(), Some("429 Usage limit reached".into()), 0).await;
    assert!(!e.live(key, |live| live.error_check));
    let ledger = rt.board.ledger();
    assert!(ledger.task_refusal(key.task.unwrap()).unwrap().is_none());
    assert!(notes_of(rt, &e.project, key).is_empty());
    pane.assert_runs();
    rt.record_report(key, &pane.id, Some((ProgramState::Working, None)));
    std::fs::write(path, log).unwrap();
    let final_refusal = rt.settled_refusal_of(key, Some(at)).unwrap();
    assert_eq!(final_refusal.refused, cf_harness::record::Refused::Usage);
    let state = if done { ProgramState::Done } else { ProgramState::Error };
    let end = rt.record_report(key, &pane.id, Some((state, None)));
    rt.error_stood(key, &pane.id, 0, None, (Some(final_refusal.clone()), None));
    assert!(ledger.task_refusal(key.task.unwrap()).unwrap().is_none());
    if done {
        rt.turn_ended_as_known(end.unwrap(), Some(final_refusal), None, None);
    } else {
        let seq = e.live(key, |l| l.error_seq);
        rt.error_stood(key, &pane.id, seq, None, (Some(final_refusal), None));
    }
    assert!(ledger.task_held(key.task.unwrap()).unwrap());
    assert_eq!(notes_of(rt, &e.project, key).len(), 1);
    pane.assert_ended();
}

#[cfg(unix)]
#[tokio::test]
async fn qmfix_pi_retry_error_observed() {
    retry_pi(false).await;
}

#[cfg(unix)]
#[tokio::test]
async fn qmfix_pi_retry_done_observed() {
    retry_pi(true).await;
}

#[cfg(unix)]
#[tokio::test]
async fn qmfix_reset_metadata_does_not_choose_a_worker_observed() {
    use std::os::unix::fs::PermissionsExt as _;
    let known = NOW + 2 * HOUR_MS;
    for mode in ["known", "missing", "unavailable", "timeout"] {
        for available in [true, false] {
            let (e, pane) = worker_fixture(MemberRole::Worker, Arc::new(ProbedHarness), Some("m1"));
            let (rt, key) = (&e.rt, e.key);
            let spare =
                available.then(|| member_on(rt, &e.project, "spare", MemberRole::Worker, "stand", None, Some(e.seat)));
            let bin = Path::new(rt.cfg.env.os("HOME").unwrap()).join(".bun/bin");
            std::fs::create_dir_all(&bin).unwrap();
            let script = bin.join("cf4-test-probed");
            if mode != "missing" {
                let body = match mode {
                    "known" => format!("echo {known}"),
                    "unavailable" => "exit 3".to_owned(),
                    _ => "exec /bin/sleep 15".to_owned(),
                };
                std::fs::write(&script, format!("#!/bin/sh\n[ \"$1 $2\" = 'usage --json' ] || exit 4\n{body}\n"))
                    .unwrap();
                std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
            let start = Instant::now();
            let failure = rt.settled_failure_of(key, Some(NOW_EPOCH), Some("Individual quota reached.")).unwrap();
            if mode == "timeout" {
                assert!(start.elapsed() >= QUOTA_PROBE_BOUND && start.elapsed() < Duration::from_secs(14));
            }
            rt.error_stood(key, &pane.id, 0, None, failure);
            pane.assert_ended();
            let ledger = rt.board.ledger();
            let task = key.task.unwrap();
            let fact = ledger.task_refusal(task).unwrap().unwrap();
            assert_eq!(fact.provider_reset_ms, (mode == "known").then_some(known));
            // A stated reset is information: no one rests until it (`QM-11`).
            assert_eq!(ledger.member_cooldown_raw(e.seat).unwrap(), None);
            assert_eq!(fact.to_member_id, spare.as_ref().map(|b| b.id));
            assert_eq!(ledger.task_held(task).unwrap(), !available);
            assert_eq!(rt.task_awaits_recovery(key), !available);
            assert_eq!(ledger.task(task).unwrap().unwrap().assignee, Some(spare.map_or(e.seat, |m| m.id)));
            assert_eq!(notes_of(rt, &e.project, key).len(), 1);
            if !available {
                e.queue(key, "still waiting");
                e.passes();
                assert!(e.slot(key, |slot| slot.live.is_none()));
            }
            assert!(e.launches().is_empty());
        }
    }
}
