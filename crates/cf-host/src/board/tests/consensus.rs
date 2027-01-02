//! What the Consensus Group is made of (its Coordinator beside the Counsels, who takes part, and the
//! Default Counsel a new project's form starts with), and its rounds over the host: who is answered,
//! what each is shown, and what a terminal has to do with it. The rules of a round are the engine's
//! (`cf_engine`'s `consensus_rounds` tests).

use cf_proto::board::MemberSpec;
use cf_proto::{DefaultCoordinatorSpec, DefaultCounsel, DefaultCounselSpec};

use super::*;

fn counsel(name: &str, is_consensus_coordinator: bool, in_consensus: bool) -> BoardCall {
    BoardCall::MemberAdd {
        name: name.to_owned(),
        role: MemberRole::Counsel,
        tier: None,
        harness: "mock".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        session_id: None,
        is_consensus_coordinator,
        in_consensus,
    }
}

/// `member` at its running terminal, and the pass its calls come with.
fn at_its_terminal(rt: &BoardRuntime, member: &cf_ledger::Member) -> String {
    let pass = format!("rg-{}", member.name);
    rt.board.ledger().run_grant_issue(&pass, member.id, None, 1, NOW).unwrap();
    let live = dummy_live_pane(&pass, &pass, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    rt.slots().insert(PaneKey::own(member.id), TerminalSlot { live: Some(live), ..Default::default() });
    pass
}

fn shown(reply: BoardReply) -> MemberView {
    match reply {
        BoardReply::Member { member } => member,
        other => panic!("expected Member, got {other:?}"),
    }
}

/// The person alone sees who takes part and the rounds. The Chief can identify the Coordinator
/// on the board, while every Counsel sees only itself among the Counsels.
#[tokio::test]
async fn the_person_sets_up_the_group_and_no_member_is_shown_it() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let call = |call| rt.handle(None, Some("p"), None, None, call);
    let lead = shown(call(counsel("lead", true, false)).unwrap());
    assert!(lead.is_consensus_coordinator && !lead.in_consensus);
    assert!(shown(call(counsel("c1", false, true)).unwrap()).in_consensus);
    for name in ["c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12"] {
        assert!(!shown(call(counsel(name, false, false)).unwrap()).in_consensus);
    }
    assert_eq!(call(counsel("c13", false, false)).unwrap_err().code(), "slot-taken");
    assert!(matches!(call(counsel("second", true, false)), Err(BoardError::Refused(_))));

    let set = |name: &str, in_consensus| BoardCall::MemberConsensusSet { name: name.to_owned(), in_consensus };
    assert!(shown(call(set("c2", true)).unwrap()).in_consensus);
    assert!(!shown(call(set("c1", false)).unwrap()).in_consensus);
    assert!(matches!(call(set("lead", true)), Err(BoardError::Refused(_))));
    member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);

    let marks = |view: &BoardView| -> Vec<(String, bool, bool)> {
        let of = |one: &MemberView| (one.name.clone(), one.is_consensus_coordinator, one.in_consensus);
        view.members.iter().map(of).filter(|(_, coordinator, takes_part)| *coordinator || *takes_part).collect()
    };
    let board = |pass: Option<&str>| match rt.handle(pass, Some("p"), None, None, BoardCall::Show { tasks: None }) {
        Ok(BoardReply::Board { board }) => board,
        other => panic!("expected Board, got {other:?}"),
    };
    let for_person = board(None);
    assert_eq!(marks(&for_person), [("lead".to_owned(), true, false), ("c2".to_owned(), false, true)]);
    assert_eq!(for_person.consensus, Some(cf_proto::ConsensusView { rounds: Vec::new(), total_rounds: Some(0) }));
    for member in rt.board.ledger().members(p.id).unwrap() {
        let pass = at_its_terminal(&rt, &member);
        let view = board(Some(&pass));
        assert!(view.consensus.is_none(), "{}: {view:?}", member.name);
        if member.role == MemberRole::Chief {
            assert_eq!(marks(&view), [("lead".to_owned(), true, false)]);
            assert!(view.members.iter().any(|one| one.name == "c2"));
            let reply =
                views::scope_reply(&Caller::Member(member.clone()), BoardReply::Member { member: lead.clone() });
            assert!(!shown(reply).is_consensus_coordinator);
        } else {
            assert!(marks(&view).is_empty(), "{}: {view:?}", member.name);
        }
        if member.role.is_counsel() {
            let counsels = view.members.iter().filter(|one| one.role.is_counsel()).map(|one| &one.name);
            assert_eq!(counsels.collect::<Vec<_>>(), [&member.name]);
        }
        for tried in [set("c2", false), counsel("c12", false, true), BoardCall::MemberRemove { name: "lead".into() }] {
            let refused = rt.handle(Some(&pass), Some("p"), None, None, tried);
            assert!(matches!(refused, Err(BoardError::NotAllowed(_))), "{}: {refused:?}", member.name);
        }
    }

    call(BoardCall::MemberRemove { name: "lead".to_owned() }).unwrap();
    assert_eq!(marks(&board(None)), [("c2".to_owned(), false, true)]);
}

