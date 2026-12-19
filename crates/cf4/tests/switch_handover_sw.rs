//! Offline fixture/host acceptance proof suite for `T-1262` (`SW-A7` / `SW-02` / `SW-04` / `SW-A6`).
//!
//! IMPORTANT: Every test in this file runs strictly offline against local scripted/fixture
//! harnesses and an in-process `HostServer` + real `cf4` CLI binary. This suite is **offline
//! fixture/host evidence**, NOT live real-CLI model evidence (kept strictly separate per `SW-A7`).

#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use std::sync::atomic::{AtomicBool, Ordering};

use cf_proto::{BoardCall, Off, ProgramState, SwitchStart};
use common::*;

/// Fixture harness identical to [`Scripted`] except it strips `STANDIN_RECORD` so the outgoing
/// process never writes a readable transcript on disk (simulates a silent/no-transcript harness).
struct NoTranscriptHarness(&'static str, Scripted);

impl Harness for NoTranscriptHarness {
    fn id(&self) -> &'static str {
        self.0
    }

    fn program(&self) -> &'static str {
        self.1.program()
    }

    fn model_read(&self, place: &cf_harness::models::ReadPlace<'_>) -> Option<cf_harness::models::ModelRead> {
        self.1.model_read(place)
    }

    fn flags(&self) -> &'static [Flag] {
        self.1.flags()
    }

    fn pick_flags(&self) -> cf_harness::pick::PickFlags {
        self.1.pick_flags()
    }

    fn record_at(
        &self,
        place: &cf_harness::record::RecordPlace<'_>,
        name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        self.1.record_at(place, name)
    }

    fn record_entries(&self, text: &str) -> Vec<cf_harness::record::Entry> {
        self.1.record_entries(text)
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut spec = self.1.launch(member);
        spec.env.retain(|(k, _)| k != "STANDIN_RECORD");
        spec.env.push(("STANDIN_HARNESS".to_owned(), self.0.to_owned()));
        spec
    }
}

/// Fixture harness whose launch fails synchronously with a nonexistent executable whenever `fail`
/// is set, and launches normally like [`Other`] when `fail` is cleared.
struct FlakySpawnHarness {
    id: &'static str,
    fail: Arc<AtomicBool>,
    inner: Scripted,
}

impl Harness for FlakySpawnHarness {
    fn id(&self) -> &'static str {
        self.id
    }

    fn program(&self) -> &'static str {
        if self.fail.load(Ordering::SeqCst) {
            "/nonexistent/cf4-sw-a7-missing-harness-bin"
        } else {
            self.inner.program()
        }
    }

    fn model_read(&self, place: &cf_harness::models::ReadPlace<'_>) -> Option<cf_harness::models::ModelRead> {
        self.inner.model_read(place)
    }

    fn flags(&self) -> &'static [Flag] {
        self.inner.flags()
    }

    fn pick_flags(&self) -> cf_harness::pick::PickFlags {
        self.inner.pick_flags()
    }

    fn record_at(
        &self,
        place: &cf_harness::record::RecordPlace<'_>,
        name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        self.inner.record_at(place, name)
    }

    fn record_entries(&self, text: &str) -> Vec<cf_harness::record::Entry> {
        self.inner.record_entries(text)
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let mut spec = self.inner.launch(member);
        spec.env.push(("STANDIN_HARNESS".to_owned(), self.id.to_owned()));
        if self.fail.load(Ordering::SeqCst) {
            spec.program = "/nonexistent/cf4-sw-a7-missing-harness-bin".to_owned();
            spec.args = Vec::new();
        }
        spec
    }
}

fn normal_scripted() -> Scripted {
    Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing }
}

fn parse_reply(json: &str) -> BoardReply {
    serde_json::from_str(json).unwrap_or_else(|e| panic!("invalid BoardReply JSON ({e}): {json}"))
}

fn write_steps(scene: &Scene, name: &str, steps: &[&str]) -> String {
    let file = scene.root.join(format!("{name}.steps"));
    std::fs::write(&file, steps.join("\n") + "\n").unwrap();
    file.to_string_lossy().into_owned()
}

