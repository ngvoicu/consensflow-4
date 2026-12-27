//! Which slots of a team differ from the Default Team, and what it takes to change one to it.

use cf_ledger::{DefaultMember, DefaultTeam};
use cf_proto::TeamSlot;

use super::*;

const WORKERS: TeamSlot = TeamSlot { role: MemberRole::Worker, tier: Tier::Standard };

fn wants(slot: TeamSlot, harness: &str, model: Option<&str>) -> DefaultMember {
    DefaultMember {
        role: slot.role,
        tier: slot.tier,
        harness: harness.to_owned(),
        model: model.map(str::to_owned),
        model_name: None,
        effort: None,
        args: Vec::new(),
    }
}

fn default_of(members: &[DefaultMember]) -> DefaultTeam {
    DefaultTeam::new(members.to_vec()).unwrap()
}

fn differing(board: &Board, project: &Project, team: &DefaultTeam) -> Vec<TeamSlot> {
    board.slots_differing(&board.ledger().members(project.id).unwrap(), team)
}

/// Standard workers of a new project, each `(name, harness, task state)`.
fn workers(staff: &[(&str, &str, Option<TaskState>)]) -> (Board, Project) {
    let members: Vec<_> =
        staff.iter().map(|&(name, harness, _)| (name, MemberRole::Worker, Tier::Standard, harness)).collect();
    let (board, project, _) = tiered(&members);
    let ledger = board.ledger();
    for (name, _, state) in staff {
        let Some(state) = *state else { continue };
        let task = ledger.task_add(project.id, name, "B", 1_000).unwrap();
        let member = ledger.member_by_name(project.id, name).unwrap().unwrap();
        ledger.task_set_assignee(task.id, Some(member.id), 1_000).unwrap();
        ledger.task_set_state(task.id, state, 1_000).unwrap();
    }
    (board, project)
}

/// Names, order, a stop, and the model a launch passes for a listed one say nothing; two empty
/// slots are the same; an Advisor of before is an Architect.
#[test]
fn a_slot_differs_by_what_its_members_run_on_alone() {
    let (board, project) = workers(&[("one", "pi", None), ("two", "claude", None)]);
    let ledger = board.ledger();
    let architects = TeamSlot { role: MemberRole::Architect, tier: Tier::Light };
    let old = board
        .member_add_tiered(
            &Caller::Person,
            &project,
            "ad1",
            MemberRole::Architect,
            Some(Tier::Light),
            "pi",
            None,
            &[],
            "p",
        )
        .unwrap();
    ledger.member_set_roles(old.id, &[MemberRole::Advisor]).unwrap();
    let same = [wants(WORKERS, "claude", None), wants(architects, "pi", None), wants(WORKERS, "pi", None)];
    assert_eq!(differing(&board, &project, &default_of(&same)), []);
    assert_eq!(differing(&board, &project, &default_of(&[])), [WORKERS, architects]);

    let one = ledger.member_by_name(project.id, "one").unwrap().unwrap();
    ledger.member_set_stopped(one.id, true).unwrap();
    assert_eq!(differing(&board, &project, &default_of(&same)), []);
    ledger.member_change(one.id, "devin", Some("swe-low"), Some("low"), Some("swe"), &[]).unwrap();
    assert_eq!(differing(&board, &project, &default_of(&same)), [WORKERS]);
    let mut listed = wants(WORKERS, "devin", Some("swe-another-way"));
    listed.model_name = Some("swe".to_owned());
    listed.effort = Some("low".to_owned());
    let now = |listed: &DefaultMember| default_of(&[same[0].clone(), same[1].clone(), listed.clone()]);
    assert_eq!(differing(&board, &project, &now(&listed)), []);
    let changes: [fn(&mut DefaultMember); 3] =
        [|one| one.effort = None, |one| one.args = vec!["--x".to_owned()], |one| one.model_name = None];
    for change in changes {
        let mut other = listed.clone();
        change(&mut other);
        assert_eq!(differing(&board, &project, &now(&other)), [WORKERS], "{other:?}");
    }
    let twice = [same.to_vec(), vec![same[0].clone()]].concat();
    assert_eq!(differing(&board, &project, &default_of(&twice)), [WORKERS], "one more on the same is no match");
}

