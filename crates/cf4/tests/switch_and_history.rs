//! Integration suite: harness/model switching, cut-turn handovers, history, and reopen preservation.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use common::*;

#[test]
#[ignore = "the body of a host that other tests start as a process of its own"]
fn the_host_as_a_process_of_its_own() {
    common::run_host_as_a_process_of_its_own();
}

#[test]
fn a_coordinators_model_changed_in_its_harness_starts_its_terminal_again_on_its_conversation_once_at_rest() {
    let scene = Scene::bare_new(Door::TypedLine);
    let file = scene.root.join("chief.steps");
    // Its first turn takes a while: it is changed in the middle of it.
    std::fs::write(&file, format!("cf4 inbox > /dev/null && touch {} && sleep 3\n", scene.o("busy"))).unwrap();
    let steps = file.to_string_lossy().into_owned();
    let read = |what: &str| std::fs::read_to_string(format!("{steps}.{what}")).unwrap_or_default();
    scene.cf4(&["project", "add", "--harness", "scripted", "--model", "m-1", "--effort", "low", "--", &steps]);
    scene.cf4(&["say", "chief", "Think about it."]);
    wait(20, "the Chief to be in its turn", || scene.out.join("busy").exists());
    scene.cf4(&[
        "team",
        "change",
        "chief",
        "--harness",
        "scripted",
        "--model",
        "m-2",
        "--effort",
        "high",
        "--",
        &steps,
    ]);
    // In its turn, it goes on: the change waits for the turn to end.
    let chief = member_shown(&scene, "chief");
    assert!(chief.restarts_at_rest, "{chief:?}");
    assert_eq!(chief.started_on.as_deref(), Some("scripted (m-1 · low)"));
    assert_eq!(read("starts").lines().count(), 1);
    // Then it is started again on its own conversation, with the new model and effort.
    wait(30, "the Chief to be started again", || read("starts").lines().count() == 2);
    assert_eq!(read("models").lines().collect::<Vec<_>>(), ["m-1 low", "m-2 high"]);
    let conversations: Vec<String> = read("conversations").lines().map(str::to_owned).collect();
    let name = conversations[0].strip_prefix("new ").unwrap();
    assert_eq!(conversations, [format!("new {name}"), format!("taken up {name}")]);
    let chief = member_shown(&scene, "chief");
    assert!(!chief.restarts_at_rest && chief.started_on.is_none() && chief.running, "{chief:?}");
    // Its turn was not cut: it ended before the new terminal began.
    assert_eq!(read("turn").trim(), "1");
}

#[test]
fn counsel_switched_after_its_turn_is_handed_what_is_open_on_a_new_conversation_and_is_switched_back() {
    let scene = Scene::new(Door::TypedLine);
    let steps = counsel_with_steps(
        &scene,
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 2", scene.o("busy")),
            &format!("cf4 inbox > {}", scene.o("handover-1.txt")),
            &format!("cf4 inbox > {}", scene.o("handover-2.txt")),
            &format!("cf4 inbox > {}", scene.o("handover-3.txt")),
            &format!("cf4 inbox > {}", scene.o("after-fresh.txt")),
        ],
    );
    let read = |what: &str| std::fs::read_to_string(format!("{steps}.{what}")).unwrap_or_default();
    scene.cf4(&["say", "counsel1", "Think about it."]);
    wait(20, "counsel1 to be in its turn", || scene.out.join("busy").exists());
    let said = scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2", "--effort", "high"]);
    assert!(said.contains("once its turn ends"), "{said}");
    let counsel1 = member_shown(&scene, "counsel1");
    assert_eq!((counsel1.harness.as_str(), counsel1.switching_to.as_deref()), ("scripted", Some("other (m-2 · high)")));
    // Its turn goes on to its end; then it is on the other harness, a new conversation.
    wait(30, "counsel1 to be switched", || !scene.out("handover-1.txt").is_empty());
    assert_eq!(read("harnesses").lines().collect::<Vec<_>>(), ["scripted", "other"]);
    assert_eq!(read("models").lines().collect::<Vec<_>>(), ["m-1 low", "m-2 high"]);
    let conversations: Vec<String> = read("conversations").lines().map(str::to_owned).collect();
    assert!(
        conversations.len() == 2
            && conversations.iter().all(|one| one.starts_with("new "))
            && conversations[0] != conversations[1],
        "{conversations:?}"
    );
    assert_eq!(read("turn").trim(), "2", "its turn was not cut off");
    let handover = scene.out("handover-1.txt");
    for words in [
        "You are Counsel @counsel1 now. The user switched Counsel @counsel1 from scripted (m-1 · low) to you, other (m-2 · high).",
        "This handover is reference context only",
        "your board history",
        "The user's last message to the earlier Counsel on the board, not answered on the board: \"Think about it.\"",
        "Review the current board state and recent context above.",
        "continue from where the previous session left off.",
    ] {
        assert!(handover.contains(words), "{words:?} in {handover}");
    }
    assert!(!handover.contains("Then tell the Chief"), "{handover}");
    assert!(!handover.contains("cut off"), "{handover}");
    let counsel1 = member_shown(&scene, "counsel1");
    assert_eq!(
        (
            counsel1.harness.as_str(),
            counsel1.model.as_deref(),
            counsel1.effort.as_deref(),
            counsel1.switching_to.as_deref()
        ),
        ("other", Some("m-2"), Some("high"), None)
    );
    // Back, at once: the same, the other way.
    scene.cf4(&["team", "switch", "counsel1", "--harness", "scripted", "--model", "m-1", "--effort", "low", "--now"]);
    wait(30, "counsel1 to be switched back", || !scene.out("handover-2.txt").is_empty());
    assert_eq!(read("harnesses").lines().collect::<Vec<_>>(), ["scripted", "other", "scripted"]);
    assert!(scene.out("handover-2.txt").contains("from other (m-2 · high) to you, scripted (m-1 · low)"));
    // Switched to what it runs on now: a new session on the same runs, handed what is open.
    scene.cf4(&["team", "switch", "counsel1", "--harness", "scripted", "--model", "m-1", "--effort", "low"]);
    wait(30, "counsel1 to begin a new session", || !scene.out("handover-3.txt").is_empty());
    assert!(
        scene
            .out("handover-3.txt")
            .contains("The user started a new session for Counsel @counsel1 on scripted (m-1 · low)."),
        "{}",
        scene.out("handover-3.txt")
    );
    assert_eq!(read("harnesses").lines().collect::<Vec<_>>(), ["scripted", "other", "scripted", "scripted"]);
    // And --fresh: a new session handed nothing. Its terminal is started again at once, idle,
    // and has no turn until it is told something.
    scene.cf4(&["team", "switch", "counsel1", "--harness", "scripted", "--model", "m-1", "--effort", "low", "--fresh"]);
    wait(30, "counsel1 to be started again", || read("starts").lines().count() == 5);
    let conversations: Vec<String> = read("conversations").lines().map(str::to_owned).collect();
    let distinct: std::collections::HashSet<&String> = conversations.iter().collect();
    assert!(
        conversations.len() == 5 && distinct.len() == 5 && conversations.iter().all(|one| one.starts_with("new ")),
        "{conversations:?}"
    );
    std::thread::sleep(Duration::from_millis(1500));
    assert_eq!(read("turn").trim(), "4", "no turn: nothing was brought to it");
    assert!(scene.out("after-fresh.txt").is_empty());
    let counsel1 = member_shown(&scene, "counsel1");
    assert!(counsel1.running && counsel1.unread == 0 && counsel1.switching_to.is_none(), "{counsel1:?}");
    // Told something, it reads it, on its new session.
    scene.cf4(&["say", "counsel1", "Start over."]);
    wait(30, "counsel1 to read the user's message", || scene.out("after-fresh.txt").contains("Start over."));
    assert!(
        !scene.out("after-fresh.txt").contains("You are Counsel @counsel1 now"),
        "{}",
        scene.out("after-fresh.txt")
    );
}