/// SW-A7 #1 (offline fixture/host proof): silent outgoing model that never reports idle (`!at_rest`)
/// and writes no transcript -> deferred `MemberSwitch` stays pending with `pending_switch.waiting_on`
/// -> promoting via CLI `cf4 team switch <name> --now` (and wire `BoardCall::MemberSwitchNow`) cuts
/// immediately, commits switch, delivers handover noting missing readable transcript, and spawns
/// incoming harness.
#[test]
fn sw_a7_1_silent_outgoing_model_defers_with_waiting_reason_then_promotes_with_switch_now() {
    let scene = Scene::make(None, |root| {
        Host::start_all(
            root,
            vec![
                Arc::new(NoTranscriptHarness("silent", normal_scripted())),
                Arc::new(Other("other", normal_scripted())),
            ],
            scene_env(root),
        )
    });

    // Chief runs on `silent` (no transcript file written), hangs inside turn 1 forever without
    // ever reporting idle/done, then on `other` reads the handover and the re-delivered cut brief.
    let chief_steps = write_steps(
        &scene,
        "chief",
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 600", scene.o("chief-busy")),
            &format!("cf4 inbox > {}", scene.o("chief-handover.txt")),
            &format!("cf4 inbox > {}", scene.o("chief-again.txt")),
        ],
    );
    scene.cf4(&["project", "add", "--harness", "silent", "--model", "m-1", "--", &chief_steps]);

    // Also add a Lead on `silent` to verify direct wire `BoardCall::MemberSwitchNow` promotion.
    let lead_steps = write_steps(
        &scene,
        "lead1",
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 600", scene.o("lead-busy")),
            &format!("cf4 inbox > {}", scene.o("lead-handover.txt")),
            &format!("cf4 inbox > {}", scene.o("lead-again.txt")),
        ],
    );
    scene.cf4(&["team", "add", "lead1", "--role", "lead", "--harness", "silent", "--model", "m-1", "--", &lead_steps]);

    // Trigger active turns on both Chief and lead1; neither ever reports idle or writes a transcript.
    scene.cf4(&["say", "chief", "Investigate prod latency."]);
    wait(20, "chief to enter silent turn", || {
        scene.out.join("chief-busy").exists() && !member_shown(&scene, "chief").at_rest
    });

    // Deferred switch on Chief via CLI (`--json` to inspect `SwitchStart::Deferred` + `pending_switch`).
    let deferred_json = scene.cf4(&["--json", "team", "switch", "chief", "--harness", "other", "--model", "m-2"]);
    let BoardReply::MemberSwitched { member, start, .. } = parse_reply(&deferred_json) else {
        panic!("expected MemberSwitched: {deferred_json}");
    };
    assert_eq!(start, Some(SwitchStart::Deferred));
    assert!(!member.at_rest, "{member:?}");
    let pending = member.pending_switch.as_ref().expect("pending_switch populated");
    assert_eq!(pending.to, "other (m-2)");
    assert!(!pending.skip_history);
    let waiting_reason = pending.waiting_on.as_deref().expect("waiting_on populated");
    assert!(!waiting_reason.is_empty(), "{pending:?}");

    // `cf4 board` shows the waiting reason concisely beside the pending switch.
    let board_text = scene.cf4(&["board"]);
    assert!(board_text.contains(&format!("changes to other (m-2) after this turn ({waiting_reason})")), "{board_text}");

    // Confirm it remains pending (never auto-cuts a silent model).
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(member_shown(&scene, "chief").switching_to.as_deref(), Some("other (m-2)"));
    assert_eq!(std::fs::read_to_string(format!("{chief_steps}.turn")).unwrap().trim(), "1");

    // Promote Chief via CLI `cf4 team switch chief --now` (emits `BoardCall::MemberSwitchNow`).
    let promoted = scene.cf4(&["team", "switch", "chief", "--now"]);
    assert!(
        promoted.contains("chief is switched to other (m-2)")
            && promoted.contains("hand-over queued")
            && promoted.contains("new terminal starting"),
        "{promoted}"
    );

    wait(30, "chief handover on incoming harness", || !scene.out("chief-handover.txt").is_empty());
    let handover = scene.out("chief-handover.txt");
    for expected in [
        "You are the Chief now.",
        "from silent (m-1) to you, other (m-2)",
        "did not save a readable transcript",
        "was cut off in the middle of a turn",
        "Investigate prod latency.",
    ] {
        assert!(handover.contains(expected), "missing {expected:?} in:\n{handover}");
    }
    wait(30, "chief cut brief re-delivered", || scene.out("chief-again.txt").contains("Investigate prod latency."));
    assert_eq!(
        std::fs::read_to_string(format!("{chief_steps}.harnesses")).unwrap().lines().collect::<Vec<_>>(),
        ["silent", "other"]
    );

    // Verify direct wire `BoardCall::MemberSwitchNow` promotion on silent `lead1` as well.
    scene.cf4_as_chief(&["say", "lead1", "Audit queue backpressure."]);
    wait(20, "lead1 to enter silent turn", || {
        scene.out.join("lead-busy").exists() && !member_shown(&scene, "lead1").at_rest
    });
    let lead_deferred = scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2"]);
    assert!(
        lead_deferred.contains("once its turn ends")
            && lead_deferred.contains("Waiting on:")
            && lead_deferred.contains("cf4 team switch lead1 --now"),
        "{lead_deferred}"
    );
    let wire_resp = asked_of(
        &scene,
        Some(scene.project.to_string_lossy().into_owned()),
        BoardCall::MemberSwitchNow { name: "lead1".to_owned() },
    );
    let HostResponse::Board { reply } = wire_resp else { panic!("expected Board reply: {wire_resp:?}") };
    let BoardReply::MemberSwitched { member: lead_now, start: lead_start, .. } = *reply else {
        panic!("expected MemberSwitched: {reply:?}");
    };
    assert_eq!(lead_start, Some(SwitchStart::HandoverQueued));
    assert_eq!(lead_now.harness, "other");
    assert_eq!(lead_now.model.as_deref(), Some("m-2"));
    assert!(lead_now.pending_switch.is_none());
    wait(30, "lead1 handover on incoming harness", || !scene.out("lead-handover.txt").is_empty());
    assert!(scene.out("lead-handover.txt").contains("did not save a readable transcript"));
    wait(30, "lead1 cut brief re-delivered", || scene.out("lead-again.txt").contains("Audit queue backpressure."));
}

