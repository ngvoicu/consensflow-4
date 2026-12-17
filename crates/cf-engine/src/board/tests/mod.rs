use std::path::Path;
use std::sync::Arc;

use cf_ledger::{Check, Ledger, Member, Message, NewMember, Party, Project, Route, Task};
use cf_proto::board::{message_label, task_label, MemberSpec, BOARD, PERSON};
use cf_proto::{MemberRole, MessageKind, TaskState, Tier};

use crate::delivery::GaveUp;
use crate::text;
use cf_base::time::ManualClock;

use super::*;

mod architect_advisor_merge;
mod delivery;
mod failover;
mod inspection;
mod leads;
mod memory;
mod messages;
mod projects;
mod routing;
mod tasks;
mod views;

struct Demo {
    board: Board,
    project: Project,
    chief: Caller,
    worker: Caller,
}

fn member_of(caller: &Caller) -> &Member {
    match caller {
        Caller::Member(member) => member,
        Caller::Person => panic!("the person is not a team member"),
    }
}

/// A member of a new project's team, on Pi.
fn spec(name: &str, role: MemberRole) -> MemberSpec {
    MemberSpec {
        name: name.to_owned(),
        role,
        harness: "pi".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        tier: None,
        backup_of: None,
    }
}

/// A new project in the folder `dir`, its whole team its Chief, named `chief`.
fn started(board: &Board, dir: &str, name: Option<&str>, chief_pass: &str) -> Project {
    let team = [spec("chief", MemberRole::Chief)];
    board.project_start(&Caller::Person, dir, name, &team, &[chief_pass.to_owned()]).unwrap().0
}

fn demo() -> Demo {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = started(&board, "/work/demo", None, "pass-chief");
    board.member_add(&you, &project, "w1", MemberRole::Worker, "pi", None, &[], "pass-w1").unwrap();
    let chief = board.caller(Some("pass-chief")).unwrap();
    let worker = board.caller(Some("pass-w1")).unwrap();
    Demo { board, project, chief, worker }
}

/// A task the Chief wrote and gave to the worker.
fn given(demo: &Demo) -> Task {
    let task = demo.board.task_new(&demo.chief, &demo.project, "Say hi", "Write hi into hello.txt.").unwrap();
    let (task, member) = demo.board.may_assign(&demo.chief, &demo.project, task.id, "w1").unwrap();
    demo.board.assigned(&demo.chief, &task, &member).unwrap()
}

/// A project with a Chief, a lead and two workers.
struct Leads {
    board: Board,
    project: Project,
    chief: Caller,
    lead: Caller,
    w1: Caller,
    w2: Caller,
}

fn leads() -> Leads {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = started(&board, "/work/demo", None, "pass-chief");
    // Two workers, each in a slot of its own: a role and tier holds one member.
    for (name, role, tier) in [
        ("lead1", MemberRole::Lead, None),
        ("w1", MemberRole::Worker, Some(Tier::Standard)),
        ("w2", MemberRole::Worker, Some(Tier::Complex)),
    ] {
        board.member_add_tiered(&you, &project, name, role, tier, "pi", None, &[], &format!("pass-{name}")).unwrap();
    }
    let caller = |name: &str| board.caller(Some(&format!("pass-{name}"))).unwrap();
    Leads { chief: caller("chief"), lead: caller("lead1"), w1: caller("w1"), w2: caller("w2"), board, project }
}

/// Helper replacing removed `feature_open`: assigns a feature to `lead` and reads its brief
/// so the feature is `Working` and `lead`'s inbox stays empty (matching prior test setup).
fn give_feature(board: &Board, giver: &Caller, project: &Project, lead: &Caller, title: &str, brief: &str) -> Task {
    let task = board.task_new_given(giver, project, title, brief, &member_of(lead).name).unwrap();
    board.inbox(lead, project).unwrap();
    board.reread(task.id).unwrap()
}

impl Leads {
    /// Gives a feature to the lead, which gives its one task to `worker`, which does it and reports;
    /// the lead reads the report and accepts it. The feature is still the lead's, at work.
    fn feature_built_by(&self, title: &str, worker: &Caller) -> Task {
        let feature = give_feature(&self.board, &self.chief, &self.project, &self.lead, title, "As briefed.");
        let task = self
            .board
            .task_new_given(
                &self.lead,
                &self.project,
                &format!("{title}: the file"),
                "Write it.",
                &member_of(worker).name,
            )
            .unwrap();
        assert_eq!(self.board.inbox(worker, &self.project).unwrap().len(), 1);
        self.board.task_finish(worker, None, "written").unwrap();
        let read = self.board.inbox(&self.lead, &self.project).unwrap();
        assert_eq!(read.len(), 1);
        assert_eq!(read[0].task_id, Some(task.id), "a worker's result goes to the lead that gave it");
        let task = self.board.may_accept(&self.lead, &self.project, task.id).unwrap();
        self.board.accepted(task.id).unwrap();
        self.board.reread(feature.id).unwrap()
    }

    fn unread_for(&self, caller: &Caller) -> Vec<Message> {
        self.board.ledger().unread_for_member(member_of(caller).id).unwrap()
    }

    fn results_about(&self, to: &Caller, task: &Task) -> usize {
        self.board
            .ledger()
            .messages_of(self.project.id)
            .unwrap()
            .iter()
            .filter(|m| {
                m.to == Party::Member(member_of(to).id) && m.kind == MessageKind::Result && m.task_id == Some(task.id)
            })
            .count()
    }
}

