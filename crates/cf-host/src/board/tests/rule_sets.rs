//! The person's rule sets over the board's calls: listed, saved and deleted as the window and `cf4` are
//! answered, whole in one line of the wire, and with no thread, terminal or count of failed starts
//! changed by any of them.

use super::global_rules::{brief_now, live, notes_to, seat, set_rules, thread_rules, BriefSeen};
use super::recovery::message_in;
use super::*;

use cf_proto::{GlobalRules, MessageKind, RoleRules, RuleSetView};

fn rules(all: &str) -> GlobalRules {
    GlobalRules { all: all.to_owned(), ..GlobalRules::default() }
}

fn new_set(name: &str, rules: GlobalRules) -> BoardCall {
    BoardCall::RuleSetSave { id: None, expected_revision: None, name: name.to_owned(), rules }
}

fn deletion(set: &RuleSetView) -> BoardCall {
    BoardCall::RuleSetDelete { id: set.id.clone(), expected_revision: set.revision.clone().unwrap() }
}

fn asked(rt: &Arc<BoardRuntime>, op: Option<&str>, call: BoardCall) -> BoardReply {
    rt.handle(None, None, None, op, call).unwrap()
}

fn listed(rt: &Arc<BoardRuntime>) -> Vec<RuleSetView> {
    match asked(rt, None, BoardCall::RuleSetsList) {
        BoardReply::RuleSets { sets, block_max_bytes, built_in } => {
            assert_eq!((block_max_bytes, built_in), (2_500, Some(text::built_in_role_prompts())));
            sets
        }
        other => panic!("expected RuleSets, got {other:?}"),
    }
}

fn saved(rt: &Arc<BoardRuntime>, call: BoardCall) -> RuleSetView {
    match asked(rt, None, call) {
        BoardReply::RuleSetSaved { set, sets, block_max_bytes, built_in } => {
            assert!(sets.contains(&set));
            assert_eq!((block_max_bytes, built_in), (2_500, Some(text::built_in_role_prompts())));
            set
        }
        other => panic!("expected RuleSetSaved, got {other:?}"),
    }
}

/// Each change is answered with every set as it left them, and sent again by its `op_id` it is answered
/// as it was and done once.
#[tokio::test]
async fn rule_sets_are_listed_saved_and_deleted_and_each_change_is_done_once() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let offered = text::built_in_rule_sets();
    assert_eq!(listed(&rt), offered);

    let make = new_set("House", rules("Be brief."));
    let first = asked(&rt, Some("op-make"), make.clone());
    assert_eq!(asked(&rt, Some("op-make"), make), first);
    let BoardReply::RuleSetSaved { set: house, sets, .. } = first else { panic!("expected RuleSetSaved") };
    assert_eq!(sets, [offered.clone(), vec![house.clone()]].concat());
    assert_eq!(listed(&rt), sets);

    let rename = BoardCall::RuleSetSave {
        id: Some(house.id.clone()),
        expected_revision: house.revision.clone(),
        name: "Home".to_owned(),
        rules: rules("Be brief."),
    };
    let home = saved(&rt, rename.clone());
    assert_eq!((&home.id, home.name.as_str(), &home.rules), (&house.id, "Home", &house.rules));
    for stale in [rename, deletion(&house)] {
        let refused = rt.handle(None, None, None, None, stale).unwrap_err().to_string();
        assert!(refused.contains("was changed since you opened it"), "{refused}");
    }

    let delete = deletion(&home);
    let first = asked(&rt, Some("op-delete"), delete.clone());
    assert_eq!(asked(&rt, Some("op-delete"), delete), first);
    let BoardReply::RuleSetDeleted { id, sets, .. } = first else { panic!("expected RuleSetDeleted") };
    assert_eq!((id, &sets), (home.id, &offered));
    assert_eq!(listed(&rt), offered);
}

/// As many sets as there may be, each as full as it may be, still go in one line of the wire.
#[tokio::test]
async fn every_rule_set_there_may_be_fits_in_one_line_of_the_wire() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let block = "Prefer small, reviewed changes — say \"why\", keep the café’s naïve résumé “as is”.\n".repeat(40);
    let end = (0..=cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES).rev().find(|&at| block.is_char_boundary(at)).unwrap();
    let block = cf_proto::check_rules_block(&block[..end]).unwrap();
    let roles = MemberRole::ALL.into_iter().filter(|role| role.is_selectable());
    let full = GlobalRules {
        all: block.clone(),
        roles: roles.map(|role| RoleRules { role, text: block.clone() }).collect(),
        consensus_coordinator: block.clone(),
    };
    let sets: Vec<_> = (0..cf_engine::MAX_CUSTOM_RULE_SETS)
        .map(|n| saved(&rt, new_set(&format!("{n} {}", "é".repeat(97)), full.clone())))
        .collect();
    let refused = rt.handle(None, None, None, None, new_set("One more", full)).unwrap_err().to_string();
    assert!(refused.contains("the most there may be"), "{refused}");

    let last = sets.last().unwrap();
    let save_again = BoardCall::RuleSetSave {
        id: Some(last.id.clone()),
        expected_revision: last.revision.clone(),
        name: last.name.clone(),
        rules: last.rules.clone(),
    };
    for reply in [asked(&rt, None, BoardCall::RuleSetsList), asked(&rt, None, save_again)] {
        let bytes = serde_json::to_vec(&reply).unwrap().len();
        assert!(bytes < cf_proto::MAX_FRAME_BYTES, "{bytes} bytes");
    }
}