/// SW-A7 #2 (offline fixture/host proof): out-of-quota outgoing model cannot be asked for a
/// summary -> switched cleanly with zero calls to the outgoing model; handover is built purely
/// from persisted state and retains the block until the incoming run succeeds.
#[test]
fn sw_a7_2_out_of_quota_outgoing_model_switches_without_outgoing_call_using_persisted_state() {
    let scene = Scene::bare_saying();
    let outgoing_called = scene.o("outgoing-called-again");
    let steps = write_steps(
        &scene,
        "chief",
        &[
            // Turn 1 on `scripted`: records substantive dialogue, then hits a provider usage limit.
            "cf4 inbox > /dev/null \
             && printf 'person\\t1001\\tBuild the billing webhook with idempotency keys.\\n' >> \"$STANDIN_RECORD\" \
             && printf 'agent\\t1002\\tDrafted webhook handler outline before quota exhaustion.\\n' >> \"$STANDIN_RECORD\" \
             && printf 'refused\\t%s\\tusage_limit_exceeded: weekly quota exhausted\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\" \
             && touch \"$END_IN_ERROR\"",
            // Turn 2 must run ONLY on `other`; if `scripted` were ever asked for a summary it flags failure.
            &format!(
                "if [ \"${{STANDIN_HARNESS:-scripted}}\" = 'scripted' ]; then touch {outgoing_called}; exit 1; fi \
                 && cf4 inbox > {}",
                scene.o("handover.txt")
            ),
        ],
    );
    scene.cf4(&["project", "add", "--harness", "scripted", "--model", "m-1", "--", &steps]);
    scene.cf4(&["say", "chief", "Build the billing webhook."]);
    wait(20, "chief quota refusal to be recorded", || {
        let chief = member_shown(&scene, "chief");
        matches!(chief.availability, cf_proto::Availability::Blocked { actions, .. } if actions.contains(&cf_proto::BlockAction::Switch))
            && chief.limit.is_some()
            && !chief.running
    });
    assert_eq!(std::fs::read_to_string(format!("{steps}.turn")).unwrap().trim(), "1");
    let lines_before = std::fs::read_to_string(format!("{steps}.lines")).unwrap().lines().count();
    assert_eq!(lines_before, 1);

    // Switch Chief to `other` without relying on the out-of-quota outgoing model.
    let reply_json = scene.cf4(&["--json", "team", "switch", "chief", "--harness", "other", "--model", "m-2", "--now"]);
    let BoardReply::MemberSwitched { member, start, .. } = parse_reply(&reply_json) else {
        panic!("expected MemberSwitched: {reply_json}");
    };
    assert!(matches!(start, Some(SwitchStart::NotStarted { ref why }) if why.contains("blocked")), "{start:?}");
    assert_eq!(member.harness, "other");
    // A Switch keeps the incident until a run on what it runs now succeeds (`QM-09`): the reply
    // never says it recovered.
    assert!(
        matches!(member.availability, cf_proto::Availability::Blocked { .. }),
        "switch keeps the block: {member:?}"
    );

    let cf_proto::Availability::Blocked { key, actions, .. } = member.availability else { unreachable!() };
    assert!(actions.contains(&cf_proto::BlockAction::TryAgain));
    assert!(!member.running);
    assert_eq!(std::fs::read_to_string(format!("{steps}.turn")).unwrap().trim(), "1");
    scene.cf4(&[
        "team",
        "retry",
        "chief",
        "--incident",
        &key.incident.to_string(),
        "--version",
        &key.version.to_string(),
    ]);
    wait(30, "incoming harness to read handover", || !scene.out("handover.txt").is_empty());
    assert!(!scene.out.join("outgoing-called-again").exists(), "outgoing model must never be called for a summary");
    let handover = scene.out("handover.txt");
    for expected in [
        "from scripted (m-1) to you, other (m-2)",
        "Build the billing webhook.",
        "Build the billing webhook with idempotency keys.",
        "Drafted webhook handler outline before quota exhaustion.",
    ] {
        assert!(handover.contains(expected), "missing {expected:?} in:\n{handover}");
    }
    assert_eq!(
        std::fs::read_to_string(format!("{steps}.harnesses")).unwrap().lines().collect::<Vec<_>>(),
        ["scripted", "other"]
    );
}

