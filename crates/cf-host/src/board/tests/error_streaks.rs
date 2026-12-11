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
        vec![Arc::new(ExportHarness), Arc::new(BucketHarness("shared", Some("default")))],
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

/// The board's notes about `key`'s task, in their order.
fn notes_of(rt: &BoardRuntime, p: &cf_ledger::Project, key: PaneKey) -> Vec<String> {
    let all = rt.board.ledger().messages_of(p.id).unwrap();
    all.into_iter().filter(|m| m.from == cf_ledger::Party::Board && m.task_id == key.task).map(|m| m.body).collect()
}

fn rest_of(rt: &BoardRuntime, member_id: i64) -> Option<(u64, String)> {
    rt.board.active_cooldown(member_id).unwrap().map(|rest| (rest.until_ms, rest.reason))
}

#[tokio::test]
async fn an_error_on_a_first_turn_is_told_with_what_the_record_found_by_its_launch_says() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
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
    assert_eq!(rt.settled_failure_of(key, Some(NOW_EPOCH)), (None, None));
    // This turn's, found by its launch, its words masked.
    write(&format!("error {} upstream 500;  password: hunter2hunter2", NOW + 500));
    let failure = rt.settled_failure_of(key, Some(NOW_EPOCH));
    assert_eq!(failure.1.as_ref().map(|error| error.said.as_str()), Some("upstream 500; password: [masked]"));
    assert_eq!(failure.0, None);

    rt.error_stood(key, "p1", 0, None, failure);
    let notes = notes_of(&rt, &p, key);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(
        notes[0].contains("What the harness said (not a report):\n> upstream 500; password: [masked]"),
        "{}",
        notes[0]
    );
    // One error is no rest.
    assert_eq!(rest_of(&rt, w1.id), None);
    assert_eq!(rt.error_streaks.count(w1.id), 1);
}

#[tokio::test]
async fn a_second_error_in_a_row_on_a_new_task_rests_the_member_alone_for_fifteen_minutes() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    // On the same harness and quota bucket: a refusal would rest it too, its errors do not.
    let w2 = member_on(&rt, &p, "w2", MemberRole::Worker, "shared", None, None);

    let first = routed_task_on(&rt, &p, &w1);
    in_error(&rt, first, "p1");
    rt.error_stood(first, "p1", 0, None, (None, None));
    assert_eq!(rest_of(&rt, w1.id), None);
    let told = notes_of(&rt, &p, first);
    assert!(told.len() == 1 && !told[0].contains("cooldown"), "{told:?}");
    // Its task is cancelled, and its terminal forgotten with it: the count is the member's.
    rt.board.ledger().task_set_state(first.task.unwrap(), cf_proto::TaskState::Cancelled, 4).unwrap();
    rt.forget_slot(first);

    let second = routed_task_on(&rt, &p, &w1);
    in_error(&rt, second, "p2");
    rt.error_stood(second, "p2", 0, Some("API Error: 500".to_owned()), (None, None));
    assert_eq!(rest_of(&rt, w1.id), Some((NOW + DEFAULT_QUOTA_COOLDOWN_MS, REPEATED_ERRORS.to_owned())));
    assert_eq!(rest_of(&rt, w2.id), None);
    let live = |key: PaneKey| rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|l| l.quota_error_until_ms);
    // Not started again when the rest ends: no time mends it.
    assert_eq!(live(second), Some(None));
    let told = notes_of(&rt, &p, second);
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].contains("> API Error: 500\n> @w1 was placed in cooldown (15 min) after 2 consecutive harness errors."),
        "{}",
        told[0]
    );
    assert_eq!(rt.error_streaks.count(w1.id), 0);
}

#[tokio::test]
async fn a_turn_that_ended_well_or_a_start_by_the_person_starts_the_count_again() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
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
    let p = project_of(&rt, tmp.path(), "p");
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

/// What a terminal's status line said of its error is masked before anyone is told of it.
#[tokio::test]
async fn what_a_terminal_said_of_its_error_is_masked_before_anyone_is_told() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    in_error(&rt, key, "p1");
    let said = "Bad key: api_key = sk-live-51HfFzKQ2vX9wT8pL3mN".to_owned();
    rt.error_stood(key, "p1", 0, Some(said), (None, None));
    let notes = notes_of(&rt, &p, key);
    assert_eq!(notes.len(), 1, "{notes:?}");
    assert!(notes[0].contains("Bad key: api_key = [masked]"), "{}", notes[0]);
    let all = rt.board.ledger().messages_of(p.id).unwrap();
    assert!(all.iter().all(|m| !m.body.contains("sk-live")), "{all:?}");
}

#[tokio::test]
async fn a_refusal_or_a_member_that_takes_no_tasks_is_no_error_in_a_row() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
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
async fn a_long_quota_reset_rests_the_member_an_hour_and_starts_its_terminal_again_only_at_the_reset() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = export_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "shared", None, None);
    let key = routed_task_on(&rt, &p, &w1);
    in_error(&rt, key, "p1");
    let reset = NOW + 48 * 60 * 60 * 1000;
    let quota = cf_harness::record::Refusal {
        refused: cf_harness::record::Refused::Quota,
        said: "limit".to_owned(),
        at_ms: Some(NOW),
        resets_at_ms: Some(reset),
    };
    rt.error_stood(key, "p1", 0, None, (Some(quota), None));
    assert_eq!(rest_of(&rt, w1.id).map(|(until, _)| until), Some(NOW + MAX_ACCOUNT_COOLDOWN_MS));
    let armed = rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).and_then(|live| live.quota_error_until_ms);
    assert_eq!(armed, Some(EpochMs::from_raw(reset)));
}

/// Codex names its own thread: on its first turn, before the agent's first call to the board,
/// the thread is found among its rollouts by the folder it runs in (and written down), and the
/// error its turn ended in is read there.
#[tokio::test]
async fn an_error_on_a_first_turn_is_told_with_what_the_thread_found_among_its_sessions_says() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![Arc::new(cf_harness::Codex)]);
    let p = project_of(&rt, tmp.path(), "p");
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

    let failure = rt.settled_failure_of(key, Some(NOW_EPOCH));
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
    let p = project_of(&rt, tmp.path(), "p");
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