#[tokio::test]
async fn team_news_routes_only_the_chief_to_the_current_coordinator() {
    let g = Group::new();
    let news = |name: &str| super::team_news::turn_starts(&g.rt, &format!("rg-{name}")).unwrap();
    let label = format!("@lead: {}", text::CONSENSUS_COORDINATOR_LABEL);
    let chief = news("chief");
    assert!(chief.contains(&label), "{chief}");
    for name in ["c1", "c2", "c3"] {
        assert!(chief.lines().any(|line| line == format!("@{name}: counsel")), "{chief}");
        let counsel = news(name);
        assert!(!counsel.contains("@lead") && !counsel.contains("When consulting Counsels"), "{counsel}");
    }
    let coordinator = news("lead");
    assert!(coordinator.contains(&label) && !coordinator.contains("When consulting Counsels"), "{coordinator}");
    assert!(!coordinator.contains("@c1"), "{coordinator}");

    // The address is from the whole current roster even when only another seat changed.
    g.call(None, counsel("c4", false, false)).unwrap();
    let changed = news("chief");
    assert!(changed.contains("+ @c4: counsel"), "{changed}");
    for told in [chief, changed] {
        assert_eq!(told.matches("When consulting Counsels").count(), 1, "{told}");
        assert!(told.lines().last().unwrap().contains("write only to @lead "), "{told}");
    }
    g.call(None, BoardCall::MemberRemove { name: "lead".to_owned() }).unwrap();
    let removed = news("chief");
    assert!(removed.contains(&format!("- {label}")) && !removed.contains("When consulting Counsels"), "{removed}");
}

/// The same change sent again by its `op_id` is answered as it was, and undoes nothing done since.
#[tokio::test]
async fn a_change_of_who_takes_part_is_made_once_for_its_op_id() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let c1 = member_on(&rt, &p, "c1", MemberRole::Counsel, "mock", None);
    let set = |op: &str, in_consensus| {
        let call = BoardCall::MemberConsensusSet { name: "c1".to_owned(), in_consensus };
        shown(rt.handle(None, Some("p"), None, Some(op), call).unwrap()).in_consensus
    };
    assert!(set("op-1", true));
    assert!(!set("op-2", false));
    assert!(set("op-1", true));
    assert!(!rt.board.ledger().member(c1.id).unwrap().unwrap().in_consensus);
}

/// The Coordinator is briefed as itself, a Counsel that takes part with the group's commands beside a
/// Counsel's, and one that does not as before there was a group.
#[tokio::test]
async fn each_counsel_is_briefed_by_its_place() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let participant = text::BriefRole::ConsensusParticipant;
    for (name, seat) in
        [("lead", text::BriefRole::ConsensusCoordinator), ("c1", participant), ("c2", MemberRole::Counsel.into())]
    {
        let member = member_on(&rt, &p, name, MemberRole::Counsel, "mock", None);
        let coordinator = seat == text::BriefRole::ConsensusCoordinator;
        rt.board.ledger().member_set_consensus(member.id, coordinator, seat == participant).unwrap();
        let member = rt.board.ledger().member(member.id).unwrap().unwrap();
        for channel in [text::Channel::Cli, text::Channel::Mcp] {
            let brief = rt.role_brief_for(&member, member.role, channel);
            assert_eq!(brief, text::task_role_brief(name, seat, channel, false, false, false), "{name}/{channel:?}");
        }
    }
}

#[tokio::test]
async fn the_default_counsel_is_saved_for_the_person_and_touches_no_project() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let chief = at_its_terminal(&rt, &rt.board.ledger().chief(p.id).unwrap().unwrap());
    let config = |harness: &str, args: &[&str]| DefaultCounsel {
        coordinator: Some(DefaultCoordinatorSpec {
            harness: "mock".to_owned(),
            model: None,
            effort: None,
            model_name: None,
            args: Vec::new(),
        }),
        counsels: vec![DefaultCounselSpec {
            name: "c1".to_owned(),
            harness: harness.to_owned(),
            model: None,
            effort: None,
            model_name: None,
            args: args.iter().map(|&arg| arg.to_owned()).collect(),
            in_consensus: true,
        }],
    };
    let set = |pass: Option<&str>, config: &DefaultCounsel| {
        rt.handle(pass, None, None, None, BoardCall::DefaultCounselSet { config: config.clone() })
    };
    let get = |pass: Option<&str>| rt.handle(pass, None, None, None, BoardCall::DefaultCounselGet);
    let members = rt.board.ledger().members(p.id).unwrap();

    assert_eq!(get(None).unwrap(), BoardReply::DefaultCounsel { config: None });
    let saved = config("claude", &["--verbose"]);
    assert_eq!(set(None, &saved).unwrap(), BoardReply::DefaultCounsel { config: Some(saved.clone()) });
    for (wrong, why) in [
        (config("nowhere", &[]), "c1: no harness is named \"nowhere\""),
        (config("claude", &["--resume", "x"]), "c1: a member of the Default Counsel cannot name a conversation"),
    ] {
        let refused = set(None, &wrong).unwrap_err().to_string();
        assert!(refused.starts_with(why), "{refused}");
    }
    for denied in [get(Some(&chief)), set(Some(&chief), &DefaultCounsel::default())] {
        let Err(BoardError::NotAllowed(why)) = denied else { panic!("not denied: {denied:?}") };
        assert_eq!(why, "only the person may use the Default Counsel");
    }
    assert_eq!(get(None).unwrap(), BoardReply::DefaultCounsel { config: Some(saved) });
    assert_eq!(rt.board.ledger().members(p.id).unwrap(), members);
}