#[test]
fn a_switch_now_cuts_the_turn_off_and_the_message_read_in_it_is_brought_again_after_the_handover() {
    let scene = Scene::new(Door::TypedLine);
    let steps = counsel_with_steps(
        &scene,
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 60", scene.o("busy")),
            &format!("cf4 inbox > {}", scene.o("handover.txt")),
            &format!("cf4 inbox > {}", scene.o("again.txt")),
        ],
    );
    scene.cf4(&["say", "counsel1", "Think about it."]);
    wait(20, "counsel1 to be in its turn", || scene.out.join("busy").exists());
    let said = scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2", "--now"]);
    assert!(said.contains("is switched to other (m-2)"), "{said}");
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    assert!(
        handover.contains("The earlier Counsel was cut off in the middle of a turn (the turn that began 20"),
        "{handover}"
    );
    assert!(handover.contains("check what it left half done. The brief it was working on still needs your attention: m-1 from the user, \"Think about it.\". You are brought it again after this."), "{handover}");
    wait(30, "the message to be brought again", || !scene.out("again.txt").is_empty());
    assert!(scene.out("again.txt").contains("Think about it."), "{}", scene.out("again.txt"));
    let read = |what: &str| std::fs::read_to_string(format!("{steps}.{what}")).unwrap_or_default();
    assert_eq!(read("harnesses").lines().collect::<Vec<_>>(), ["scripted", "other"]);
}

/// A Switch asked for after a turn, and the host ended in the middle of that turn: killed (as
/// a crash ends it) or stopped as the person stops it.
fn a_switch_waiting_for_a_cut_turn_is_done_by_a_host_started_again(crash: bool) {
    let mut scene = Scene::apart();
    let steps = counsel_with_steps(
        &scene,
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 60", scene.o("busy")),
            &format!("cf4 inbox > {}", scene.o("handover.txt")),
            &format!("cf4 inbox > {}", scene.o("again.txt")),
        ],
    );
    scene.cf4(&["say", "counsel1", "Think about it."]);
    wait(20, "counsel1 to be in its turn", || scene.out.join("busy").exists());
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2"]);
    if crash {
        scene.kill_host();
    } else {
        scene.host.stop();
    }
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    // The switch was kept, and done: the terminal it waited for is gone with the host.
    let counsel1 = member_shown(&scene, "counsel1");
    assert_eq!(
        (counsel1.harness.as_str(), counsel1.model.as_deref(), counsel1.switching_to.as_deref()),
        ("other", Some("m-2"), None)
    );
    scene.ensure_stopped_chief();
    // Paused (`QM-A19`, m-2029): the configuration it applied is checked apart from launches.
    // Before Resume no terminal starts and nothing is delivered: only the first launch is there.
    let read = |what: &str| std::fs::read_to_string(format!("{steps}.{what}")).unwrap_or_default();
    assert!(scene.board().project.paused, "the host opened again with its project paused");
    assert!(!member_shown(&scene, "counsel1").running, "counsel1 runs while paused");
    assert_eq!(read("harnesses").lines().collect::<Vec<_>>(), ["scripted"], "a terminal started while paused");
    assert!(scene.out("handover.txt").is_empty() && scene.out("again.txt").is_empty(), "delivered while paused");
    scene.cf4(&["project", "resume"]);
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    // The first message read after Resume is the hand-over, after the team as it stands, told the
    // new conversation once (`BCC-05`).
    assert!(handover.starts_with("Your team as it stands:\n"), "{handover}");
    let first = handover.lines().find(|line| line.starts_with("m-"));
    assert!(first.is_some_and(|line| line.contains(" · hand-over from ")), "{handover}");
    // It is told which turn was cut, and which brief still needs it; and is brought that again.
    for words in [
        "from scripted (m-1 · low) to you, other (m-2)",
        "The earlier Counsel was in the middle of a turn (the turn that began 20",
        "when ConsensFlow's host ended, and that turn was cut off: check what it left half done.",
        "The brief it was working on still needs your attention: m-1 from the user, \"Think about it.\". You are brought it again after this.",
    ] {
        assert!(handover.contains(words), "{words:?} in {handover}");
    }
    wait(30, "the brief to be brought again", || scene.out("again.txt").contains("Think about it."));
    // The brief itself, after the hand-over; and exactly one terminal started after Resume, on
    // the configuration the switch applied.
    let again = scene.out("again.txt");
    assert!(again.lines().next().is_some_and(|line| line.starts_with("m-1 · ")), "{again}");
    assert!(!again.contains(" · hand-over from "), "{again}");
    assert_eq!(read("harnesses").lines().collect::<Vec<_>>(), ["scripted", "other"]);
    assert_eq!(read("models").lines().last().and_then(|line| line.split_whitespace().next()), Some("m-2"));
}

#[test]
fn a_switch_that_waits_for_the_turn_is_done_by_a_host_started_again_after_a_crash() {
    a_switch_waiting_for_a_cut_turn_is_done_by_a_host_started_again(true);
}