/// SW-A7 #3 (offline fixture/host proof): already-gone outgoing terminal (`!running`, `!stopped`) ->
/// switch succeeds cleanly (even without `--now`) and delivers handover without stranding.
#[test]
fn sw_a7_3_already_gone_outgoing_terminal_switches_cleanly_without_stranding() {
    let scene = Scene::bare_saying();
    let pid_file = scene.o("chief.pid");
    let steps = write_steps(
        &scene,
        "chief",
        &[
            &format!(
                "echo $PPID > {pid_file} && cf4 inbox > /dev/null \
                 && printf 'person\\t1001\\tShip structured audit logs.\\n' >> \"$STANDIN_RECORD\" \
                 && printf 'agent\\t1002\\tAudit log schema drafted.\\n' >> \"$STANDIN_RECORD\""
            ),
            &format!("cf4 inbox > {}", scene.o("handover.txt")),
        ],
    );
    scene.cf4(&["project", "add", "--harness", "scripted", "--model", "m-1", "--", &steps]);
    scene.cf4(&["say", "chief", "Ship audit logs."]);

    let store = store_of(&scene);
    let chief_id = store.chief(store.projects().unwrap()[0].id).unwrap().unwrap().id;
    wait(20, "turn 1 finished and transcript copied", || {
        scene.out.join("chief.pid").exists()
            && member_shown(&scene, "chief").status.is_some_and(|s| s.state == ProgramState::Done)
            && store
                .said_of(chief_id)
                .unwrap()
                .iter()
                .any(|c| c.lines.iter().any(|l| l.text.contains("Audit log schema drafted.")))
    });
    drop(store);

    // End the outgoing stand-in process externally so the terminal is genuinely gone (`!running`, `!stopped`).
    let pid = scene.out("chief.pid").trim().to_owned();
    let _ = Program::new("kill").args(["-TERM", &pid]).output();
    wait(20, "outgoing terminal to be gone", || {
        let chief = member_shown(&scene, "chief");
        !chief.running && !chief.stopped && chief.at_rest
    });

    // Switch without `--now`: must commit immediately (never deferred/stranded) and deliver handover.
    let reply_json = scene.cf4(&["--json", "team", "switch", "chief", "--harness", "other", "--model", "m-2"]);
    let BoardReply::MemberSwitched { member, start, .. } = parse_reply(&reply_json) else {
        panic!("expected MemberSwitched: {reply_json}");
    };
    assert_eq!(start, Some(SwitchStart::HandoverQueued));
    assert_eq!(member.harness, "other");
    assert!(member.switching_to.is_none() && member.pending_switch.is_none(), "{member:?}");

    wait(30, "incoming harness to read handover", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    for expected in [
        "from scripted (m-1) to you, other (m-2)",
        "Ship audit logs.",
        "Ship structured audit logs.",
        "Audit log schema drafted.",
    ] {
        assert!(handover.contains(expected), "missing {expected:?} in:\n{handover}");
    }
    assert!(member_shown(&scene, "chief").running);
}

/// SW-A7 #4 (offline fixture/host proof): cross-harness Chief switch preserves `cf4 history`,
/// carries substantive user request surviving trailing `"OK"`, active `.specs/registry.md` pointer
/// (when specs enabled, excluding completed specs), open board items, and neutral reference-only
/// framing (no `"Then tell..."` closing).
#[test]
fn sw_a7_4_cross_harness_chief_switch_preserves_history_substantive_request_specs_and_open_work() {
    let scene = Scene::bare_saying();
    let chief_steps = write_steps(
        &scene,
        "chief",
        &[
            // Turn 1: reads w1's T-1 completion notice (leaving T-1 `Done`, awaiting decision).
            "cf4 inbox > /dev/null",
            // Turn 2: reads substantive board request, writes terminal dialogue ending with "OK".
            "cf4 inbox > /dev/null \
             && printf 'person\\t1001\\tDesign the OAuth token refresh flow with sliding expiration.\\n' >> \"$STANDIN_RECORD\" \
             && printf 'agent\\t1002\\tDrafted token refresh plan with 15m access tokens. Ready to proceed?\\n' >> \"$STANDIN_RECORD\" \
             && printf 'person\\t1003\\tOK\\n' >> \"$STANDIN_RECORD\"",
            // Turn 3: reads trailing board "OK" acknowledgment.
            "cf4 inbox > /dev/null",
            // Turn 4 (after switch to `other`): reads handover and checks `cf4 history`.
            &format!("cf4 inbox > {} && cf4 history > {}", scene.o("handover.txt"), scene.o("chief-history.txt")),
        ],
    );
    scene.cf4(&["project", "add", "--harness", "scripted", "--model", "m-1", "--effort", "low", "--", &chief_steps]);

    // Turn the legacy specs setting on and write `.specs/registry.md` with one active spec and one
    // completed spec.
    scene.cf4(&["specs", "set", "--on"]);
    let specs_dir = scene.project.join(".specs");
    std::fs::create_dir_all(&specs_dir).unwrap();
    std::fs::write(
        specs_dir.join("registry.md"),
        "# Spec Registry\n\n\
         | ID | Title | Status | Priority | Progress | Updated |\n\
         |---|---|---|---|---|---|\n\
         | legacy-v1 | Legacy auth | completed | low | 3/3 | 2026-12-01 |\n\
         | auth-flow | OAuth token refresh | active | high | 2/4 | 2026-12-16 |\n",
    )
    .unwrap();

    // Add a worker that finishes T-1 so T-1 sits `Done`, awaiting Chief's decision (open board item).
    scene.member("w1", "worker", &["cf4 inbox > /dev/null && cf4 task finish Implemented refresh endpoint"]);
    scene.cf4_as_chief(&[
        "task",
        "new",
        "Implement refresh endpoint",
        "--brief",
        "Add sliding refresh.",
        "--tier",
        "standard",
    ]);
    scene.wait_task("T-1", TaskState::Done);
    wait(20, "chief turn 1 done (w1 result read)", || {
        std::fs::read_to_string(format!("{chief_steps}.turn")).is_ok_and(|t| t.trim() == "1")
            && member_shown(&scene, "chief").status.is_some_and(|s| s.state == ProgramState::Done)
    });

    // Send substantive board request followed by trailing "OK" acknowledgment.
    scene.cf4(&["say", "chief", "Coordinate the OAuth token refresh rollout with telemetry."]);
    wait(20, "chief turn 2 done", || {
        std::fs::read_to_string(format!("{chief_steps}.turn")).is_ok_and(|t| t.trim() == "2")
            && member_shown(&scene, "chief").status.is_some_and(|s| s.state == ProgramState::Done)
    });
    scene.cf4(&["say", "chief", "OK"]);
    wait(20, "chief turn 3 done", || {
        std::fs::read_to_string(format!("{chief_steps}.turn")).is_ok_and(|t| t.trim() == "3")
            && member_shown(&scene, "chief").status.is_some_and(|s| s.state == ProgramState::Done)
    });

    // Cross-harness switch: `scripted` -> `other (m-2 · high)`.
    scene.cf4(&["team", "switch", "chief", "--harness", "other", "--model", "m-2", "--effort", "high", "--now"]);
    wait(30, "chief to read handover and history on other", || {
        !scene.out("handover.txt").is_empty() && !scene.out("chief-history.txt").is_empty()
    });

    let handover = scene.out("handover.txt");
    for expected in [
        "You are the Chief now. The user switched this project's Chief from scripted (m-1 · low) to you, other (m-2 · high).",
        "This handover is reference context only",
        "Coordinate the OAuth token refresh rollout with telemetry.",
        "(followed by \"OK\")",
        "Design the OAuth token refresh flow with sliding expiration.",
        "Drafted token refresh plan with 15m access tokens. Ready to proceed?",
        "Active project specifications (reference):",
        "Registry: .specs/registry.md",
        "auth-flow (active, 2/4): OAuth token refresh",
        "What is open on the board now:",
        "T-1 \"Implement refresh endpoint\": @w1's result waits for your decision",
        "Review the current board state and recent context above.",
        "continue from where the previous session left off.",
    ] {
        assert!(handover.contains(expected), "missing {expected:?} in:\n{handover}");
    }
    assert!(!handover.contains("legacy-v1"), "completed spec must not appear in handover:\n{handover}");
    assert!(!handover.contains("Then tell"), "handover must use neutral closing:\n{handover}");

    // `cf4 history` preserves earlier conversation across the cross-harness switch.
    let chief_history = scene.out("chief-history.txt");
    let person_history = scene.cf4(&["history", "--of", "chief"]);
    for history in [&chief_history, &person_history] {
        for expected in [
            "── the Chief on scripted (m-1 · low)",
            "── the Chief on other (m-2 · high)",
            "Design the OAuth token refresh flow with sliding expiration.",
            "Coordinate the OAuth token refresh rollout with telemetry.",
        ] {
            assert!(history.contains(expected), "missing {expected:?} in history:\n{history}");
        }
    }
}

/// SW-A7 #5 (offline fixture/host proof): `--fresh` (`skip_history: true`) starts a new session
/// with no handover, keeps earlier conversations readable via `cf4 history`, and reports honest
/// `SwitchStart::Spawned` (and `SwitchStart::NotStarted` when paused or stopped).
#[test]
fn sw_a7_5_start_fresh_writes_no_handover_keeps_history_and_reports_honest_start_states() {
    let scene = Scene::bare_new(Door::TypedLine);
    let steps = write_steps(
        &scene,
        "chief",
        &[
            "cf4 inbox > /dev/null \
             && printf 'person\\t1001\\tKeep the original architecture notes.\\n' >> \"$STANDIN_RECORD\" \
             && printf 'agent\\t1002\\tRecorded architecture notes.\\n' >> \"$STANDIN_RECORD\"",
            &format!("cf4 inbox > {}", scene.o("after-fresh.txt")),
        ],
    );
    scene.cf4(&["project", "add", "--harness", "scripted", "--model", "m-1", "--", &steps]);
    scene.cf4(&["say", "chief", "Initial topic."]);
    let store = store_of(&scene);
    let chief_id = store.chief(store.projects().unwrap()[0].id).unwrap().unwrap().id;
    wait(20, "turn 1 copied before fresh switch", || {
        member_shown(&scene, "chief").status.is_some_and(|s| s.state == ProgramState::Done)
            && store
                .said_of(chief_id)
                .unwrap()
                .iter()
                .any(|c| c.lines.iter().any(|l| l.text.contains("Recorded architecture notes.")))
    });
    drop(store);

    // 1. Live `--fresh` switch -> `SwitchStart::Spawned`, no handover, earlier history intact.
    let spawned_json =
        scene.cf4(&["--json", "team", "switch", "chief", "--harness", "other", "--model", "m-2", "--fresh", "--now"]);
    let BoardReply::MemberSwitched { member, start, .. } = parse_reply(&spawned_json) else {
        panic!("expected MemberSwitched: {spawned_json}");
    };
    assert_eq!(start, Some(SwitchStart::Spawned));
    assert!(member.running && member.unread == 0 && member.harness == "other", "{member:?}");
    assert!(waiting_for(&scene, "chief").is_empty(), "fresh switch must write no handover");
    assert!(scene.out("after-fresh.txt").is_empty());

    // Plain CLI `--fresh` switch uses honest SW-04 wording (no banned promises).
    let fresh_cli =
        scene.cf4(&["team", "switch", "chief", "--harness", "scripted", "--model", "m-1", "--fresh", "--now"]);
    assert!(
        fresh_cli.contains("chief is switched to scripted (m-1)")
            && fresh_cli.contains("new terminal started")
            && fresh_cli.contains("no hand-over")
            && fresh_cli.contains("cf4 history"),
        "{fresh_cli}"
    );
    for banned in ["0 tokens", "waiting for your message", "idle until it is told something"] {
        assert!(!fresh_cli.contains(banned), "must not contain {banned:?}: {fresh_cli}");
    }

    // Earlier conversation stays readable via `cf4 history`.
    let history = scene.cf4(&["history", "--of", "chief"]);
    assert!(
        history.contains("Keep the original architecture notes.") && history.contains("Recorded architecture notes."),
        "{history}"
    );

    // 2. Paused project -> `SwitchStart::NotStarted` with paused reason.
    scene.cf4(&["project", "close"]);
    let paused_json =
        scene.cf4(&["--json", "team", "switch", "chief", "--harness", "other", "--model", "m-2", "--fresh"]);
    let BoardReply::MemberSwitched { member: paused_chief, start: paused_start, .. } = parse_reply(&paused_json) else {
        panic!("expected MemberSwitched: {paused_json}");
    };
    assert!(
        matches!(paused_start, Some(SwitchStart::NotStarted { ref why }) if why.contains("paused")),
        "{paused_start:?}"
    );
    assert!(!paused_chief.running);

    // 3. Stopped seat -> `SwitchStart::NotStarted` with stopped reason (both JSON and CLI text).
    scene.cf4(&["project", "resume"]);
    scene.cf4(&["team", "stop", "chief"]);
    let stopped_json =
        scene.cf4(&["--json", "team", "switch", "chief", "--harness", "scripted", "--model", "m-1", "--fresh"]);
    let BoardReply::MemberSwitched { member: stopped_chief, start: stopped_start, .. } = parse_reply(&stopped_json)
    else {
        panic!("expected MemberSwitched: {stopped_json}");
    };
    assert!(
        matches!(stopped_start, Some(SwitchStart::NotStarted { ref why }) if why.contains("stopped")),
        "{stopped_start:?}"
    );
    assert!(!stopped_chief.running && stopped_chief.stopped);

    let stopped_cli = scene.cf4(&["team", "switch", "chief", "--harness", "other", "--model", "m-2", "--fresh"]);
    assert!(
        stopped_cli.contains("chief is switched to other (m-2)")
            && stopped_cli.contains("new terminal was not started")
            && stopped_cli.contains("stopped"),
        "{stopped_cli}"
    );
}

/// SW-A7 #6 (offline fixture/host proof): repeated switch before the first handover is read
/// supersedes the earlier handover so the incoming session receives only ONE current handover
/// (no stale duplicate).
#[test]
fn sw_a7_6_repeated_switch_supersedes_unread_handover_without_stale_duplicate() {
    let scene = Scene::bare_new(Door::TypedLine);
    let steps = write_steps(
        &scene,
        "chief",
        &[
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > {}", scene.o("handover-1.txt")),
            &format!("cf4 inbox > {}", scene.o("handover-2.txt")),
        ],
    );
    scene.cf4(&["project", "add", "--harness", "scripted", "--model", "m-1", "--", &steps]);
    scene.cf4(&["say", "chief", "Keep one current handover."]);
    wait(20, "turn 1 done", || {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|t| t.trim() == "1")
            && member_shown(&scene, "chief").status.is_some_and(|s| s.state == ProgramState::Done)
    });

    // Pause project, then switch twice before any incoming terminal reads the first handover.
    scene.cf4(&["project", "close"]);
    scene.cf4(&["team", "switch", "chief", "--harness", "other", "--model", "m-2"]);
    scene.cf4(&["team", "switch", "chief", "--harness", "scripted", "--model", "m-3"]);
    assert_eq!(member_shown(&scene, "chief").unread, 1, "only one current handover waits");
    assert_eq!(waiting_for(&scene, "chief"), [(cf_proto::MessageKind::Handover, None)]);

    // Resume: incoming session receives ONLY the second handover, never the superseded first one.
    scene.cf4(&["project", "resume"]);
    wait(30, "incoming chief to read current handover", || !scene.out("handover-1.txt").is_empty());
    let first = scene.out("handover-1.txt");
    assert!(first.contains("from other (m-2) to you, scripted (m-3)"), "{first}");
    assert!(!first.contains("from scripted (m-1) to you, other (m-2)"), "{first}");

    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(member_shown(&scene, "chief").unread, 0);
    assert!(scene.out("handover-2.txt").is_empty(), "no duplicate/stale second handover");

    // History records the superseded first handover honestly as replaced.
    let history = scene.cf4(&["history", "--of", "chief"]);
    assert!(history.contains("a later Switch replaced this hand-over before it was read: never brought"), "{history}");
}