/// A new project is started with its whole group, or not at all.
#[tokio::test]
async fn a_project_starts_with_its_group() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let member = |name: &str, role, is_consensus_coordinator, in_consensus| MemberSpec {
        name: name.to_owned(),
        role,
        harness: "mock".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        tier: None,
        is_consensus_coordinator,
        in_consensus,
    };
    let start = |lead_takes_part| BoardCall::ProjectStart {
        dir: tmp.path().to_string_lossy().into_owned(),
        name: Some("Group".to_owned()),
        members: vec![
            member("chief", MemberRole::Chief, false, false),
            member("lead", MemberRole::Counsel, true, lead_takes_part),
            member("c1", MemberRole::Counsel, false, true),
            member("c2", MemberRole::Counsel, false, false),
        ],
        sessions: Vec::new(),
        rules: None,
    };
    assert!(matches!(rt.handle(None, None, None, None, start(true)), Err(BoardError::Refused(_))));
    assert!(rt.board.ledger().projects().unwrap().is_empty());
    rt.handle(None, None, None, None, start(false)).unwrap();
    let project = rt.board.ledger().projects().unwrap().remove(0);
    let members = rt.board.ledger().members(project.id).unwrap();
    let marks: Vec<_> =
        members.iter().map(|one| (one.name.as_str(), one.is_consensus_coordinator, one.in_consensus)).collect();
    assert_eq!(marks, [("chief", false, false), ("lead", true, false), ("c1", false, true), ("c2", false, false)]);
}

/// A project with its Chief, the Coordinator `lead`, `c1` and `c2` in the group and `c3` beside it,
/// each at its running terminal.
struct Group {
    rt: Arc<BoardRuntime>,
    project: cf_ledger::Project,
    #[cfg_attr(not(unix), allow(dead_code))]
    tmp: tempfile::TempDir,
}

impl Group {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
        let project = project_with_chief(&rt, tmp.path(), "p");
        let group = Self { rt, project, tmp };
        for (name, coordinator, taking_part) in
            [("lead", true, false), ("c1", false, true), ("c2", false, true), ("c3", false, false)]
        {
            group.call(None, counsel(name, coordinator, taking_part)).unwrap();
        }
        for member in group.rt.board.ledger().members(group.project.id).unwrap() {
            at_its_terminal(&group.rt, &member);
            group.live(&member.name, |live| live.seat = text::BriefRole::of(&member, member.role));
        }
        group
    }

    fn member(&self, name: &str) -> cf_ledger::Member {
        self.rt.board.ledger().member_by_name(self.project.id, name).unwrap().unwrap()
    }

    fn live<T>(&self, name: &str, f: impl FnOnce(&mut LivePane) -> T) -> T {
        let key = PaneKey::own(self.member(name).id);
        f(self.rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap())
    }

    /// `call` as `name` makes it from its terminal; as the person does, where nobody is named.
    fn call(&self, name: Option<&str>, call: BoardCall) -> Result<BoardReply, BoardError> {
        let pass = name.map(|name| format!("rg-{name}"));
        self.rt.handle(pass.as_deref(), Some("p"), None, None, call)
    }

    fn round(&self, name: Option<&str>, call: BoardCall) -> cf_proto::ConsensusRoundView {
        match self.call(name, call).unwrap() {
            BoardReply::ConsensusRound { round, amended: false } => round,
            other => panic!("expected a round, got {other:?}"),
        }
    }

    fn board(&self, name: Option<&str>) -> BoardView {
        match self.call(name, BoardCall::Show { tasks: None }).unwrap() {
            BoardReply::Board { board } => board,
            other => panic!("expected Board, got {other:?}"),
        }
    }

    /// A report of `name`'s harness, and what a turn it ends leads to.
    fn reports(&self, name: &str, state: ProgramState) {
        let key = PaneKey::own(self.member(name).id);
        if let Some(end) = self.rt.record_report(key, &format!("rg-{name}"), Some((state, None))) {
            self.rt.turn_ended_as_known(end, None, None, None);
        }
    }

    /// What `name`'s inbox brings it in the turn it is in.
    fn reads(&self, name: &str) -> String {
        let BoardReply::Inbox { messages, .. } = self.call(Some(name), BoardCall::Inbox).unwrap() else {
            panic!("expected the inbox")
        };
        messages.into_iter().map(|message| message.body).collect::<Vec<_>>().join("\n")
    }

    /// A turn of `name`'s in which it reads its inbox and does `then`.
    fn turn(&self, name: &str, then: Option<BoardCall>) -> String {
        self.reports(name, ProgramState::Working);
        let read = self.reads(name);
        if let Some(call) = then {
            self.call(Some(name), call).unwrap();
        }
        self.reports(name, ProgramState::Done);
        read
    }

    fn waiting(&self, name: &str) -> usize {
        self.rt.board.ledger().unread_for_member(self.member(name).id).unwrap().len()
    }
}