/// What is stored and cannot be read is no reason to have no sets at all, nor to start no project; and
/// no save writes over it.
#[tokio::test]
async fn rule_sets_that_cannot_be_read_leave_the_offered_ones_and_are_not_written_over() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let house = saved(&rt, new_set("House", rules("Be brief.")));
    let store = rusqlite::Connection::open(&db).unwrap();
    store.execute("UPDATE app_settings SET value = 'not json' WHERE key = 'rule_sets'", []).unwrap();

    assert_eq!(listed(&rt), text::built_in_rule_sets());
    let change = BoardCall::RuleSetSave {
        id: Some(house.id.clone()),
        expected_revision: house.revision.clone(),
        name: "House".to_owned(),
        rules: rules("Be long."),
    };
    for call in [new_set("Other", rules("")), change, deletion(&house)] {
        let refused = rt.handle(None, None, None, None, call).unwrap_err();
        assert_eq!(refused.code(), "refused");
        assert!(refused.to_string().contains("your rule sets on this host cannot be read"), "{refused}");
    }
    let kept: String =
        store.query_row("SELECT value FROM app_settings WHERE key = 'rule_sets'", [], |row| row.get(0)).unwrap();
    assert_eq!(kept, "not json");
}

/// A thread holds a copy of a set, never the set: whatever becomes of the set, the thread's rules, its
/// members' briefs and its terminals stay as they were, and nobody is told.
#[tokio::test]
async fn no_change_of_a_rule_set_reaches_a_thread() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let house = saved(&rt, new_set("House", rules("Be brief.")));
    set_rules(&rt, None, Some("Be brief."), &[]);
    seat(&rt, &p, &chief, "rg-chief", true);
    let as_it_is = || {
        let pane = live(&rt, PaneKey::own(chief.id), |pane| (pane.acked, pane.team_told.is_some()));
        (thread_rules(&rt, "p"), brief_now(&rt, &chief), notes_to(&rt, &chief), pane)
    };
    let before = as_it_is();
    let changed = saved(
        &rt,
        BoardCall::RuleSetSave {
            id: Some(house.id),
            expected_revision: house.revision,
            name: "Home".to_owned(),
            rules: rules("Be long."),
        },
    );
    assert_eq!(as_it_is(), before);
    asked(&rt, None, deletion(&changed));
    assert_eq!(as_it_is(), before);
}

/// No call on the rule sets starts anybody (`M-302`): not a member the person stopped, nor one whose
/// terminal failed to start and is held, whose failed starts stay counted. Named in a project or not.
#[tokio::test]
async fn no_call_on_the_rule_sets_starts_a_held_or_stopped_terminal() {
    let tmp = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let rt =
        make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::new(BriefSeen(Arc::clone(&seen)))]);
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "rec", None);
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "rec", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "rec", None);
    let task_key = routed_task_on(&rt, &p, &w1);
    rt.board.ledger().member_set_stopped(counsel.id, true).unwrap();
    let held = [PaneKey::own(chief.id), task_key];
    for key in held {
        rt.slots().entry(key).or_default().failed_starts = START_TRIES;
        message_in(&rt, &p, key, Party::Person, key.task, MessageKind::Note);
    }
    for project in [None, Some("p")] {
        let ask = |call: BoardCall| rt.handle(None, project, None, None, call).unwrap();
        ask(BoardCall::RuleSetsList);
        let BoardReply::RuleSetSaved { set, .. } = ask(new_set("House", rules("Be brief."))) else {
            panic!("expected RuleSetSaved");
        };
        ask(deletion(&set));
        rt.deliver();
        assert!(seen.lock().unwrap().is_empty(), "{project:?}: a terminal was started");
        for key in held {
            assert_eq!(rt.slots()[&key].failed_starts, START_TRIES, "{project:?}");
        }
        assert!(rt.slots().get(&PaneKey::own(counsel.id)).is_none_or(|slot| slot.live.is_none()));
        assert!(rt.board.ledger().member(counsel.id).unwrap().unwrap().stopped);
    }
}