/// SW-A7 #7 (offline fixture/host proof): switching onto a harness that fails to spawn reports
/// `SwitchStart::StartFailed { why }` (never false `Off::Ready`, sets `start_error` / `Off::Ended`),
/// and recovering via `MemberStart` or switching onto a healthy harness succeeds cleanly.
#[test]
fn sw_a7_7_failed_start_reports_start_failed_never_ready_and_recovers_via_start_or_switch() {
    let flaky_fail = Arc::new(AtomicBool::new(true));
    let always_fail = Arc::new(AtomicBool::new(true));
    let scene = Scene::make(None, |root| {
        Host::start_all(
            root,
            vec![
                Arc::new(normal_scripted()),
                Arc::new(Other("other", normal_scripted())),
                Arc::new(FlakySpawnHarness { id: "flaky", fail: Arc::clone(&flaky_fail), inner: normal_scripted() }),
                Arc::new(FlakySpawnHarness { id: "broken", fail: Arc::clone(&always_fail), inner: normal_scripted() }),
            ],
            scene_env(root),
        )
    });
    let steps = write_steps(&scene, "chief", &[&format!("cf4 inbox > {}", scene.o("recovered-handover.txt"))]);
    scene.cf4(&["project", "add", "--harness", "scripted", "--model", "m-1", "--", &steps]);
    wait(15, "chief running on scripted", || member_shown(&scene, "chief").running);

    // 1. Switch `--fresh` onto `flaky` while its binary is missing -> `SwitchStart::StartFailed`.
    let failed_json = scene.cf4(&["--json", "team", "switch", "chief", "--harness", "flaky", "--fresh", "--now"]);
    let BoardReply::MemberSwitched { member, start, .. } = parse_reply(&failed_json) else {
        panic!("expected MemberSwitched: {failed_json}");
    };
    assert!(
        matches!(start, Some(SwitchStart::StartFailed { ref why }) if !why.is_empty()),
        "expected StartFailed, got {start:?}"
    );
    assert!(!member.running);
    assert_eq!(member.off, Some(Off::Ended), "failed start must never report Off::Ready: {member:?}");
    assert!(member.held.is_some(), "start_error must surface in held: {member:?}");

    // 2. Recovery Path A: fix the harness and recover via `cf4 team start chief` (`MemberStart`).
    flaky_fail.store(false, Ordering::SeqCst);
    let started = scene.cf4(&["team", "start", "chief"]);
    assert!(started.contains("chief is started"), "{started}");
    let after_start = member_shown(&scene, "chief");
    assert!(after_start.running && after_start.off.is_none() && after_start.held.is_none(), "{after_start:?}");

    // 3. Switch `--fresh` onto permanently `broken` via plain CLI -> honest error + recovery hint.
    let failed_cli = scene.cf4(&["team", "switch", "chief", "--harness", "broken", "--fresh", "--now"]);
    assert!(
        failed_cli.contains("chief is switched to broken")
            && failed_cli.contains("starting the new terminal failed:")
            && failed_cli.contains("cf4 team start chief"),
        "{failed_cli}"
    );
    let broken_view = member_shown(&scene, "chief");
    assert!(
        !broken_view.running && broken_view.off == Some(Off::Ended) && broken_view.held.is_some(),
        "{broken_view:?}"
    );

    // 4. Recovery Path B: switch from `broken` to healthy `other` -> succeeds and delivers handover.
    let recovered = scene.cf4(&["--json", "team", "switch", "chief", "--harness", "other", "--model", "m-2", "--now"]);
    let BoardReply::MemberSwitched { start: rec_start, .. } = parse_reply(&recovered) else {
        panic!("expected MemberSwitched: {recovered}");
    };
    assert_eq!(rec_start, Some(SwitchStart::HandoverQueued));
    wait(30, "chief recovered on healthy other", || {
        !scene.out("recovered-handover.txt").is_empty() && member_shown(&scene, "chief").running
    });
    let healthy = member_shown(&scene, "chief");
    assert_eq!(
        (healthy.harness.as_str(), healthy.model.as_deref(), healthy.off, healthy.held),
        ("other", Some("m-2"), None, None)
    );
}