/// The user's amendment comes while a participant works: its next tool call says it waits. The turn
/// may end for it with no reply: it is brought, and the reminder comes only after that was read.
#[tokio::test]
async fn an_amendment_is_told_in_a_participants_turn_which_may_end_to_read_it() {
    let g = Group::new();
    let told = || match g.call(Some("c1"), BoardCall::MidTurnCheck).unwrap() {
        BoardReply::MidTurn { count, read_role: false } => count,
        other => panic!("expected MidTurn, got {other:?}"),
    };
    g.round(Some("lead"), asks(cf_proto::ConsensusCallKind::First, "Which store?"));
    g.reports("c1", ProgramState::Working);
    assert!(g.reads("c1").contains("Which store?"));
    assert_eq!(told(), 0);
    g.call(Some("lead"), BoardCall::ConsensusAmend { round: None, body: "It must work offline.".into() }).unwrap();
    assert_eq!([told(), told()], [1, 0]);
    g.reports("c1", ProgramState::Done);
    assert_eq!(g.waiting("c1"), 1, "the amendment, and no reminder");

    assert!(g.turn("c1", None).contains("It must work offline."));
    assert!(g.turn("c1", None).contains("your reply to this round is not recorded"));
    assert_eq!(g.waiting("c1"), 0, "reminded once");
}

fn asks(kind: cf_proto::ConsensusCallKind, question: &str) -> BoardCall {
    BoardCall::ConsensusAsk {
        kind,
        round: None,
        title: None,
        question: Some(question.to_owned()),
        context: None,
        to: Vec::new(),
        parent: None,
        replace: false,
    }
}

fn replies(body: &str) -> BoardCall {
    BoardCall::ConsensusReply { round: None, body: body.to_owned() }
}

/// `c3`, which is outside the group, asked every day at 08:00.
fn a_routine() -> cf_proto::RoutineSpec {
    cf_proto::RoutineSpec {
        name: "Morning".to_owned(),
        prompt: "What changed overnight?".to_owned(),
        members: vec!["c3".to_owned()],
        coordinated: false,
        schedule: cf_proto::RoutineSchedule {
            days: cf_proto::RoutineWeekday::ALL.to_vec(),
            times: vec!["08:00".to_owned()],
            timezone: "Europe/Bucharest".to_owned(),
        },
        timeout_minutes: 45,
        enabled: true,
    }
}

/// A routine is saved once for its `op_id`, run by hand and answered, and its report comes to the
/// Inbox. The board's Consensus rounds say nothing of it, and no member changes it.
#[tokio::test]
async fn a_routine_runs_over_the_host_and_is_the_persons_alone() {
    let group = Group::new();
    let saves = || {
        let call = BoardCall::RoutineSave { id: None, routine: a_routine() };
        match group.rt.handle(None, Some("p"), None, Some("op-save"), call).unwrap() {
            BoardReply::Routine { routine } => routine,
            other => panic!("expected a routine, got {other:?}"),
        }
    };
    let saved = saves();
    assert_eq!((saves(), saved.routine.clone()), (saved.clone(), a_routine()));
    let id = saved.id;
    let previewed = group.call(None, BoardCall::RoutinePreview { schedule: a_routine().schedule }).unwrap();
    let BoardReply::RoutinePreview { next_at_ms } = previewed else { panic!("expected times, got {previewed:?}") };
    assert_eq!((next_at_ms.len(), next_at_ms.first().copied()), (3, saved.next_run_at_ms));

    let calls = [
        BoardCall::RoutineRuns { id, before: None, limit: None },
        BoardCall::RoutinePreview { schedule: a_routine().schedule },
        BoardCall::RoutineSave { id: Some(id), routine: a_routine() },
        BoardCall::RoutineSetEnabled { id, enabled: false },
        BoardCall::RoutineRunNow { id },
        BoardCall::RoutineRemove { id },
    ];
    assert!(matches!(group.call(Some("chief"), BoardCall::RoutineList), Err(BoardError::NotAllowed(_))));
    for name in ["chief", "lead", "c3"] {
        for call in &calls {
            let refused = group.call(Some(name), call.clone());
            assert!(matches!(refused, Err(BoardError::NotAllowed(_))), "{name}: {refused:?}");
        }
        assert_eq!(group.board(Some(name)).routines_attention, None);
    }

    group.call(None, BoardCall::RoutineRunNow { id }).unwrap();
    assert!(group.turn("c3", Some(replies("Two pull requests wait."))).contains("What changed overnight?"));
    let board = group.board(None);
    assert_eq!((board.unread_for_you, board.routines_attention), (1, Some(0)));
    assert_eq!(board.consensus.unwrap().total_rounds, Some(0));
    let runs = group.call(None, BoardCall::RoutineRuns { id, before: None, limit: None }).unwrap();
    let BoardReply::RoutineRuns { runs, has_more: false } = runs else { panic!("expected its runs, got {runs:?}") };
    assert_eq!(runs.iter().map(|run| run.state).collect::<Vec<_>>(), [cf_proto::RoutineRunState::Done]);

    assert!(!group.board(None).project.closed);
    group.rt.board.ledger().project_set_closed_at(group.project.id, Some(NOW)).unwrap();
    assert!(group.board(None).project.closed);
    assert!(matches!(group.call(None, BoardCall::RoutineRunNow { id }), Err(BoardError::Refused(_))));
    group.call(None, BoardCall::RoutineRemove { id }).unwrap();
    assert_eq!(group.call(None, BoardCall::RoutineList).unwrap(), BoardReply::Routines { routines: Vec::new() });
}