/// Who stays, on what, and who goes, for each way a slot and the Default Team may meet. A member
/// that holds a task is never taken off while the slot has a place for each one that does.
#[test]
fn a_slot_is_changed_with_the_members_it_has() {
    use TaskState::{Backlog, Cancelled, Done, Finished, Lined, Queued, Waiting, Working};
    type Staff<'a> = &'a [(&'a str, &'a str, Option<TaskState>)];
    // Staff; the harnesses wanted; changed to; hired; removed; in the way.
    type Case<'a> = (Staff<'a>, &'a [&'a str], &'a [(&'a str, &'a str)], &'a [&'a str], &'a [&'a str], &'a [&'a str]);
    let cases: &[Case<'_>] = &[
        (&[("a", "pi", None), ("b", "claude", None)], &["claude", "pi"], &[], &[], &[], &[]),
        (&[], &["pi", "pi"], &[], &["pi", "pi"], &[], &[]),
        (&[("a", "pi", None)], &["claude"], &[("a", "claude")], &[], &[], &[]),
        (&[("a", "pi", Some(Working))], &["claude"], &[("a", "claude")], &[], &[], &[]),
        // The exact one first, though it comes second.
        (&[("a", "pi", None), ("b", "claude", None)], &["claude"], &[], &[], &["a"], &[]),
        // The one that holds a task, though the other runs on just what is wanted.
        (&[("a", "pi", None), ("b", "claude", Some(Working))], &["pi"], &[("b", "pi")], &[], &["a"], &[]),
        (&[("a", "pi", None), ("b", "pi", Some(Queued))], &["pi"], &[], &[], &["a"], &[]),
        (&[("a", "pi", None), ("b", "pi", Some(Working))], &[], &[], &[], &["a"], &["b"]),
        (
            &[("a", "pi", Some(Waiting)), ("b", "claude", None), ("c", "codex", None)],
            &["claude", "codex"],
            &[("a", "codex")],
            &[],
            &["c"],
            &[],
        ),
        // Each state that holds a member on the team, and each that does not.
        (&[("a", "pi", Some(Lined))], &[], &[], &[], &[], &["a"]),
        (&[("a", "pi", Some(Done))], &[], &[], &[], &[], &["a"]),
        (&[("a", "pi", Some(Backlog))], &[], &[], &[], &["a"], &[]),
        (&[("a", "pi", Some(Finished))], &[], &[], &[], &["a"], &[]),
        (&[("a", "pi", Some(Cancelled))], &[], &[], &[], &["a"], &[]),
    ];
    for &(staff, wanted, changed, hired, removed, holding) in cases {
        let (board, project) = workers(staff);
        let wanted: Vec<_> = wanted.iter().map(|harness| wants(WORKERS, harness, None)).collect();
        let plan = board.plan_slot(project.id, WORKERS, wanted.iter().collect()).unwrap();
        let named = |members: Vec<&Member>| members.into_iter().map(|one| one.name.clone()).collect::<Vec<_>>();
        let to: Vec<_> = plan.changed.iter().map(|(one, to)| (one.name.as_str(), to.harness.as_str())).collect();
        assert_eq!(to, changed, "{staff:?}");
        assert_eq!(plan.hired.iter().map(|one| one.harness.as_str()).collect::<Vec<_>>(), hired, "{staff:?}");
        assert_eq!(named(plan.removed.iter().collect()), removed, "{staff:?}");
        assert_eq!(named(plan.holding.iter().map(|(one, _)| one).collect()), holding, "{staff:?}");
        for (one, tasks) in &plan.holding {
            assert_eq!(*tasks, board.ledger().held_task_ids_of(one.id).unwrap(), "{staff:?}");
        }
    }
}

/// A member on the harness that is wanted goes to it with another model, before one on another.
#[test]
fn a_member_stays_on_its_harness_where_that_is_wanted() {
    let (board, project) = workers(&[("a", "pi", Some(TaskState::Working)), ("b", "claude", None)]);
    let wanted = [wants(WORKERS, "claude", Some("m-1")), wants(WORKERS, "pi", Some("m-2"))];
    let plan = board.plan_slot(project.id, WORKERS, wanted.iter().collect()).unwrap();
    let to: Vec<_> = plan.changed.iter().map(|(one, to)| (one.name.as_str(), to.harness.as_str())).collect();
    assert_eq!(to, [("a", "pi"), ("b", "claude")]);
}

/// A model picked in the arguments is what a member runs on, whether it or the Default Team has it so:
/// the slot is the same, no member of it is changed, and it follows. The host reads the arguments;
/// with nothing to read them they are compared as given.
#[test]
fn a_model_picked_in_the_arguments_is_the_one_compared() {
    let in_args =
        DefaultMember { args: vec!["--model".into(), "opus".into(), "--keep".into()], ..wants(WORKERS, "pi", None) };
    let picked = DefaultMember { args: vec!["--keep".into()], ..wants(WORKERS, "pi", Some("opus")) };
    for (has, wanted) in [(&in_args, &picked), (&picked, &in_args)] {
        let (board, project) = workers(&[("a", "pi", None)]);
        let a = board.ledger().member_by_name(project.id, "a").unwrap().unwrap();
        board.ledger().member_change(a.id, "pi", has.model.as_deref(), None, None, &has.args).unwrap();
        let (team, next) = (default_of(std::slice::from_ref(wanted)), default_of(&[wants(WORKERS, "claude", None)]));
        assert_eq!(differing(&board, &project, &team), [WORKERS], "as given");

        let board = board.with_reads_runs(Arc::new(|given| {
            let mut runs = given.as_given();
            if let [option, model, ..] = given.args {
                if option == "--model" {
                    runs.model = Some(model.clone());
                    runs.args.drain(..2);
                }
            }
            runs
        }));
        assert_eq!(differing(&board, &project, &team), []);
        assert_eq!(board.slots_to_apply(&project, &team, None).unwrap(), []);
        let plan = board.plan_slot(project.id, WORKERS, vec![wanted]).unwrap();
        assert_eq!((plan.changed.len(), plan.hired.len(), plan.removed.len()), (0, 0, 0));
        assert_eq!(
            board.slots_following(&team, &default_of(std::slice::from_ref(has))).unwrap().len(),
            0,
            "the same team"
        );
        assert_eq!(board.slots_following(&team, &next).unwrap()[0].1, [WORKERS]);
        // On another one, the slot differs still.
        let other = DefaultMember { model: Some("sonnet".into()), ..picked.clone() };
        assert_eq!(differing(&board, &project, &default_of(&[other])), [WORKERS]);
    }
}

/// The projects a save changes: those with a slot just as the Default Team had it, and only in the
/// slots that it changes.
#[test]
fn a_slot_follows_the_default_team_until_it_is_changed_by_hand_and_again_once_it_is_the_same() {
    let (board, project) = workers(&[("a", "pi", None)]);
    let testers = TeamSlot { role: MemberRole::Tester, tier: Tier::Critical };
    let was = default_of(&[wants(WORKERS, "pi", None)]);
    let now = default_of(&[wants(WORKERS, "claude", None), wants(testers, "pi", None)]);
    let following = || {
        let found = board.slots_following(&was, &now).unwrap();
        found.into_iter().map(|(project, slots)| (project.id, slots)).collect::<Vec<_>>()
    };
    let all = [(project.id, vec![WORKERS, testers])];
    assert_eq!(following(), all, "an empty slot follows too");
    assert_eq!(board.slots_following(&was, &was).unwrap().len(), 0);
    let a = board.ledger().member_by_name(project.id, "a").unwrap().unwrap();
    board.ledger().member_change(a.id, "codex", None, None, None, &[]).unwrap();
    assert_eq!(following(), [(project.id, vec![testers])]);
    board.ledger().member_change(a.id, "pi", None, None, None, &[]).unwrap();
    assert_eq!(following(), all);
}

#[test]
fn slots_to_apply_are_those_that_differ_of_those_asked_for() {
    let (board, project) = workers(&[("a", "pi", None)]);
    let architects = TeamSlot { role: MemberRole::Architect, tier: Tier::Light };
    let team = default_of(&[wants(architects, "pi", None)]);
    let of = |asked: Option<&[TeamSlot]>| board.slots_to_apply(&project, &team, asked);
    assert_eq!(of(None).unwrap(), [WORKERS, architects]);
    let advisors = TeamSlot { role: MemberRole::Advisor, ..architects };
    assert_eq!(of(Some(&[advisors, architects, advisors])).unwrap(), [architects]);
    assert_eq!(of(Some(&[TeamSlot { tier: Tier::Light, ..WORKERS }])).unwrap(), [], "empty in both");
    let chief = TeamSlot { role: MemberRole::Chief, tier: Tier::Light };
    let why = of(Some(&[architects, chief])).unwrap_err().to_string();
    assert!(why.contains("not of the Chief or Counsel"), "{why}");
}

/// A member hired without a name is given the first free one of its role: never one of a member
/// that left, which would bring that member back, nor one asked for beside it.
#[test]
fn members_hired_without_a_name_are_named_by_their_role() {
    let (board, project) = workers(&[("w1", "pi", None), ("w2", "pi", None)]);
    let you = Caller::Person;
    let left = board.member_remove(&you, &project, "w2").unwrap();
    let light = |name: &str, role| MemberSpec { tier: Some(Tier::Light), ..spec(name, role) };
    let hire = |members: &[MemberSpec]| {
        let passes: Vec<String> =
            members.iter().enumerate().map(|(n, one)| format!("{}{n}-{:?}", one.name, one.role)).collect();
        board.members_hire(&you, &project, members, &passes, &vec![None; members.len()])
    };
    let mut wanted =
        vec![light("", MemberRole::Worker), light("w3", MemberRole::Worker), light(" ", MemberRole::Worker)];
    wanted.extend(MemberRole::TAKING[1..].iter().map(|&role| light("", role)));
    let hired = hire(&wanted).unwrap();
    let names: Vec<_> = hired.iter().map(|one| one.name.as_str()).collect();
    assert_eq!(names, ["w4", "w3", "w5", "fe1", "ar1", "r1", "t1", "d1", "v1"]);
    assert!(board.ledger().member(left.id).unwrap().unwrap().left);

    // One that cannot be hired leaves none of them hired.
    let before = board.ledger().all_members_in_project(project.id).unwrap().len();
    for bad in [light("w1", MemberRole::Tester), light("Bad Name", MemberRole::Tester), light("", MemberRole::Counsel)]
    {
        assert!(hire(&[light("", MemberRole::Designer), bad.clone()]).is_err(), "{bad:?}");
        assert_eq!(board.ledger().all_members_in_project(project.id).unwrap().len(), before, "{bad:?}");
    }
    assert!(hire(&vec![light("", MemberRole::Reviewer); 5]).is_err(), "a slot has five places, and one is taken");
    assert_eq!(board.ledger().all_members_in_project(project.id).unwrap().len(), before);
}

/// What waits for a slot is given once its team is whole, not to the first one hired.
#[test]
fn what_waits_in_line_is_given_after_all_are_hired() {
    let (board, project, chief) = tiered(&[]);
    let tasks: Vec<_> = ["One", "Two"]
        .iter()
        .map(|title| {
            board.task_new_routed(&chief, &project, title, "B", MemberRole::Worker, Tier::Standard).unwrap().id
        })
        .collect();
    let states = || tasks.iter().map(|&id| board.reread(id).unwrap().state).collect::<Vec<_>>();
    assert_eq!(states(), [TaskState::Lined; 2]);
    let members = [spec("", MemberRole::Worker), spec("", MemberRole::Worker)];
    let passes = ["one".to_owned(), "two".to_owned()];
    board.members_hire(&Caller::Person, &project, &members, &passes, &[None, None]).unwrap();
    assert_eq!(states(), [TaskState::Lined; 2]);
    board.dispatch_all_free_slots(project.id).unwrap();
    let held: Vec<_> = tasks.iter().map(|&id| holder(&board, &board.reread(id).unwrap())).collect();
    assert_eq!(held, [Some("w1".to_owned()), Some("w2".to_owned())]);
    let gone = board.member_taken_off(&Caller::Person, &project, "w1").unwrap_err().to_string();
    assert!(gone.contains("w1 holds T-1 still"), "{gone}");
}