/// SW-A7 #8 (offline fixture/host proof): scoped access (`SW-A6` / `SW-A4`):
/// - Counsel switch handover NEVER leaks another Counsel's messages/transcripts, withheld drafts,
///   or Chief/Lead tasks.
/// - Lead switch handover NEVER leaks another Lead's private tasks or Chief-user private chat.
#[test]
fn sw_a7_8_scoped_access_counsel_and_lead_handovers_never_leak_private_material() {
    let scene = Scene::bare_new(Door::TypedLine);

    // Chief with private terminal chat and Chief-user board chat.
    let chief_steps = write_steps(
        &scene,
        "chief",
        &["cf4 inbox > /dev/null \
           && printf 'person\\t1001\\tCHIEF_PRIVATE_CHAT_SECRET_42\\n' >> \"$STANDIN_RECORD\" \
           && printf 'agent\\t1002\\tCHIEF_PRIVATE_REPLY_SECRET_43\\n' >> \"$STANDIN_RECORD\""],
    );
    scene.cf4(&["project", "add", "--harness", "scripted", "--model", "m-1", "--", &chief_steps]);
    scene.cf4(&["say", "chief", "CHIEF_USER_BOARD_SECRET_99"]);
    wait(20, "chief turn 1 done", || {
        std::fs::read_to_string(format!("{chief_steps}.turn")).is_ok_and(|t| t.trim() == "1")
            && member_shown(&scene, "chief").status.is_some_and(|s| s.state == ProgramState::Done)
    });

    // Stopped workers so delegated tasks stay open without spawning extra worker terminals.
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    scene.member("w2", "worker", &["cf4 inbox > /dev/null"]);
    scene.cf4(&["team", "stop", "w1"]);
    scene.cf4(&["team", "stop", "w2"]);

    // Chief's own delegated task, by role and tier (only the person names a member): in line
    // while both workers are stopped.
    scene.cf4_as_chief(&["task", "new", "Chief Secret Task", "--brief", "Chief private task.", "--tier", "standard"]);

    // Two Leads, each with their own feature and subtask.
    // A finish reminder may precede the switch. Capture the first inbox only on the replacement.
    let lead_read = format!(
        "if [ \"$STANDIN_HARNESS\" = other ] && [ ! -s {0} ]; then cf4 inbox > {0}; else cf4 inbox > /dev/null; fi",
        scene.o("lead1-handover.txt")
    );
    let lead1_steps = write_steps(&scene, "lead1", &[lead_read.as_str(); 6]);
    scene.cf4(&[
        "team",
        "add",
        "lead1",
        "--role",
        "lead",
        "--harness",
        "scripted",
        "--model",
        "m-1",
        "--",
        &lead1_steps,
    ]);
    let lead2_steps = write_steps(&scene, "lead2", &["cf4 inbox > /dev/null", "cf4 inbox > /dev/null"]);
    scene.cf4(&[
        "team",
        "add",
        "lead2",
        "--role",
        "lead",
        "--harness",
        "scripted",
        "--model",
        "m-1",
        "--",
        &lead2_steps,
    ]);

    scene.cf4_as_chief(&["task", "new", "Lead1 Feature Secret", "--brief", "Lead1 work.", "--role", "lead"]);
    // lead1 holds its feature: the next by role goes to lead2, the first lead free in stable order.
    scene.cf4_as_chief(&["task", "new", "Lead2 Private Feature Secret", "--brief", "Lead2 work.", "--role", "lead"]);
    scene.wait_task("T-2", TaskState::Working);
    scene.wait_task("T-3", TaskState::Working);
    scene.cf4_as_chief(&["say", "lead1", "LEAD1_OWN_MESSAGE"]);
    scene.cf4_as_chief(&["say", "lead2", "LEAD2_PRIVATE_CHIEF_MESSAGE"]);
    wait(20, "lead1 and lead2 to read chief messages", || {
        std::fs::read_to_string(format!("{lead1_steps}.turn")).is_ok_and(|t| t.trim() == "2")
            && std::fs::read_to_string(format!("{lead2_steps}.turn")).is_ok_and(|t| t.trim() == "2")
            && member_shown(&scene, "lead1").status.is_some_and(|s| s.state == ProgramState::Done)
            && member_shown(&scene, "lead2").status.is_some_and(|s| s.state == ProgramState::Done)
    });
    let (ok, _, err) =
        scene.cf4_as_raw("lead1", &["task", "new", "Lead1 Subtask Secret", "--brief", "L1.", "--tier", "standard"]);
    assert!(ok, "lead1 subtask failed: {err}");
    let (ok, _, err) = scene
        .cf4_as_raw("lead2", &["task", "new", "Lead2 Private Subtask Secret", "--brief", "L2.", "--tier", "standard"]);
    assert!(ok, "lead2 subtask failed: {err}");

    // Two Counsels, each with private notes, terminal transcripts, and withheld drafts.
    let c1_steps = write_steps(
        &scene,
        "counsel1",
        &[
            "cf4 inbox > /dev/null && printf 'person\\t1001\\tCOUNSEL1_TERMINAL_NOTE\\n' >> \"$STANDIN_RECORD\"",
            // Turn 2: reads the board's decline notice so no unread board note races the switch.
            "cf4 inbox > /dev/null",
            &format!("cf4 inbox > {}", scene.o("counsel1-handover.txt")),
        ],
    );
    let c2_steps = write_steps(
        &scene,
        "counsel2",
        &["cf4 inbox > /dev/null && printf 'person\\t1001\\tCOUNSEL2_TERMINAL_SECRET\\n' >> \"$STANDIN_RECORD\""],
    );
    scene.cf4(&[
        "team",
        "add",
        "counsel1",
        "--role",
        "counsel",
        "--harness",
        "scripted",
        "--model",
        "m-1",
        "--",
        &c1_steps,
    ]);
    scene.cf4(&[
        "team",
        "add",
        "counsel2",
        "--role",
        "counsel",
        "--harness",
        "scripted",
        "--model",
        "m-1",
        "--",
        &c2_steps,
    ]);
    wait(20, "both counsels running", || {
        member_shown(&scene, "counsel1").running && member_shown(&scene, "counsel2").running
    });

    scene.cf4(&["say", "counsel1", "COUNSEL1_OWN_NOTE"]);
    scene.cf4(&["say", "counsel2", "COUNSEL2_OTHER_PRIVATE_SECRET"]);
    wait(20, "both counsels finish turn 1", || {
        std::fs::read_to_string(format!("{c1_steps}.turn")).is_ok_and(|t| t.trim() == "1")
            && std::fs::read_to_string(format!("{c2_steps}.turn")).is_ok_and(|t| t.trim() == "1")
            && member_shown(&scene, "counsel1").status.is_some_and(|s| s.state == ProgramState::Done)
            && member_shown(&scene, "counsel2").status.is_some_and(|s| s.state == ProgramState::Done)
    });

    // Counsel withheld drafts (pending + declined) must never leak into any handover.
    let (ok, _, err) = scene.cf4_as_raw("counsel1", &["say", "chief", "COUNSEL1_PENDING_DRAFT_SECRET"]);
    assert!(ok, "counsel1 pending draft failed: {err}");
    let (ok, declined_json, err) =
        scene.cf4_as_raw("counsel1", &["--json", "say", "chief", "COUNSEL1_DECLINED_DRAFT_SECRET"]);
    assert!(ok, "counsel1 second draft failed: {err}");
    let BoardReply::Message { message: to_decline, .. } = parse_reply(&declined_json) else {
        panic!("expected Message reply: {declined_json}");
    };
    scene.cf4(&["message", "decline", &to_decline.id, "keep private"]);
    wait(20, "counsel1 reads decline notice", || {
        std::fs::read_to_string(format!("{c1_steps}.turn")).is_ok_and(|t| t.trim() == "2")
            && member_shown(&scene, "counsel1").status.is_some_and(|s| s.state == ProgramState::Done)
    });
    let (ok, _, err) = scene.cf4_as_raw("counsel2", &["say", "chief", "COUNSEL2_DRAFT_SECRET"]);
    assert!(ok, "counsel2 draft failed: {err}");

    // Switch `counsel1` and verify strict Counsel isolation.
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2", "--now"]);
    wait(30, "counsel1 handover", || !scene.out("counsel1-handover.txt").is_empty());
    let c1_handover = scene.out("counsel1-handover.txt");
    assert!(
        c1_handover.contains("You are Counsel @counsel1 now")
            && c1_handover.contains("COUNSEL1_OWN_NOTE")
            && c1_handover.contains("COUNSEL1_TERMINAL_NOTE"),
        "{c1_handover}"
    );
    for forbidden in [
        "COUNSEL2_OTHER_PRIVATE_SECRET",
        "COUNSEL2_TERMINAL_SECRET",
        "COUNSEL2_DRAFT_SECRET",
        "COUNSEL1_PENDING_DRAFT_SECRET",
        "COUNSEL1_DECLINED_DRAFT_SECRET",
        "Chief Secret Task",
        "Lead1 Feature Secret",
        "Lead1 Subtask Secret",
        "Lead2 Private Feature Secret",
        "Lead2 Private Subtask Secret",
        "CHIEF_PRIVATE_CHAT_SECRET_42",
        "CHIEF_PRIVATE_REPLY_SECRET_43",
        "CHIEF_USER_BOARD_SECRET_99",
    ] {
        assert!(!c1_handover.contains(forbidden), "Counsel handover leaked {forbidden:?}:\n{c1_handover}");
    }

    // Switch `lead1` and verify strict Lead isolation.
    scene.cf4(&["team", "switch", "lead1", "--harness", "other", "--model", "m-2", "--now"]);
    wait(30, "lead1 handover", || !scene.out("lead1-handover.txt").is_empty());
    let l1_handover = scene.out("lead1-handover.txt");
    assert!(
        l1_handover.contains("You are lead @lead1 now")
            && l1_handover.contains("Lead1 Feature Secret")
            && l1_handover.contains("Lead1 Subtask Secret")
            && l1_handover.contains("LEAD1_OWN_MESSAGE"),
        "{l1_handover}"
    );
    for forbidden in [
        "Lead2 Private Feature Secret",
        "Lead2 Private Subtask Secret",
        "LEAD2_PRIVATE_CHIEF_MESSAGE",
        "Chief Secret Task",
        "CHIEF_PRIVATE_CHAT_SECRET_42",
        "CHIEF_PRIVATE_REPLY_SECRET_43",
        "CHIEF_USER_BOARD_SECRET_99",
        "COUNSEL1_OWN_NOTE",
        "COUNSEL1_PENDING_DRAFT_SECRET",
        "COUNSEL1_DECLINED_DRAFT_SECRET",
        "COUNSEL2_OTHER_PRIVATE_SECRET",
        "COUNSEL2_DRAFT_SECRET",
    ] {
        assert!(!l1_handover.contains(forbidden), "Lead handover leaked {forbidden:?}:\n{l1_handover}");
    }
}