/// A Counsel in the group, one beside it and the Coordinator each draft a routine once for its `op_id`,
/// and list it off with the others. The person is brought it in the Inbox; it starts nothing, and the
/// person and the rest of the team are refused.
#[tokio::test]
async fn a_counsel_drafts_a_routine_that_the_host_keeps_off() {
    let group = Group::new();
    let draft = || BoardCall::RoutineDraft { routine: a_routine() };
    let routines = |name: Option<&str>| match group.call(name, BoardCall::RoutineList).unwrap() {
        BoardReply::Routines { routines } => routines,
        other => panic!("expected the routines, got {other:?}"),
    };
    for (at, name) in ["lead", "c1", "c3"].into_iter().enumerate() {
        let sent = || {
            let pass = format!("rg-{name}");
            match group.rt.handle(Some(&pass), Some("p"), None, Some("op-draft"), draft()).unwrap() {
                BoardReply::Routine { routine } => routine,
                other => panic!("expected a routine, got {other:?}"),
            }
        };
        let drafted = sent();
        assert_eq!(sent(), drafted, "sent again, it is the same draft");
        assert_eq!((drafted.routine.enabled, drafted.next_run_at_ms, drafted.auto_paused), (false, None, false));
        assert_eq!((routines(Some(name)), routines(None).len()), (routines(None), at + 1));
        let board = group.board(None);
        assert_eq!((board.unread_for_you, board.routines_attention), (1, Some(0)), "{name}");
        let BoardReply::Inbox { messages, .. } = group.call(None, BoardCall::Inbox).unwrap() else {
            panic!("expected the inbox")
        };
        let first = format!("Routine draft \"Morning\" (#{}) from @{name}: off until you turn it on.", drafted.id);
        assert_eq!(messages[0].body.lines().next(), Some(first.as_str()));
    }
    assert!(group.rt.paused().awake.is_empty());
    assert_eq!(["chief", "lead", "c1", "c2", "c3"].map(|name| group.waiting(name)), [0; 5]);

    for role in MemberRole::TAKING {
        let taking = member_on(&group.rt, &group.project, role.word(), role, "mock", None);
        at_its_terminal(&group.rt, &taking);
    }
    for name in ["chief"].into_iter().chain(MemberRole::TAKING.map(MemberRole::word)) {
        for call in [BoardCall::RoutineList, draft()] {
            let refused = group.call(Some(name), call);
            assert!(matches!(refused, Err(BoardError::NotAllowed(_))), "{name}: {refused:?}");
        }
    }
    assert!(matches!(group.call(None, draft()), Err(BoardError::NotAllowed(_))));
    assert_eq!(routines(None).len(), 3);
}

/// A Counsel's draft on demand is kept off and told so in the Inbox. The person runs it and changes it
/// over the host, and cannot turn it on.
#[tokio::test]
async fn a_routine_drafted_on_demand_is_the_persons_to_run() {
    let group = Group::new();
    let on_demand = cf_proto::RoutineSpec { schedule: cf_proto::RoutineSchedule::on_demand(), ..a_routine() };
    let kept = |reply: BoardReply| match reply {
        BoardReply::Routine { routine } => routine,
        other => panic!("expected a routine, got {other:?}"),
    };
    let drafted = kept(group.call(Some("c1"), BoardCall::RoutineDraft { routine: on_demand.clone() }).unwrap());
    let off = cf_proto::RoutineSpec { enabled: false, ..on_demand.clone() };
    assert_eq!((&drafted.routine, drafted.next_run_at_ms), (&off, None));
    let BoardReply::Inbox { messages, .. } = group.call(None, BoardCall::Inbox).unwrap() else {
        panic!("expected the inbox")
    };
    let id = drafted.id;
    let first = format!("Routine draft \"Morning\" (#{id}) from @c1: on demand, runs only when you press Run now.");
    assert_eq!(messages[0].body.lines().next(), Some(first.as_str()));

    for call in [
        BoardCall::RoutineSetEnabled { id, enabled: true },
        BoardCall::RoutineSave { id: Some(id), routine: on_demand.clone() },
        BoardCall::RoutinePreview { schedule: on_demand.schedule },
    ] {
        let refused = group.call(None, call);
        assert!(matches!(&refused, Err(BoardError::Refused(why)) if why.contains("on-demand")), "{refused:?}");
    }
    assert!(kept(group.call(None, BoardCall::RoutineRunNow { id }).unwrap()).running);
    assert!(group.turn("c3", Some(replies("Nothing broke."))).contains("What changed overnight?"));
    assert_eq!(group.board(None).unread_for_you, 1);
    let scheduled = kept(group.call(None, BoardCall::RoutineSave { id: Some(id), routine: a_routine() }).unwrap());
    assert!(scheduled.next_run_at_ms.is_some());
    assert_eq!(
        kept(group.call(None, BoardCall::RoutineSave { id: Some(id), routine: off.clone() }).unwrap()).routine,
        off
    );
}

fn json(of: &impl serde::Serialize) -> String {
    serde_json::to_string(of).unwrap()
}