/// A project with a Chief, two leads and three workers, each lead with a feature open.
fn two_leads_three_workers() -> (Board, Project, [Caller; 5]) {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = started(&board, "/work/q", None, "p-chief");
    for (name, role, tier) in [
        ("lead1", MemberRole::Lead, None),
        ("lead2", MemberRole::Lead, None),
        ("w1", MemberRole::Worker, Some(Tier::Standard)),
        ("w2", MemberRole::Worker, Some(Tier::Complex)),
        ("w3", MemberRole::Worker, Some(Tier::Light)),
    ] {
        board.member_add_tiered(&you, &project, name, role, tier, "pi", None, &[], &format!("p-{name}")).unwrap();
    }
    let who = |name: &str| board.caller(Some(&format!("p-{name}"))).unwrap();
    let chief = who("chief");
    let callers = [who("lead1"), who("lead2"), who("w1"), who("w2"), who("w3")];
    give_feature(&board, &chief, &project, &callers[0], "One", "");
    give_feature(&board, &chief, &project, &callers[1], "Two", "");
    (board, project, callers)
}

/// Switches a Chief or a lead to what it runs on already, and reads the hand-over it is brought.
/// `cut`: the turn it was in was cut, as it read that message.
fn handover_after_a_switch(board: &Board, who: &Caller, cut: Option<i64>) -> String {
    let id = member_of(who).id;
    board
        .member_switch(
            id,
            &Switching {
                to: Runs { harness: "pi", model: None, effort: None, model_name: None, args: &[] },
                from_words: "Pi",
                to_words: "Pi",
                from_model: None,
                from_effort: None,
                cut: cut.is_some(),
                cut_began_ms: cut.map(|_| 1_000),
                read_in_cut_turn: cut,
                cut_by: text::CutBy::Switch,
                cause: &SwitchCause::Person,
                exchange_with: None,
                skip_history: false,
                active_specs: None,
                had_outgoing_session: false,
            },
        )
        .unwrap();
    let unread = board.ledger().unread_for_member(id).unwrap();
    unread.into_iter().rev().find(|m| m.kind == MessageKind::Handover).expect("a hand-over").body
}

/// How a hand-over lists a question still to answer.
fn listed(question: &Message) -> String {
    format!("(question {}, to answer)", message_label(question.id))
}

/// A project with a Chief, a lead, and members of roles and tiers, each `(name, role, tier, harness)`.
fn tiered(staff: &[(&str, MemberRole, Tier, &str)]) -> (Board, Project, Caller) {
    let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
    let you = Caller::Person;
    let project = started(&board, "/work/tiers", None, "p-chief");
    board.member_add(&you, &project, "lead1", MemberRole::Lead, "pi", None, &[], "p-lead1").unwrap();
    for (name, role, tier, harness) in staff {
        board
            .member_add_tiered(&you, &project, name, *role, Some(*tier), harness, None, &[], &format!("p-{name}"))
            .unwrap();
    }
    let chief = board.caller(Some("p-chief")).unwrap();
    let lead = board.caller(Some("p-lead1")).unwrap();
    give_feature(&board, &chief, &project, &lead, "The feature", "");
    (board, project, lead)
}

fn holder(board: &Board, task: &Task) -> Option<String> {
    task.assignee.map(|id| board.ledger().member(id).unwrap().unwrap().name)
}

fn runs_on(harness: &str) -> Runs<'_> {
    Runs { harness, model: None, effort: None, model_name: None, args: &[] }
}

/// Seeds a second open `Queued` task on `w1` directly in the ledger (simulating an upgraded
/// pre-`A2-01` store that still holds >1 open task in one slot) so task-scoped terminal
/// isolation tests verify legacy multi-task safety too (`#2`).
fn seed_upgraded_second_open_task(demo: &Demo) -> Task {
    let second = demo.board.task_new(&demo.chief, &demo.project, "Upgraded second", "Say bye.").unwrap();
    let w1 = member_of(&demo.worker).id;
    let chief = member_of(&demo.chief).id;
    demo.board.ledger().task_set_assignee(second.id, Some(w1), 1_000).unwrap();
    demo.board.ledger().task_set_state(second.id, TaskState::Queued, 1_000).unwrap();
    demo.board
        .ledger()
        .message_add(
            &NewMessage {
                project_id: demo.project.id,
                to: Party::Member(w1),
                from: Party::Member(chief),
                task_id: Some(second.id),
                kind: MessageKind::Task,
                body: &text::task_body(&task_label(second.id), &second.title, &second.brief),
                reply_to: None,
                subject_member_id: None,
            },
            1_000,
        )
        .unwrap();
    demo.board.reread(second.id).unwrap()
}

/// Everything unread for `who`, read now, in the order it is brought: a member reads one
/// message at a time, and here reads until nothing waits.
fn read(demo: &Demo, who: &Caller) -> Vec<Message> {
    let mut all = Vec::new();
    loop {
        let brought = demo.board.inbox(who, &demo.project).unwrap();
        if brought.is_empty() {
            return all;
        }
        all.extend(brought);
    }
}

const NOT_READ: Trouble<'static> =
    Trouble::NotReached { why: "it was told twice and has not read", gave_up: GaveUp::NotRead };