#[test]
fn a_switch_that_waits_for_the_turn_is_done_by_a_host_started_again_after_it_was_stopped() {
    a_switch_waiting_for_a_cut_turn_is_done_by_a_host_started_again(false);
}

/// The host ended in the middle of a counsel's turn with no Switch asked; opened again (paused),
/// the counsel is switched once or twice, then resumed.
fn switched_after_the_host_ended_in_its_turn(times: usize) {
    let mut scene = Scene::apart();
    counsel_with_steps(
        &scene,
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 60", scene.o("busy")),
            &format!("cf4 inbox > {}", scene.o("handover.txt")),
            &format!("cf4 inbox > {}", scene.o("again.txt")),
            &format!("cf4 inbox > {}", scene.o("more.txt")),
        ],
    );
    scene.cf4(&["say", "counsel1", "Think about it."]);
    wait(20, "counsel1 to be in its turn", || scene.out.join("busy").exists());
    scene.kill_host();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2"]);
    if times == 2 {
        scene.cf4(&["team", "switch", "counsel1", "--harness", "scripted", "--model", "m-3"]);
    }
    scene.ensure_stopped_chief();
    scene.cf4(&["project", "resume"]);
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    for words in [
        "was in the middle of a turn (the turn that began 20",
        "when ConsensFlow's host ended, and that turn was cut off",
        "The brief it was working on still needs your attention: m-1 from the user, \"Think about it.\".",
    ] {
        assert!(handover.contains(words), "{words:?} in {handover}");
    }
    if times == 2 {
        assert!(handover.contains("to you, scripted (m-3)"), "the current hand-over: {handover}");
    }
    wait(30, "the brief to be brought again", || scene.out("again.txt").contains("Think about it."));
    // Brought once: nothing more waits.
    std::thread::sleep(Duration::from_millis(500));
    assert_eq!(member_shown(&scene, "counsel1").unread, 0);
}

#[test]
fn counsel_closed_in_its_turn_then_switched_while_paused_is_told_of_the_cut_turn_and_its_brief() {
    let scene = Scene::new(Door::TypedLine);
    counsel_with_steps(
        &scene,
        &[
            &format!("cf4 inbox > /dev/null && touch {} && sleep 60", scene.o("busy")),
            &format!("cf4 inbox > {}", scene.o("handover.txt")),
            &format!("cf4 inbox > {}", scene.o("again.txt")),
        ],
    );
    scene.cf4(&["say", "counsel1", "Think about it."]);
    wait(20, "counsel1 to be in its turn", || scene.out.join("busy").exists());
    scene.cf4(&["project", "close"]);
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2"]);
    scene.ensure_stopped_chief();
    scene.cf4(&["project", "resume"]);
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    for words in [
        "was in the middle of a turn (the turn that began 20",
        "when the user stopped or closed it, and that turn was cut off",
        "The brief it was working on still needs your attention: m-1 from the user, \"Think about it.\".",
    ] {
        assert!(handover.contains(words), "{words:?} in {handover}");
    }
    wait(30, "the brief to be brought again", || scene.out("again.txt").contains("Think about it."));
}

#[test]
fn counsel_switched_after_the_host_ended_in_its_turn_is_told_of_the_cut_turn_and_its_brief() {
    switched_after_the_host_ended_in_its_turn(1);
}

#[test]
fn counsel_switched_twice_after_the_host_ended_in_its_turn_is_told_of_the_cut_turn_in_the_current_handover() {
    switched_after_the_host_ended_in_its_turn(2);
}

#[test]
fn switched_twice_while_paused_only_the_last_handover_is_brought_and_the_first_is_kept_in_history() {
    let scene = Scene::new(Door::TypedLine);
    counsel_with_steps(
        &scene,
        &[&format!("cf4 inbox > {}", scene.o("first.txt")), &format!("cf4 inbox > {}", scene.o("second.txt"))],
    );
    scene.cf4(&["project", "close"]);
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2"]);
    scene.cf4(&["team", "switch", "counsel1", "--harness", "scripted", "--model", "m-3"]);
    assert_eq!(member_shown(&scene, "counsel1").unread, 1, "one hand-over waits, the last");
    scene.ensure_stopped_chief();
    scene.cf4(&["project", "resume"]);
    wait(30, "the hand-over to be read", || !scene.out("first.txt").is_empty());
    assert!(scene.out("first.txt").contains("from other (m-2) to you, scripted (m-3)"), "{}", scene.out("first.txt"));
    // Nothing more waits: the first hand-over is not brought.
    let counsel1 = member_shown(&scene, "counsel1");
    assert_eq!(counsel1.unread, 0, "{counsel1:?}");
    assert!(scene.out("second.txt").is_empty());
    let history = scene.cf4(&["history", "--of", "counsel1"]);
    for words in [
        "── counsel1 on other (m-2)",
        "(a later Switch replaced this hand-over before it was read: never brought): You are Counsel @counsel1 now. The user switched Counsel @counsel1 from scripted (m-1 · low) to you, other (m-2).",
    ] {
        assert!(history.contains(words), "{words:?} in {history}");
    }
}

#[test]
fn chief_or_counsel_goes_to_another_harness_by_a_switch_alone_and_a_worker_is_not_switched() {
    let scene = Scene::new(Door::TypedLine);
    // Its turn lasts long enough for what is asked while it runs, on a busy machine too.
    let steps =
        counsel_with_steps(&scene, &[&format!("cf4 inbox > /dev/null && touch {} && sleep 15", scene.o("busy"))]);
    let refused = scene.cf4_fails(&["team", "change", "counsel1", "--harness", "other", "--model", "m-2"]);
    assert!(
        refused.contains("another harness is a Switch") && refused.contains("cf4 team switch counsel1"),
        "{refused}"
    );
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    let refused = scene.cf4_fails(&["team", "switch", "w1", "--harness", "other"]);
    assert!(refused.contains("only the Chief or Counsel is switched"), "{refused}");
    // A change within its harness while a Switch waits for the turn: the later act stands.
    scene.cf4(&["say", "counsel1", "Think about it."]);
    wait(20, "counsel1 to be in its turn", || scene.out.join("busy").exists());
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2"]);
    assert!(member_shown(&scene, "counsel1").switching_to.is_some());
    // A Save that changes nothing it runs on is a no-op.
    scene.cf4(&[
        "team",
        "change",
        "counsel1",
        "--harness",
        "scripted",
        "--model",
        "m-1",
        "--effort",
        "low",
        "--",
        &steps,
    ]);
    assert!(member_shown(&scene, "counsel1").switching_to.is_some());
    scene.cf4(&["team", "change", "counsel1", "--harness", "scripted", "--model", "m-2", "--", &steps]);
    let counsel1 = member_shown(&scene, "counsel1");
    assert!(counsel1.switching_to.is_none() && counsel1.restarts_at_rest, "{counsel1:?}");
    // And the other way: a Switch asked for while a change waits for rest.
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2"]);
    let counsel1 = member_shown(&scene, "counsel1");
    assert!(counsel1.switching_to.is_some() && !counsel1.restarts_at_rest, "{counsel1:?}");
    wait(45, "counsel1 to be switched", || {
        std::fs::read_to_string(format!("{steps}.harnesses")).is_ok_and(|on| on.lines().last() == Some("other"))
    });
}