/// A whole round over the host: each call is answered to whom it is for and refused to everybody
/// else, and what is written stays with the group, whatever another member reads.
#[tokio::test]
async fn a_round_is_shown_to_nobody_it_is_not_for() {
    use cf_proto::ConsensusCallKind::First;

    let g = Group::new();
    for name in ["c1", "c3"] {
        let body = format!("PRIVATE-TO-{name}");
        g.call(None, BoardCall::Say { to: name.to_owned(), body, task_id: None }).unwrap();
        g.turn(name, None);
    }
    let ask = || g.rt.handle(Some("rg-lead"), Some("p"), None, Some("op-ask"), asks(First, "Which store?"));
    let asked = ask().unwrap();
    assert_eq!(ask().unwrap(), asked, "sent again, it is the same round");
    assert_eq!(["c1", "c2", "c3", "chief"].map(|name| g.waiting(name)), [1, 1, 0, 0]);

    let (show, list) = (|| BoardCall::ConsensusShow { round: Some(1) }, || BoardCall::ConsensusList);
    let search = |query: &str| BoardCall::ConsensusSearch { query: Some(query.into()), before: None, limit: None };
    let skip = || BoardCall::ConsensusSkip { round: None, member: "c1".to_owned() };
    let now = || BoardCall::ConsensusSummarizeNow { round: None };
    let note = || BoardCall::ConsensusNote { title: "T".into(), question: "Q".into(), context: None };
    let close = || BoardCall::ConsensusClose { round: None, synthesis: None };
    let amend = || BoardCall::ConsensusAmend { round: None, body: "B".into() };
    let clarify = || BoardCall::ConsensusClarify { round: None, body: "Q".into() };
    let everyone = [None, Some("chief"), Some("lead"), Some("c1"), Some("c3")];
    for (call, may) in [
        (asks(First, "Mine?"), &[Some("lead")][..]),
        (amend(), &[Some("lead")]),
        (note(), &[Some("lead")]),
        (close(), &[Some("lead")]),
        (replies("Mine."), &[Some("c1")]),
        (clarify(), &[Some("c1")]),
        (skip(), &[None]),
        (now(), &[None]),
        (show(), &[None, Some("lead"), Some("c1")]),
        (list(), &[None, Some("lead"), Some("c1")]),
        (search("store"), &[None, Some("lead"), Some("c1")]),
    ] {
        for who in everyone.iter().filter(|who| !may.contains(who)) {
            let refused = g.call(*who, call.clone());
            assert!(matches!(refused, Err(BoardError::NotAllowed(_))), "{who:?} {call:?}: {refused:?}");
        }
    }

    assert!(g.turn("c1", Some(replies("POSITION-OF-c1"))).contains("Which store?"));
    for name in ["lead", "c2"] {
        for call in [show(), list()] {
            assert!(!json(&g.call(Some(name), call).unwrap()).contains("POSITION"), "{name} reads a sealed position");
        }
        let found = g.call(Some(name), search("POSITION")).unwrap();
        let none = BoardReply::ConsensusSearch { rounds: Vec::new(), total_matches: 0, has_more: false };
        assert_eq!(found, none, "{name} finds a sealed position");
    }
    let found = json(&g.call(None, search("POSITION")).unwrap());
    assert!(found.contains(r#""total_matches":1"#) && !found.contains("POSITION"), "{found}");
    assert_eq!(g.waiting("lead"), 0);
    let person = g.board(None).consensus.unwrap();
    assert!(json(&person).contains("POSITION-OF-c1"));

    g.turn("c2", Some(replies("POSITION-OF-c2")));
    assert_eq!(g.waiting("lead"), 1);
    let bundle = g.turn("lead", None);
    assert!(bundle.contains("POSITION-OF-c1") && bundle.contains("POSITION-OF-c2"), "{bundle}");

    // Taken in later, `c3` is told nothing of the round that ran without it.
    g.call(None, BoardCall::MemberConsensusSet { name: "c3".to_owned(), in_consensus: true }).unwrap();
    assert!(matches!(g.call(Some("c3"), show()), Err(BoardError::NotAllowed(_))));
    assert_eq!(g.call(Some("c3"), list()).unwrap(), BoardReply::ConsensusRounds { rounds: Vec::new() });
    let log = BoardCall::LogPage {
        task_id: None,
        before_id: None,
        limit: None,
        find: None,
        compact: false,
        message_id: None,
    };
    let of_c3 = g.call(Some("c3"), log.clone()).unwrap();
    for secret in ["POSITION", "Which store?", "PRIVATE-TO-c1"] {
        assert!(!json(&of_c3).contains(secret), "{secret}");
    }
    for name in ["lead", "c1", "c2"] {
        assert!(!json(&g.call(Some(name), log.clone()).unwrap()).contains("PRIVATE-TO-c3"), "{name}");
    }
    for name in ["chief", "lead", "c1", "c3"] {
        let board = g.board(Some(name));
        assert!(board.consensus.is_none() && !json(&board).contains("Which store?"), "{name}");
    }
    // The Coordinator reads no Counsel's conversation, and none reads the Coordinator's.
    for (reader, of) in [("lead", "c1"), ("lead", "c3"), ("c1", "lead"), ("c3", "lead"), ("chief", "lead")] {
        let history = BoardCall::History {
            message_id: None,
            of: Some(of.to_owned()),
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        };
        let refused = g.call(Some(reader), history);
        assert!(matches!(refused, Err(BoardError::Refused(_))), "{reader} of {of}: {refused:?}");
    }
}

/// A Counsel that read what a round asks of it and ends its turn without a reply is reminded once:
/// not by a harness that comes up, not by a turn about something else, and not while it waits for
/// the person's answer.
#[tokio::test]
async fn a_turn_that_ends_without_the_reply_is_reminded_of_it_once() {
    let g = Group::new();
    g.call(None, BoardCall::Say { to: "c1".to_owned(), body: "Look at this.".to_owned(), task_id: None }).unwrap();
    g.round(Some("lead"), asks(cf_proto::ConsensusCallKind::First, "Which store?"));
    assert_eq!((g.waiting("c1"), g.waiting("c2")), (2, 1));

    // Its harness comes up, it goes idle, and it has a turn about something else.
    g.reports("c1", ProgramState::Done);
    g.reports("c1", ProgramState::Idle);
    assert_eq!(g.turn("c1", None), "Look at this.");
    assert_eq!(g.waiting("c1"), 1, "the question still waits, and nothing beside it");

    assert!(g.turn("c1", None).contains("Which store?"));
    assert_eq!(g.waiting("c1"), 1);
    assert!(g.turn("c1", None).starts_with("Consensus round 1, "), "the reminder");
    assert_eq!(g.waiting("c1"), 0);
    g.reports("c1", ProgramState::Working);
    g.reports("c1", ProgramState::Done);
    assert_eq!(g.waiting("c1"), 0, "never a second time");

    g.turn("c2", Some(BoardCall::ConsensusClarify { round: None, body: "How many users?".to_owned() }));
    assert_eq!(g.waiting("c2"), 0, "it waits for the person");
}

/// What the person sends in the Coordinator's own terminal is a turn of the person's: the
/// Coordinator may follow up by itself once more. Nothing sent elsewhere is, no answer to what its
/// harness asks, and no Enter in an empty prompt.
#[cfg(unix)]
#[tokio::test]
async fn the_persons_turn_with_the_coordinator_lets_it_follow_up_again() {
    use cf_proto::ConsensusCallKind::{First, Followup};

    let g = Group::new();
    let asked_and_answered = |kind, question| {
        g.round(Some("lead"), asks(kind, question));
        for name in ["c1", "c2"] {
            g.turn(name, Some(replies("SQLite.")));
        }
    };
    asked_and_answered(First, "Which store?");
    let panes: Vec<_> = ["lead", "c1"]
        .map(|name| {
            let (pane_id, pane) = super::auto_answer::quiet_pane(&g.rt, g.tmp.path());
            g.live(name, |live| live.pane_id = pane_id.clone());
            (pane_id, pane)
        })
        .into_iter()
        .collect();
    let types = |of: usize, keys: &[u8]| g.rt.write_person_input(&panes[of].0, keys).unwrap();
    let follows_up = || asked_and_answered(Followup, "And backups?");
    let spent = || match g.call(Some("lead"), asks(Followup, "And backups?")) {
        Err(BoardError::Refused(why)) => why.contains("already followed up"),
        other => panic!("not refused: {other:?}"),
    };
    follows_up();
    assert!(spent());
    for keys in [&b"\r"[..], b"  ", b"\r", b"\x1b[13u"] {
        types(0, keys);
        assert!(spent(), "nothing is said with {keys:?}");
    }
    types(1, b"Go on");
    types(1, b"\r");
    types(0, b"Go on");
    assert!(spent(), "another terminal, and a line not entered yet");
    g.live("lead", |live| live.telling.status(0, Some(ProgramState::Blocked)));
    types(0, b"\r");
    assert!(spent(), "an answer to its harness");
    g.live("lead", |live| live.telling.status(0, Some(ProgramState::Idle)));
    types(0, b"\r");
    follows_up();
    assert!(spent());
    g.call(None, BoardCall::Say { to: "lead".to_owned(), body: "Once more.".to_owned(), task_id: None }).unwrap();
    follows_up();
}

/// The board holds the last rounds alone and says how many there are, with an old one that is active
/// now among them, as it stands; a search finds the others.
#[tokio::test]
async fn the_board_holds_the_last_rounds_and_a_search_finds_the_others() {
    use cf_proto::CONSENSUS_RECENT_ROUNDS_LIMIT;

    let g = Group::new();
    let note =
        |at: u32| BoardCall::ConsensusNote { title: format!("Topic {at}"), question: "Q?".into(), context: None };
    for at in 1..=12 {
        g.call(Some("lead"), note(at)).unwrap();
    }
    let held = || {
        let consensus = g.board(None).consensus.unwrap();
        assert_eq!((consensus.rounds.len(), consensus.total_rounds), (CONSENSUS_RECENT_ROUNDS_LIMIT, Some(12)));
        consensus.rounds
    };
    assert_eq!(held().iter().map(|round| round.number).collect::<Vec<_>>(), (3..=12).collect::<Vec<_>>());
    let start = BoardCall::ConsensusAsk {
        kind: cf_proto::ConsensusCallKind::First,
        round: Some(1),
        title: None,
        question: None,
        context: None,
        to: Vec::new(),
        parent: None,
        replace: false,
    };
    g.call(Some("lead"), start).unwrap();
    assert!(g.board(Some("lead")).consensus.is_none());
    assert!(g.board(Some("chief")).consensus.is_none());
    g.call(None, BoardCall::ProjectClose).unwrap();
    let rounds = held();
    assert_eq!((rounds[0].number, rounds[1].number), (1, 4));
    assert_eq!(rounds[0].participants[0].block_reason.as_deref(), Some("the project is paused"));

    // It only looks: the board goes on as it was, and a paused project is searched all the same.
    let search = |query: Option<&str>, before, limit| {
        let call = BoardCall::ConsensusSearch { query: query.map(str::to_owned), before, limit };
        match g.call(None, call).unwrap() {
            BoardReply::ConsensusSearch { rounds, total_matches, has_more } => {
                (rounds.into_iter().map(|round| round.number).collect::<Vec<_>>(), total_matches, has_more)
            }
            other => panic!("expected what was found, got {other:?}"),
        }
    };
    let change = g.board(None).change;
    assert_eq!(search(None, Some(4), Some(2)), (vec![3, 2], 12, true));
    assert_eq!(search(Some("#2"), None, None), (vec![2], 1, false));
    assert_eq!(search(Some("topic 11"), None, None), (vec![11], 1, false));
    assert_eq!(g.board(None).change, change);
}

/// Text the person left in a participant's prompt is shown to them as long as the reply is awaited,
/// also once nothing waits for the participant to read. The board says so as it begins and ends, and
/// not at each key.
#[cfg(unix)]
#[tokio::test]
async fn a_draft_left_in_a_participants_prompt_is_shown_after_it_read_the_question() {
    use cf_proto::ConsensusParticipantLiveState as Live;

    let g = Group::new();
    g.round(Some("lead"), asks(cf_proto::ConsensusCallKind::First, "Which store?"));
    let (pane_id, _pane) = super::auto_answer::quiet_pane(&g.rt, g.tmp.path());
    g.live("c1", |live| live.pane_id = pane_id.clone());
    let types = |keys: &[u8]| g.rt.write_person_input(&pane_id, keys).unwrap();
    let state = || {
        let rounds = g.board(None).consensus.unwrap().rounds;
        rounds[0].participants.iter().find(|part| part.member == "c1").unwrap().live_state
    };
    let change = || g.board(None).change;
    g.turn("c1", None);
    g.turn("c1", None);
    assert_eq!((g.waiting("c1"), state()), (0, Live::Idle), "the question and its reminder are read");
    let read = change();
    types(b"w");
    let drafted = change();
    assert!(drafted > read);
    assert_eq!(state(), Live::UnsentDraft);
    types(b"a");
    types(b"\x7f");
    assert_eq!((change(), state()), (drafted, Live::UnsentDraft));
    types(b"\x7f");
    assert!(change() > drafted);
    assert_eq!(state(), Live::Idle);
    types(b"wait");
    types(b"\r");
    assert_eq!(state(), Live::Idle, "sent");
    types(b"w");
    g.call(Some("c1"), replies("SQLite.")).unwrap();
    assert_eq!(state(), Live::Answered);
}

/// The mock harness, keeping what each terminal is told of its place in the group: beside its agent,
/// and for the board's tools.
#[derive(Default)]
struct Places(std::sync::Mutex<Vec<[Option<String>; 2]>>);

impl Harness for Places {
    fn id(&self) -> &'static str {
        "mock"
    }

    fn meta(&self) -> cf_harness::HarnessMeta {
        cf_harness::HarnessMeta { id: "mock", ..cf_harness::Claude.meta() }
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        let place = |env: &[(String, String)]| {
            env.iter().find(|(name, _)| name == "CF4_CONSENSUS").map(|(_, place)| place.clone())
        };
        let tools = member.mcp.expect("the board's tools");
        self.0.lock().unwrap().push([place(member.agent_env), place(&tools.env)]);
        MockHarness("mock").launch(member)
    }
}

/// A Counsel's terminal is started with its place in the group, and, taken in or out while it runs,
/// is started again on its own conversation once at rest. Back to what it was, it is left alone.
#[tokio::test]
async fn a_terminal_has_the_tools_of_its_place() {
    let tmp = tempfile::tempdir().unwrap();
    let places = Arc::new(Places::default());
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), vec![places.clone()]);
    let p = project_with_chief(&rt, tmp.path(), "p");
    for call in [counsel("lead", true, false), counsel("c1", false, true), counsel("c2", false, false)] {
        rt.handle(None, Some("p"), None, None, call).unwrap();
    }
    for (name, place) in [("lead", Some("coordinator")), ("c1", Some("participant")), ("c2", None), ("chief", None)] {
        let member = rt.board.ledger().member_by_name(p.id, name).unwrap().unwrap();
        rt.try_start(&member, PaneKey::own(member.id), None, &lifecycle::ConvCheck::Unchecked).unwrap();
        let told = places.0.lock().unwrap().pop().unwrap();
        assert_eq!(told, [place, place].map(|place| place.map(str::to_owned)), "{name}");
    }

    let c2 = rt.board.ledger().member_by_name(p.id, "c2").unwrap().unwrap();
    at_its_terminal(&rt, &c2);
    let key = PaneKey::own(c2.id);
    rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().seat = MemberRole::Counsel.into();
    let starts_again = |in_consensus| {
        let call = BoardCall::MemberConsensusSet { name: "c2".to_owned(), in_consensus };
        let member = shown(rt.handle(None, Some("p"), None, None, call).unwrap());
        assert_eq!(member.in_consensus, in_consensus);
        rt.slots()[&key].change_at_rest
    };
    assert!(!starts_again(true), "its conversation is not kept");
    starts_again(false);
    rt.board.ledger().conversation_set(c2.id, None, "mock", "s-1", NOW).unwrap();
    assert!(starts_again(true));
    assert!(!starts_again(false));
}