/// SW-A7 #9 (offline fixture/host proof): no false Ready (`SW-04`).
/// After a handover-queued switch before the replacement terminal spawns (while `waiting_first_start`),
/// `MemberView.off` is `Some(Off::Starting)` (NEVER `Off::Ready`), and CLI `cf4 board` renders
/// `"starting"` (not `"ready"`).
#[test]
fn sw_a7_9_no_false_ready_while_replacement_terminal_spawns_after_handover_queued_switch() {
    let scene = Scene::bare_new(Door::TypedLine);
    let steps =
        write_steps(&scene, "chief", &["cf4 inbox > /dev/null", &format!("cf4 inbox > {}", scene.o("handover.txt"))]);
    scene.cf4(&["project", "add", "--harness", "scripted", "--model", "m-1", "--", &steps]);
    scene.cf4(&["say", "chief", "Check startup readiness."]);
    wait(20, "turn 1 done", || {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|t| t.trim() == "1")
            && member_shown(&scene, "chief").status.is_some_and(|s| s.state == ProgramState::Done)
    });

    // Hold the incoming replacement terminal's spawn mid-launch so we can inspect both wire and CLI
    // views deterministically while `waiting_first_start` is active. Drop guard guarantees the held
    // launch is always released even if an assertion fails.
    struct ReleaseLaunch(PathBuf);
    impl Drop for ReleaseLaunch {
        fn drop(&mut self) {
            let _ = std::fs::remove_file(self.0.join("hold-launch"));
            let _ = std::fs::write(self.0.join("release-launch"), "");
        }
    }
    std::fs::write(scene.root.join("hold-launch"), "").unwrap();
    let release_guard = ReleaseLaunch(scene.root.clone());

    let reply_json = scene.cf4(&["--json", "team", "switch", "chief", "--harness", "other", "--model", "m-2", "--now"]);
    let BoardReply::MemberSwitched { member, start, .. } = parse_reply(&reply_json) else {
        panic!("expected MemberSwitched: {reply_json}");
    };
    assert_eq!(start, Some(SwitchStart::HandoverQueued));
    assert!(!member.running);
    assert_eq!(member.off, Some(Off::Starting), "must report Off::Starting, never Off::Ready: {member:?}");
    assert_ne!(member.off, Some(Off::Ready));

    wait(15, "replacement launch to be held in flight", || scene.root.join("launch-under-way").exists());

    // While the replacement terminal has not finished spawning:
    // 1. Wire `MemberView.off` is `Some(Off::Starting)` (never `Off::Ready`).
    let mid_launch = member_shown(&scene, "chief");
    assert!(!mid_launch.running);
    assert_eq!(mid_launch.off, Some(Off::Starting), "wire view must show Off::Starting: {mid_launch:?}");

    // 2. CLI `cf4 board` renders `"starting"` in the status column (never `"ready"` or `"ended"`).
    let board_cli = scene.cf4(&["board"]);
    let chief_line = board_cli
        .lines()
        .find(|line| line.starts_with("  chief  "))
        .unwrap_or_else(|| panic!("missing chief row in:\n{board_cli}"));
    assert!(chief_line.contains("  other (m-2)  starting  "), "expected starting status on chief row: {chief_line}");
    let lower = chief_line.to_ascii_lowercase();
    assert!(!lower.contains("ready") && !lower.contains("ended"), "{chief_line}");

    // Release the held launch and verify the replacement terminal comes up and reads its handover.
    drop(release_guard);

    wait(30, "replacement chief to finish starting and read handover", || {
        !scene.out("handover.txt").is_empty() && member_shown(&scene, "chief").running
    });
    let live = member_shown(&scene, "chief");
    assert!(live.running && live.off.is_none(), "{live:?}");
}