#[test]
fn the_chief_is_switched_within_its_harness_and_its_old_model_in_its_arguments_does_not_win() {
    let scene = Scene::bare_new(Door::TypedLine);
    let file = scene.root.join("chief.steps");
    std::fs::write(&file, format!("cf4 inbox > /dev/null\ncf4 inbox > {}\n", scene.o("handover.txt"))).unwrap();
    let file = file.to_string_lossy().into_owned();
    // As a Chief was given its model before models were picked from lists: in its arguments.
    scene.cf4(&["project", "add", "--harness", "scripted", "--", &file, "--model", "m-9", "--keep"]);
    scene.cf4(&["say", "chief", "Hello."]);
    wait(20, "the Chief's first turn to end", || {
        std::fs::read_to_string(format!("{file}.turn")).is_ok_and(|turn| turn.trim() == "1")
            && member_shown(&scene, "chief").status.as_ref().is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene.cf4(&["team", "switch", "chief", "--harness", "scripted", "--model", "m-2", "--effort", "high", "--now"]);
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    assert!(handover.contains("You are the Chief now. The user switched this project's Chief from scripted (m-9) to you, scripted (m-2 · high)."), "{handover}");
    let chief = member_shown(&scene, "chief");
    assert_eq!(
        (chief.model.as_deref(), chief.effort.as_deref(), chief.args.clone()),
        (Some("m-2"), Some("high"), vec![file.clone(), "--keep".to_owned()])
    );
    let models = std::fs::read_to_string(format!("{file}.models")).unwrap();
    assert_eq!(models.lines().last(), Some("m-2 high"), "{models}");
}

#[test]
fn history_tells_a_switched_counsels_earlier_conversation_from_its_record_and_the_board() {
    let scene = Scene::new(Door::TypedLine);
    counsel_with_steps(
        &scene,
        &[
            // It says something its record keeps, a password among it: told as it was said.
            "cf4 inbox > /dev/null && printf 'agent\\t1\\tthe password: hunter2hunter2\\n' >> \"$STANDIN_RECORD\"",
            &format!(
                "cf4 inbox > /dev/null && cf4 history > {} && cf4 history --find THINK > {} ; cf4 history --page 9 > {} 2>&1 ; true",
                scene.o("history.txt"),
                scene.o("found.txt"),
                scene.o("no-page.txt")
            ),
        ],
    );
    scene.cf4(&["say", "counsel1", "Think about it."]);
    let steps = scene.root.join("counsel1.steps").to_string_lossy().into_owned();
    wait(20, "counsel1's first turn to end", || {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|turn| turn.trim() == "1")
            && member_shown(&scene, "counsel1")
                .status
                .as_ref()
                .is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2", "--now"]);
    wait(30, "counsel1 to read its history", || {
        !scene.out("history.txt").is_empty() && !scene.out("no-page.txt").is_empty()
    });
    let history = scene.out("history.txt");
    for words in [
        "The history of counsel1, page 1 of 1: the most recent.",
        "── counsel1 on scripted (m-1 · low), ",
        "On the board, m-1 from the user: Think about it.",
        "counsel1: turn 1",
        "counsel1: the password: hunter2hunter2",
    ] {
        assert!(history.contains(words), "{words:?} in {history}");
    }
    // The board's pointer, typed into its prompt, is not told as the person's words.
    assert!(!history.contains(cf_engine::text::POINTER) && !history.contains("[masked]"), "{history}");
    let said = history.find("On the board, m-1").unwrap();
    assert!(said < history.find("counsel1: turn 1").unwrap(), "in order of time: {history}");
    assert!(
        scene.out("found.txt").contains("Think about it.") && !scene.out("found.txt").contains("counsel1: turn 1"),
        "{}",
        scene.out("found.txt")
    );
    assert!(scene.out("no-page.txt").contains("counsel1's history has 1 page"), "{}", scene.out("no-page.txt"));
    // The person reads it by name, with what counsel1 said in its conversation since (its
    // current one is told too); a member that takes tasks has none.
    let person = scene.cf4(&["history", "--of", "counsel1"]);
    assert!(person.starts_with(history.as_str()), "{person}");
    assert!(history.contains("── counsel1 on other (m-2), now, since "), "{history}");
    scene.member("w1", "worker", &["cf4 inbox > /dev/null"]);
    // Worker history is readable by the person (`A2-16`, `#9`).
    let worker_hist = scene.cf4(&["history", "--of", "w1"]);
    assert!(worker_hist.contains("w1"), "{worker_hist}");
    assert!(scene.cf4_fails(&["history"]).contains("say whose history"));
    // Counsel switched before its harness named any conversation (added while project is paused): its heading says why.
    scene.cf4(&["project", "close"]);
    scene.cf4(&["team", "add", "counsel2", "--role", "counsel", "--harness", "scripted", "--model", "m-1"]);
    scene.cf4(&["team", "switch", "counsel2", "--harness", "other", "--model", "m-2"]);
    let none = scene.cf4(&["history", "--of", "counsel2"]);
    assert!(
        none.contains(
            "(nothing of what was said in it is told: its harness had not named it: no record of it can be looked for)"
        ),
        "{none}"
    );
}

/// The owner, 2026-12-03: what he typed into a coordinator's terminal and what it replied are
/// kept on the board, so that the next one recovers a decision when the harness's own record is
/// gone. A decision typed only into counsel1's terminal, with a key in it, is answered; the record
/// is then rewritten shorter by its harness, and removed; counsel1 is switched, and the host
/// stopped and opened again. The new counsel and the person both read the decision as it was said,
/// and the history says the record is gone.
#[test]
fn a_decision_typed_to_counsel_is_told_after_a_switch_and_a_restart_with_its_record_gone() {
    let mut scene = Scene::apart();
    let steps = counsel_with_steps(
        &scene,
        &[
            // The person typed it into the terminal; its harness's record keeps it, and the reply.
            "cf4 inbox > /dev/null && printf 'person\\t1\\tWe decided: call it quill. The key is sk-live-abcdefghijklmnop1234.\\n' >> \"$STANDIN_RECORD\" && printf 'agent\\t2\\tAgreed: quill.\\n' >> \"$STANDIN_RECORD\"",
            // The stand-in writes just "turn 2" to the new record after this step.
            "cf4 inbox > /dev/null && rm \"$STANDIN_RECORD\"",
            &format!("cf4 inbox > {} && cf4 history > {}", scene.o("handover.txt"), scene.o("history.txt")),
        ],
    );
    // The stand-in numbers a turn before it starts. Wait for the board's automatic copy of
    // the final line instead: asking for history here would itself copy the record.
    let store = store_of(&scene);
    let counsel = store.member_by_name(store.projects().unwrap()[0].id, "counsel1").unwrap().unwrap();
    let copied = |turn: &str| {
        store.said_of(counsel.id).unwrap().iter().any(|c| c.lines.iter().any(|line| line.text == turn))
            && member_shown(&scene, "counsel1").status.is_some_and(|s| s.state == cf_proto::ProgramState::Done)
    };
    scene.cf4(&["say", "counsel1", "Think about it."]);
    wait(20, "counsel1's first turn to be copied", || copied("turn 1"));
    scene.cf4(&["say", "counsel1", "Go on."]);
    wait(20, "counsel1's shorter record to be copied", || copied("turn 2"));
    let (_, name) = store.conversation_of(counsel.id, None).unwrap().unwrap();
    drop(store);
    let record = scene.root.join("home/records").join(format!("{name}.txt"));
    assert!(!std::fs::read_to_string(&record).unwrap().contains("quill"));
    // Keep the new counsel's hand-over pending. On a running project, turn 3 could start
    // before the host stops and the stand-in would resume at a nonexistent fourth step.
    scene.cf4(&["project", "close"]);
    std::fs::remove_dir_all(scene.root.join("home/records")).unwrap();
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2", "--now"]);
    scene.host.stop();
    assert_eq!(waiting_for(&scene, "counsel1"), [(cf_proto::MessageKind::Handover, None)]);
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    scene.ensure_stopped_chief();
    assert_eq!(std::fs::read_to_string(format!("{steps}.turn")).unwrap().trim(), "2");
    scene.cf4(&["project", "resume"]);
    wait(30, "the new counsel to read its history", || {
        !scene.out("history.txt").is_empty()
            && member_shown(&scene, "counsel1").status.is_some_and(|s| s.state == cf_proto::ProgramState::Done)
    });
    let handover = scene.out("handover.txt");
    assert!(handover.contains("from scripted (m-1 · low) to you, other (m-2)."), "{handover}");
    assert_eq!(std::fs::read_to_string(format!("{steps}.harnesses")).unwrap().lines().last(), Some("other"));
    assert!(!record.exists());
    let read = scene.out("history.txt");
    let person = scene.cf4(&["history", "--of", "counsel1"]);
    for history in [&read, &person] {
        for words in [
            "The person: We decided: call it quill. The key is sk-live-abcdefghijklmnop1234.",
            "counsel1: Agreed: quill.",
            "counsel1: turn 1",
            "its record was not found",
        ] {
            assert!(history.contains(words), "{words:?} in {history}");
        }
    }
    let decided = read.find("We decided").unwrap();
    assert!(decided < read.find("Agreed: quill.").unwrap(), "in the order it was said: {read}");
}

#[test]
fn a_handover_read_in_a_turn_cut_by_host_stop_is_brought_again_once_after_restart() {
    let mut scene = Scene::apart();
    let steps = counsel_with_steps(
        &scene,
        &[
            "cf4 inbox > /dev/null && printf 'agent\\t1\\tCall it quill.\\n' >> \"$STANDIN_RECORD\"",
            // Wait for Working before reading, then hold the turn open until the host stops.
            &format!("read go && cf4 --json inbox > {} && touch {} && read hold", scene.o("first"), scene.o("read")),
            &format!("cf4 --json inbox > {} && cf4 history > {}", scene.o("again"), scene.o("history")),
        ],
    );
    let store = store_of(&scene);
    let counsel = store.member_by_name(store.projects().unwrap()[0].id, "counsel1").unwrap().unwrap();
    // The pane can show Done before the watcher processes the turn. Its final line is
    // copied after the watcher clears the marker, even if we missed the marker appearing.
    let done = |scene: &Scene, store: &cf_ledger::Ledger, line: &str| {
        member_shown(scene, "counsel1").status.is_some_and(|s| s.state == cf_proto::ProgramState::Done)
            && store.said_of(counsel.id).unwrap().iter().any(|c| c.lines.iter().any(|l| l.text == line))
            && store.turn_under_way(counsel.id).unwrap().is_none()
    };
    scene.cf4(&["say", "counsel1", "Name it."]);
    wait(20, "the first counsel's turn to end", || done(&scene, &store, "turn 1"));
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2"]);
    wait(30, "the new counsel to start its hand-over turn", || {
        let shown = member_shown(&scene, "counsel1");
        shown.harness == "other"
            && shown.status.is_some_and(|s| s.state == cf_proto::ProgramState::Working)
            && matches!(store.turn_under_way(counsel.id).unwrap(), Some((_, None, 0)))
    });
    drop(store);
    type_into(&scene, "counsel1", b"go\r");
    wait(20, "the new counsel to finish reading", || scene.out.join("read").exists());
    let handover_id = |json: String| {
        let BoardReply::Inbox { messages, more: 0, .. } = serde_json::from_str(&json).unwrap() else {
            panic!("expected just the hand-over: {json}");
        };
        assert_eq!(messages.len(), 1, "{json}");
        assert_eq!(messages[0].kind, cf_proto::MessageKind::Handover);
        messages[0].id.clone()
    };
    let first = handover_id(scene.out("first"));
    scene.host.stop();
    let store = store_of(&scene);
    let (_, read, cut_by) = store.turn_under_way(counsel.id).unwrap().unwrap();
    assert_eq!(cut_by, 0, "cut by the host");
    assert_eq!(first, format!("m-{}", read.unwrap()));
    assert!(store.unread_for_member(counsel.id).unwrap().is_empty());
    drop(store);

    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    scene.ensure_stopped_chief();
    scene.cf4(&["project", "resume"]);
    let store = store_of(&scene);
    wait(30, "the resumed counsel to read its history and finish", || {
        !scene.out("history").is_empty() && done(&scene, &store, "turn 3")
    });
    assert_eq!(handover_id(scene.out("again")), first);
    let history = scene.out("history");
    assert!(history.contains("counsel1: Call it quill."), "{history}");
    assert_eq!(std::fs::read_to_string(format!("{steps}.turn")).unwrap().trim(), "3");
    assert!(store.unread_for_member(counsel.id).unwrap().is_empty());
    assert_eq!(store.turn_under_way(counsel.id).unwrap(), None);
}

/// Counsel's tool calls and reasoning are kept with what was said: its history tells its
/// reasoning where its harness wrote it, says once where it did not, and tells its tool calls
/// when they are asked for, after its record is gone.
#[test]
fn counsel_tool_calls_and_reasoning_are_kept_and_its_tool_calls_told_when_asked_for() {
    let scene = Scene::new(Door::TypedLine);
    let lines = [
        "person\t1\tName the package.",
        "reasoning\t2\t",
        "reasoning\t3\tA short word is best.",
        "tool\t4\twrite path: name.txt; content: GH_TOKEN=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8",
        "reasoning\t5\t",
        "agent\t6\tquill",
    ];
    let step = format!("cf4 inbox > /dev/null && printf '{}\\n' >> \"$STANDIN_RECORD\"", lines.join("\\n"));
    let steps = counsel_with_steps(&scene, &[&step]);
    scene.cf4(&["say", "counsel1", "Name it."]);
    wait(20, "counsel1's turn to end", || {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|turn| turn.trim() == "1")
            && member_shown(&scene, "counsel1")
                .status
                .as_ref()
                .is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    // Copied, then read from the board's copy alone.
    scene.cf4(&["history", "--of", "counsel1"]);
    std::fs::remove_dir_all(scene.root.join("home/records")).unwrap();
    let told = scene.cf4(&["history", "--of", "counsel1"]);
    for words in [
        "(1 tool call of its is not told here: the history with tools included tells it)",
        "(its reasoning is not told where its harness kept it unreadable)",
        "The person: Name the package.",
        "counsel1's reasoning: A short word is best.",
        "counsel1: quill",
    ] {
        assert!(told.contains(words), "{words:?} in {told}");
    }
    assert!(!told.contains("tool call: write"), "{told}");
    let all = scene.cf4(&["history", "--of", "counsel1", "--tools"]);
    assert!(
        all.contains(
            "counsel1's tool call: write path: name.txt; content: GH_TOKEN=ghp_A1b2C3d4E5f6G7h8I9j0K1l2M3n4O5p6Q7r8"
        ),
        "{all}"
    );
    assert!(!all.contains("tool calls of its are not told") && !all.contains("[masked]"), "{all}");
    let (thought, call, said) = (
        all.find("A short word").unwrap(),
        all.find("tool call: write").unwrap(),
        all.find("counsel1: quill").unwrap(),
    );
    assert!(thought < call && call < said, "in the order it was said: {all}");
}

/// A turn cut off by a Switch now never ends: what was said in it is copied at the Switch.
#[test]
fn what_was_said_in_a_turn_a_switch_cut_off_is_kept() {
    let scene = Scene::new(Door::TypedLine);
    let steps = counsel_with_steps(
        &scene,
        &[&format!(
            "cf4 inbox > /dev/null && printf 'person\\t1\\tDecided: ship on Friday.\\n' >> \"$STANDIN_RECORD\" && printf 'agent\\t2\\tFriday it is.\\n' >> \"$STANDIN_RECORD\" && touch {} && sleep 60",
            scene.o("busy")
        )],
    );
    scene.cf4(&["say", "counsel1", "Think about it."]);
    wait(20, "counsel1 to be in its turn", || scene.out.join("busy").exists());
    scene.cf4(&["team", "switch", "counsel1", "--harness", "other", "--model", "m-2", "--now"]);
    let read = |what: &str| std::fs::read_to_string(format!("{steps}.{what}")).unwrap_or_default();
    wait(30, "the new counsel to start", || read("harnesses").lines().last() == Some("other"));
    std::fs::remove_dir_all(scene.root.join("home/records")).unwrap();
    let history = scene.cf4(&["history", "--of", "counsel1"]);
    for words in ["The person: Decided: ship on Friday.", "counsel1: Friday it is.", "its last turn was cut off"] {
        assert!(history.contains(words), "{words:?} in {history}");
    }
}

/// What Counsel said while no host ran (its record written on with the host gone) is copied as
/// the host opens, before anyone reads a history.
#[test]
fn what_was_said_while_no_host_ran_is_copied_as_the_host_opens() {
    let mut scene = Scene::apart();
    let steps = counsel_with_steps(&scene, &["cf4 inbox > /dev/null"]);
    scene.cf4(&["say", "counsel1", "Hello."]);
    wait(20, "counsel1's turn to end", || {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|turn| turn.trim() == "1")
            && member_shown(&scene, "counsel1")
                .status
                .as_ref()
                .is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene.host.stop();
    let records = scene.root.join("home/records");
    let record = std::fs::read_dir(&records).unwrap().next().unwrap().unwrap().path();
    let mut text = std::fs::read_to_string(&record).unwrap();
    text.push_str("person\t5\tDecided while you were away: keep the name.\nagent\t6\tKept.\n");
    std::fs::write(&record, text).unwrap();
    scene.open_again(&Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::Nothing });
    // The copy as the host opens is under way at once; it is given a moment.
    std::thread::sleep(Duration::from_secs(2));
    std::fs::remove_dir_all(&records).unwrap();
    let history = scene.cf4(&["history", "--of", "counsel1"]);
    for words in ["The person: Decided while you were away: keep the name.", "counsel1: Kept."] {
        assert!(history.contains(words), "{words:?} in {history}");
    }
}

/// Counsel whose step writes into its record the model the person picked in its terminal (its
/// harness's own /model) as the turn ends; then it is stopped and started again: a reopen.
fn counsel_reopened_after_its_own_model(
    picked: &str,
    before_the_reopen: impl FnOnce(&Scene, &str),
) -> (MemberViewOf, String) {
    counsel_on_reopened_after_its_own_model(&["--effort", "low"], picked, before_the_reopen)
}

fn counsel_on_reopened_after_its_own_model(
    effort: &[&str],
    picked: &str,
    before_the_reopen: impl FnOnce(&Scene, &str),
) -> (MemberViewOf, String) {
    counsel_added_and_reopened(&["--model", "m-1"], effort, &[], picked, before_the_reopen)
}

fn counsel_added_and_reopened(
    model: &[&str],
    effort: &[&str],
    own_args: &[&str],
    picked: &str,
    before_the_reopen: impl FnOnce(&Scene, &str),
) -> (MemberViewOf, String) {
    let scene = Scene::new(Door::TypedLine);
    let file = scene.root.join("counsel1.steps");
    std::fs::write(
        &file,
        format!("cf4 inbox > /dev/null && printf 'model\\t%s\\t{picked}\\n' \"$(perl -MTime::HiRes=time -e 'printf \"%d\", time*1000')\" >> \"$STANDIN_RECORD\"\n"),
    )
    .unwrap();
    let steps = file.to_string_lossy().into_owned();
    let mut add = vec!["team", "add", "counsel1", "--role", "counsel", "--harness", "scripted"];
    add.extend(model);
    add.extend(effort);
    add.extend(["--", &steps]);
    add.extend(own_args);
    scene.cf4(&add);

    scene.cf4(&["say", "counsel1", "Hello."]);
    wait(20, "counsel1's turn to end", || {
        std::fs::read_to_string(format!("{steps}.turn")).is_ok_and(|turn| turn.trim() == "1")
            && member_shown(&scene, "counsel1")
                .status
                .as_ref()
                .is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    before_the_reopen(&scene, &steps);
    scene.cf4(&["team", "stop", "counsel1"]);
    // The stand-in writes what it was started on just after it says it started: both are waited for.
    let started = std::fs::read_to_string(format!("{steps}.conversations")).unwrap_or_default().lines().count();
    scene.cf4(&["team", "start", "counsel1"]);
    wait(20, "counsel1 to be started again", || {
        std::fs::read_to_string(format!("{steps}.conversations")).is_ok_and(|on| on.lines().count() > started)
            && std::fs::read_to_string(format!("{steps}.models")).is_ok_and(|on| on.lines().count() > started)
    });
    let models = std::fs::read_to_string(format!("{steps}.models")).unwrap();
    let conversations = std::fs::read_to_string(format!("{steps}.conversations")).unwrap();
    assert!(conversations.lines().last().is_some_and(|last| last.starts_with("taken up ")), "{conversations}");
    let counsel1 = member_shown(&scene, "counsel1");
    (
        MemberViewOf { model: counsel1.model, effort: counsel1.effort, note: counsel1.note },
        models.lines().last().unwrap_or_default().to_owned(),
    )
}

struct MemberViewOf {
    model: Option<String>,
    effort: Option<String>,
    note: Option<String>,
}

#[test]
fn a_reopened_counsel_keeps_the_model_the_person_picked_in_its_terminal() {
    let (counsel1, launched) = counsel_reopened_after_its_own_model("m-2 high", |_, _| {});
    assert_eq!(
        (counsel1.model.as_deref(), counsel1.effort.as_deref(), launched.as_str()),
        (Some("m-2"), Some("high"), "m-2 high")
    );
    assert!(
        counsel1.note.as_deref().is_some_and(|note| note.contains("Kept model picked via /model:")),
        "{:?}",
        counsel1.note
    );
}

#[test]
fn a_model_changed_on_the_board_after_the_persons_own_wins_at_the_reopen() {
    let (counsel1, launched) = counsel_reopened_after_its_own_model("m-2 high", |scene, steps| {
        scene.cf4(&["team", "change", "counsel1", "--harness", "scripted", "--model", "m-3", "--", steps]);
        wait(20, "the change to be taken at rest", || {
            std::fs::read_to_string(format!("{steps}.starts")).is_ok_and(|starts| starts.lines().count() == 2)
        });
    });
    assert_eq!((counsel1.model.as_deref(), launched.as_str()), (Some("m-3"), "m-3 "));
}

#[test]
fn counsel_on_its_harnesss_own_effort_stays_on_it_at_the_reopen_though_the_record_names_one() {
    // Launched with no effort, the harness's own; its record names the effort it ran at.
    let (counsel1, launched) = counsel_on_reopened_after_its_own_model(&[], "m-1 medium", |_, _| {});
    assert_eq!((counsel1.model.as_deref(), counsel1.effort.as_deref(), launched.as_str()), (Some("m-1"), None, "m-1 "));
    assert_eq!(counsel1.note, None);
}

#[test]
fn an_effort_the_person_picked_in_its_terminal_is_kept_at_the_reopen_where_the_launch_passed_one() {
    let (counsel1, launched) = counsel_reopened_after_its_own_model("m-1 high", |_, _| {});
    assert_eq!(
        (counsel1.model.as_deref(), counsel1.effort.as_deref(), launched.as_str()),
        (Some("m-1"), Some("high"), "m-1 high")
    );
}

#[test]
fn a_model_from_old_arguments_is_not_taken_for_the_persons_own_at_the_reopen() {
    // An alias the list does not hold, which the harness's record spells otherwise.
    let (counsel1, launched) = counsel_added_and_reopened(&[], &[], &["--model", "alias"], "m-1", |_, _| {});
    assert_eq!((counsel1.model.as_deref(), launched.as_str()), (Some("alias"), "alias "));
    assert_eq!(counsel1.note, None);
}

#[test]
fn a_model_the_harness_moved_to_by_itself_is_not_kept_at_the_reopen() {
    let (counsel1, launched) = counsel_reopened_after_its_own_model("m-2 high fallback", |_, _| {});
    assert_eq!(
        (counsel1.model.as_deref(), counsel1.effort.as_deref(), launched.as_str()),
        (Some("m-1"), Some("low"), "m-1 low")
    );
}

#[test]
fn the_chief_handover_includes_open_work_and_unanswered_questions() {
    let scene = Scene::bare_new(Door::TypedLine);
    scene.start_chief(&["cf4 inbox > /dev/null", &format!("cf4 inbox > {}", scene.o("handover.txt"))]);
    scene.member("w1", "worker", &["cf4 inbox > /dev/null && cf4 ask 'Which single word?'"]);
    scene.cf4_as_chief(&["task", "new", "Say hi", "--brief", "Write hi into hello.txt.", "--tier", "standard"]);
    scene.wait_task("T-1", TaskState::Waiting);
    wait(20, "Chief to have read the question", || {
        let chief = member_shown(&scene, "chief");
        chief.unread == 0 && chief.at_rest
    });
    scene.cf4(&["team", "switch", "chief", "--harness", "other", "--model", "m-2"]);
    wait(30, "the hand-over to be read", || !scene.out("handover.txt").is_empty());
    let handover = scene.out("handover.txt");
    for words in [
        "What is open on the board now:",
        "- @w1 asks on T-1: \"Which single word?\" (question m-",
        "- T-1 \"Say hi\" is with @w1, waiting for an answer",
    ] {
        assert!(handover.contains(words), "{words:?} in {handover}");
    }
}

/// Codex names its own session, and its agent's calls carry the name: one begun anew in its
/// terminal (`/new`, a new thread) is heard with the next call. The conversation it left is kept
/// for its history, as one a Switch ends is.
#[test]
fn a_conversation_the_agent_left_for_a_new_one_is_kept_for_its_history() {
    let harness = Scripted { door: Door::Command, start: Start::Normal, briefed: true, says: Says::Nothing };
    let scene = Scene::on_chief(
        |root| Host::apart(root, &harness),
        &["cf4 inbox > /dev/null && STANDIN_SESSION=sess-2 cf4 board > /dev/null"],
    );
    scene.cf4(&["say", "chief", "Hello."]);
    let named = |name: &str| {
        store_of(&scene).conversation_of(1, None).unwrap() == Some(("scripted".to_owned(), name.to_owned()))
    };
    wait(10, "the Chief's new conversation heard", || named("sess-2"));
    let earlier = store_of(&scene).earlier_conversations(1).unwrap();
    assert_eq!(earlier.iter().map(|one| one.name.as_deref()).collect::<Vec<_>>(), [Some("sess-1")], "{earlier:?}");
    assert!(!earlier[0].cut);
    let history = scene.cf4(&["history", "--of", "chief"]);
    let (left, now) = history.split_once("── the Chief on scripted, now").unwrap_or_else(|| panic!("{history}"));
    // What was written to it before it was left is told with the conversation it left.
    assert!(left.contains("── the Chief on scripted, ") && left.contains("Hello."), "{history}");
    assert!(!now.contains("Hello."), "{history}");
}

/// Regression test for continued (`--after`) worker tasks sharing one harness session:
/// both CLI (`cf4 history --of w1`) and desktop/structured History (`cf4 --json history --of w1`)
/// must display each task's reply ONCE under its own task heading, never duplicated under both.
#[test]
fn worker_history_for_continued_tasks_places_each_reply_once_in_cli_and_desktop_views() {
    let harness = Scripted { door: Door::TypedLine, start: Start::Normal, briefed: true, says: Says::FromRecord };
    let scene = Scene::on(|root| Host::apart(root, &harness));
    scene.member(
        "w1",
        "worker",
        &[
            "cf4 inbox > /dev/null && printf 'alpha-only-in-first-task\\n' > \"$SAY\" && cf4 task finish 'finished first'",
            "cf4 inbox > /dev/null && printf 'beta-only-in-second-task\\n' > \"$SAY\" && cf4 task finish 'finished second'",
        ],
    );

    // Run T-1, wait for its turn to end, and accept it (archives its session into earlier_conversations).
    scene.cf4(&["task", "new", "First", "--brief", "Do the first step.", "--to", "w1"]);
    scene.wait_task("T-1", TaskState::Done);
    wait(20, "w1 to finish T-1 turn", || {
        member_shown(&scene, "w1").status.as_ref().is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene.accept("T-1");

    // Run T-2 continuing T-1's harness session via `--after T-1`, then accept it too.
    scene.cf4(&["task", "new", "Second", "--brief", "Continue with the second step.", "--after", "T-1"]);
    scene.wait_task("T-2", TaskState::Done);
    wait(20, "w1 to finish T-2 turn", || {
        member_shown(&scene, "w1").status.as_ref().is_some_and(|s| s.state != cf_proto::ProgramState::Working)
    });
    scene.accept("T-2");

    // Verify both archived tasks actually share the SAME harness conversation name.
    let w1_id = store_of(&scene).member_by_name(1, "w1").unwrap().unwrap().id;
    let earlier = store_of(&scene).earlier_conversations(w1_id).unwrap();
    assert_eq!(earlier.len(), 2, "expected 2 archived task conversations: {earlier:?}");
    assert!(earlier[0].name.is_some() && earlier[0].name == earlier[1].name, "expected shared session: {earlier:?}");

    // 1. CLI History (`cf4 history --of w1`)
    let cli_history = scene.cf4(&["history", "--of", "w1"]);
    let (t1_part, t2_part) = cli_history
        .split_once("── w1 (T-2)")
        .unwrap_or_else(|| panic!("expected T-2 heading in CLI history:\n{cli_history}"));
    assert!(t1_part.contains("── w1 (T-1)"), "expected T-1 heading:\n{cli_history}");
    assert_eq!(t1_part.matches("alpha-only-in-first-task").count(), 1, "{cli_history}");
    assert_eq!(t1_part.matches("beta-only-in-second-task").count(), 0, "T-2 reply leaked into T-1:\n{cli_history}");
    assert_eq!(t2_part.matches("beta-only-in-second-task").count(), 1, "{cli_history}");
    assert_eq!(t2_part.matches("alpha-only-in-first-task").count(), 0, "T-1 reply leaked into T-2:\n{cli_history}");

    // 2. Desktop / structured History (`cf4 --json history --of w1` -> `BoardReply::History.items`)
    let json_raw = scene.cf4(&["--json", "history", "--of", "w1"]);
    let reply: BoardReply = serde_json::from_str(&json_raw).unwrap_or_else(|e| panic!("bad json {e}: {json_raw}"));
    let BoardReply::History { items, .. } = reply else {
        panic!("expected BoardReply::History, got {reply:?}");
    };
    let unique_ids: std::collections::HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    assert_eq!(unique_ids.len(), items.len(), "duplicate item ids in structured history: {items:#?}");
    let alpha_items: Vec<_> = items.iter().filter(|i| i.text.contains("alpha-only-in-first-task")).collect();
    let beta_items: Vec<_> = items.iter().filter(|i| i.text.contains("beta-only-in-second-task")).collect();
    assert_eq!(alpha_items.len(), 1, "T-1 reply duplicated in desktop items: {items:#?}");
    assert_eq!(beta_items.len(), 1, "T-2 reply duplicated in desktop items: {items:#?}");
    assert_eq!(alpha_items[0].meta.as_ref().and_then(|m| m.task_id.as_deref()), Some("T-1"));
    assert_eq!(beta_items[0].meta.as_ref().and_then(|m| m.task_id.as_deref()), Some("T-2"));
}
