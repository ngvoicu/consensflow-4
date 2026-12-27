//! The person's Default Team, saved, followed and applied, and several members hired at once. What
//! becomes of the tasks a changed member began is in `begun_tasks`.

use cf_proto::board::MemberSpec;
use cf_proto::{TaskState, TeamSlot};

use super::*;

const WORKERS: TeamSlot = TeamSlot { role: MemberRole::Worker, tier: Tier::Standard };
const TESTERS: TeamSlot = TeamSlot { role: MemberRole::Tester, tier: Tier::Standard };

/// A runtime whose harnesses `mock` and `other` are of the test, beside Claude Code's.
fn two_harnesses(tmp: &Path) -> Arc<BoardRuntime> {
    let harnesses: Vec<Arc<dyn Harness>> =
        vec![Arc::new(MockHarness("mock")), Arc::new(MockHarness("other")), Arc::new(cf_harness::Claude)];
    make_runtime_with(tmp, Arc::new(ManualClock::at(NOW)), harnesses)
}

fn on(slot: TeamSlot, harness: &str) -> MemberSpec {
    MemberSpec {
        name: String::new(),
        role: slot.role,
        harness: harness.to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        tier: Some(slot.tier),
        is_consensus_coordinator: false,
        in_consensus: false,
    }
}

fn save(expected: Option<&str>, members: &[MemberSpec]) -> BoardCall {
    BoardCall::DefaultTeamSet { expected_revision: expected.map(str::to_owned), members: members.to_vec() }
}

/// The new revision, and the projects whose teams were changed.
fn saved(rt: &Arc<BoardRuntime>, expected: Option<&str>, members: &[MemberSpec]) -> (String, Vec<String>) {
    match rt.handle(None, None, None, None, save(expected, members)).unwrap() {
        BoardReply::DefaultTeamSaved { revision, updated_projects, .. } => (revision, updated_projects),
        reply => panic!("{reply:?}"),
    }
}

fn revision(rt: &Arc<BoardRuntime>) -> Option<String> {
    match rt.handle(None, None, None, None, BoardCall::DefaultTeamGet).unwrap() {
        BoardReply::DefaultTeam { members, revision } => {
            assert_eq!(members.is_some(), revision.is_some());
            revision
        }
        reply => panic!("{reply:?}"),
    }
}

fn applied(rt: &Arc<BoardRuntime>, slots: Option<&[TeamSlot]>) -> Result<Vec<String>, BoardError> {
    let slots = slots.map(<[TeamSlot]>::to_vec);
    named(rt.handle(None, Some("p"), None, None, BoardCall::TeamApplyDefault { slots })?)
}

fn hired(rt: &Arc<BoardRuntime>, members: &[MemberSpec]) -> Result<Vec<String>, BoardError> {
    named(rt.handle(None, Some("p"), None, None, BoardCall::MembersAdd { members: members.to_vec() })?)
}

fn named(reply: BoardReply) -> Result<Vec<String>, BoardError> {
    match reply {
        BoardReply::Members { members } => Ok(members.into_iter().map(|member| member.name).collect()),
        reply => panic!("{reply:?}"),
    }
}

/// The team of `project`, its Chief left out: each `name harness`, in the order they joined.
fn team(rt: &BoardRuntime, project: &cf_ledger::Project) -> Vec<String> {
    let members = rt.board.ledger().members(project.id).unwrap().into_iter().filter(|one| !one.standing());
    members.map(|one| format!("{} {}", one.name, one.harness)).collect()
}

pub(super) fn differing(rt: &Arc<BoardRuntime>, pass: Option<&str>, project: &str) -> Vec<TeamSlot> {
    match rt.handle(pass, Some(project), None, None, BoardCall::Show { tasks: None }).unwrap() {
        BoardReply::Board { board } => board.default_team_differing,
        reply => panic!("{reply:?}"),
    }
}

/// A task that waits in `slot`'s line of `project`.
fn waiting(rt: &BoardRuntime, project: &cf_ledger::Project, slot: TeamSlot) -> i64 {
    let ledger = rt.board.ledger();
    let task = ledger.task_add(project.id, "Wait", "Wait.", 2).unwrap();
    let route = cf_ledger::Route { role: slot.role, tier: slot.tier, asked: None };
    ledger.task_set_route(task.id, Some(route)).unwrap();
    ledger.task_line_up(task.id, 3).unwrap();
    task.id
}

fn state(rt: &BoardRuntime, task: i64) -> TaskState {
    rt.board.ledger().task(task).unwrap().unwrap().state
}

/// No team member, the Chief included, reads or changes the Default Team or hires by it.
#[tokio::test]
async fn the_default_team_and_hiring_several_are_the_persons_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    for (name, role) in [("chief", MemberRole::Chief), ("counsel", MemberRole::Counsel)] {
        let member = member_on(&rt, &p, name, role, "mock", None);
        let grant = issue_grant(&rt, &member, None, name);
        for call in [
            BoardCall::DefaultTeamGet,
            save(None, &[]),
            BoardCall::TeamApplyDefault { slots: None },
            BoardCall::MembersAdd { members: Vec::new() },
        ] {
            let tried = rt.handle(Some(&grant), Some("p"), None, None, call.clone());
            assert!(
                matches!(&tried, Err(BoardError::NotAllowed(why)) if why.starts_with("only the person may ")),
                "{name} {call:?}: {tried:?}"
            );
        }
    }
}

/// The first Default Team saved, one with no members too, changes no project. A later save changes
/// each slot that was as the one before had it, whatever its project's state, and no slot that was
/// changed by hand, until that is the same again. Nothing begins in a closed or archived project.
#[tokio::test]
async fn a_save_changes_the_slots_that_follow_and_the_first_one_none() {
    for first in [Vec::new(), vec![on(WORKERS, "mock")]] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = two_harnesses(tmp.path());
        let ledger = rt.board.ledger();
        let slugs = ["open", "closed", "stopped", "archived", "own"];
        let projects = slugs.map(|slug| project_with_chief(&rt, tmp.path(), slug));
        let [open, closed, stopped, archived, own] = &projects;
        for project in &projects {
            for spec in &first {
                member_on(&rt, project, "w1", spec.role, &spec.harness, None);
            }
        }
        member_on(&rt, own, "mine", MemberRole::Worker, "other", None);
        for one in ledger.members(stopped.id).unwrap() {
            ledger.member_set_stopped(one.id, true).unwrap();
        }
        rt.set_paused(closed.id, true);
        rt.set_paused(archived.id, true);
        ledger.project_set_archived(archived.id, Some(5)).unwrap();
        let tasks = [open, closed, archived].map(|project| waiting(&rt, project, TESTERS));
        let for_a_stopped_worker = waiting(&rt, stopped, WORKERS);
        let before = projects.each_ref().map(|project| team(&rt, project));

        assert_eq!(revision(&rt), None);
        let (one, changed) = saved(&rt, None, &first);
        assert_eq!((changed, revision(&rt)), (Vec::new(), Some(one.clone())));
        assert_eq!(projects.each_ref().map(|project| team(&rt, project)), before);
        assert_eq!(differing(&rt, None, "own"), [WORKERS]);

        // The same again changes nothing.
        assert_eq!(saved(&rt, Some(&one), &first), (one.clone(), Vec::new()));

        let now = [on(WORKERS, "other"), on(TESTERS, "mock")];
        let (two, changed) = saved(&rt, Some(&one), &now);
        assert_eq!(changed, slugs, "the tester's slot follows in each of them");
        for project in [open, closed, stopped, archived] {
            assert_eq!(team(&rt, project), ["w1 other", "t1 mock"], "{}", project.slug);
            assert_eq!(differing(&rt, None, &project.slug), [], "{}", project.slug);
        }
        let kept = [before[4].clone(), vec!["t1 mock".to_owned()]].concat();
        assert_eq!(team(&rt, own), kept);
        assert_eq!(tasks.map(|task| state(&rt, task)), [TaskState::Queued, TaskState::Lined, TaskState::Lined]);
        // A member the person stopped stays stopped, on what it runs on now; one just hired is not.
        let given = if first.is_empty() { TaskState::Queued } else { TaskState::Lined };
        assert_eq!(state(&rt, for_a_stopped_worker), given);

        // The same as the Default Team again by hand, it follows again; one taken off does not.
        for name in kept.iter().filter_map(|one| one.split(' ').next()).filter(|&name| name != "mine" && name != "t1") {
            rt.handle(None, Some("own"), None, None, BoardCall::MemberRemove { name: name.into() }).unwrap();
        }
        rt.handle(None, Some("open"), None, None, BoardCall::MemberRemove { name: "w1".into() }).unwrap();
        assert_eq!((differing(&rt, None, "own"), differing(&rt, None, "open")), (Vec::new(), vec![WORKERS]));
        let (_, changed) = saved(&rt, Some(&two), &[on(WORKERS, "mock"), on(TESTERS, "mock")]);
        assert_eq!(changed, ["closed", "stopped", "archived", "own"]);
        assert_eq!(
            (team(&rt, own), team(&rt, open)),
            (vec!["mine mock".into(), "t1 mock".into()], vec!["t1 mock".into()])
        );

        rt.handle(None, Some("closed"), None, None, BoardCall::ProjectResume).unwrap();
        assert_eq!([1, 2].map(|at| state(&rt, tasks[at])), [TaskState::Queued, TaskState::Lined]);
    }
}

/// A save made from a Default Team that is no longer the one saved is refused, and changes nothing;
/// one made again by its own `op_id` is answered as it was, and made once.
#[tokio::test]
async fn a_save_from_another_revision_is_refused_and_one_sent_twice_is_made_once() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = two_harnesses(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let refused = |expected: Option<&str>| {
        let why = rt.handle(None, None, None, None, save(expected, &[on(WORKERS, "other")])).unwrap_err();
        assert_eq!((why.code(), why.to_string().contains("was changed since you opened it")), ("refused", true));
    };
    refused(Some("never-saved"));
    let (first, _) = saved(&rt, None, &[]);
    refused(None);
    refused(Some("another"));
    assert_eq!((revision(&rt), team(&rt, &p)), (Some(first.clone()), Vec::new()));

    let again = save(Some(&first), &[on(WORKERS, "other")]);
    let replies = [(), ()].map(|()| rt.handle(None, None, None, Some("op-1"), again.clone()).unwrap());
    assert_eq!(replies[0], replies[1]);
    assert_eq!(team(&rt, &p), ["w1 other"]);
    refused(Some(&first));
}

/// A member taken off with its slot leaves nothing behind; the one that holds a task stays, on what
/// is wanted, whichever of them ran on that before.
#[tokio::test]
async fn a_slot_made_smaller_keeps_the_member_that_holds_a_task() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = two_harnesses(tmp.path());
    let ledger = rt.board.ledger();
    let p = project_with_chief(&rt, tmp.path(), "p");
    let idle = member_on(&rt, &p, "idle", MemberRole::Worker, "other", None);
    let busy = member_on(&rt, &p, "busy", MemberRole::Worker, "mock", None);
    routed_task_on(&rt, &p, &busy);
    let grant = issue_grant(&rt, &idle, None, "idle");
    let (first, _) = saved(&rt, None, &[on(WORKERS, "other"), on(WORKERS, "mock")]);
    let (_, changed) = saved(&rt, Some(&first), &[on(WORKERS, "other")]);
    assert_eq!((changed, team(&rt, &p)), (vec!["p".to_owned()], vec!["busy other".to_owned()]));
    assert!(ledger.run_grant_lookup(&grant).unwrap().unwrap().revoked_at_ms.is_some());
    assert!(!rt.slots().keys().any(|key| key.member == idle.id));
}

/// Everything that stands in the way of a save, in every project, is named in its one refusal, and
/// nothing at all is changed: not the Default Team, not a project with nothing in the way.
#[tokio::test]
async fn a_save_refused_names_all_in_its_way_and_changes_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = two_harnesses(tmp.path());
    let ledger = rt.board.ledger();
    let projects =
        ["lined", "done", "guarded", "left", "unproven", "free"].map(|slug| project_with_chief(&rt, tmp.path(), slug));
    let teams = projects
        .each_ref()
        .map(|project| ["a", "b"].map(|name| member_on(&rt, project, name, MemberRole::Worker, "mock", None)));
    let mut tasks = Vec::new();
    for (project, members, to) in
        [(&projects[0], &teams[0], TaskState::Lined), (&projects[1], &teams[1], TaskState::Done)]
    {
        for member in members {
            let task = routed_task_on(&rt, project, member).task.unwrap();
            ledger.task_set_state(task, to, 4).unwrap();
            tasks.push(task);
        }
    }
    let guard = StopGuard { pane_id: "p-old".into(), run_gen: 99, state: StopState::EndUnconfirmed };
    for (project, [member, _], slot) in [
        (&projects[2], &teams[2], TerminalSlot { stop_guard: Some(guard), ..Default::default() }),
        (&projects[3], &teams[3], TerminalSlot { ends_unconfirmed: true, ..Default::default() }),
        (&projects[4], &teams[4], TerminalSlot::default()),
    ] {
        let key = routed_task_on(&rt, project, member);
        let evidence = cf_ledger::BlockEvidence {
            kind: cf_ledger::RefusalKind::Usage,
            heading: "limit",
            at_ms: NOW,
            provider_reset_ms: None,
        };
        ledger.member_block_record(member.id, key.task, &evidence).unwrap();
        rt.slots().insert(key, slot);
        if project.slug == "unproven" {
            let (task_id, pane_id) = (key.task, "p-older".to_owned());
            let run = cf_ledger::StopRun {
                member_id: member.id,
                task_id,
                pane_id,
                run_gen: 98,
                host_open: ledger.host_open(),
            };
            ledger.protect_stop(&run).unwrap();
        }
    }
    let first = saved(&rt, None, &[on(WORKERS, "mock"), on(WORKERS, "mock")]).0;
    let rows = || projects.each_ref().map(|project| ledger.all_members_in_project(project.id).unwrap());
    let before = rows();

    let tried = rt.handle(None, None, None, None, save(Some(&first), &[on(WORKERS, "other")])).unwrap_err();
    let holds =
        |slug: &str, task: i64| format!("- {slug}: @b (standard worker) would be taken off and still holds T-{task}");
    let unconfirmed = |slug: &str| {
        format!("- {slug}: @a (standard worker) is blocked, and its last terminal is not confirmed to have stopped")
    };
    let all = [
        "the Default Team is not saved, and no project is changed. In the way:".to_owned(),
        holds("lined", tasks[1]),
        holds("done", tasks[3]),
        unconfirmed("guarded"),
        unconfirmed("left"),
        unconfirmed("unproven"),
    ];
    assert_eq!(tried.to_string().lines().collect::<Vec<_>>(), all);
    assert_eq!((rows(), revision(&rt)), (before.clone(), Some(first.clone())));

    // The same of one project alone, as the Default Team is applied to it.
    let apply = BoardCall::TeamApplyDefault { slots: None };
    saved(&rt, Some(&first), &[on(WORKERS, "mock"), on(WORKERS, "mock"), on(TESTERS, "mock")]);
    let t1 = ledger.member_by_name(projects[1].id, "t1").unwrap().unwrap();
    rt.handle(
        None,
        Some("done"),
        None,
        None,
        BoardCall::MemberChange {
            name: "b".into(),
            new_name: None,
            harness: "other".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
        },
    )
    .unwrap();
    let third = member_on(&rt, &projects[1], "c", MemberRole::Worker, "mock", None);
    let holds_too = routed_task_on(&rt, &projects[1], &third).task.unwrap();
    let kept = rows();
    let tried = rt.handle(None, Some("done"), None, None, apply).unwrap_err().to_string();
    assert!(tried.starts_with("the Default Team is not applied, and no project is changed."), "{tried}");
    assert!(tried.contains("@b") && tried.contains(&format!("T-{}", tasks[3])) && !tried.contains("@a"), "{tried}");
    assert!(!tried.contains(&format!("T-{holds_too}")) && !t1.left, "{tried}");
    assert_eq!(rows(), kept);
}

/// The Default Team put in place of one slot, or of all that differ, and refused where none is saved
/// or for a role that is not in it.
#[tokio::test]
async fn the_default_team_is_applied_to_a_slot_or_to_all_that_differ() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = two_harnesses(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    member_on(&rt, &p, "mine", MemberRole::Worker, "mock", None);
    let r1 = member_on(&rt, &p, "r1", MemberRole::Reviewer, "mock", None);
    let task = waiting(&rt, &p, TESTERS);
    let none = applied(&rt, None).unwrap_err().to_string();
    assert!(none.contains("no Default Team is saved"), "{none}");

    let members = [on(WORKERS, "other"), on(WORKERS, "other"), on(TESTERS, "mock")];
    let (first, _) = saved(&rt, None, &members);
    assert_eq!(differing(&rt, None, "p"), [WORKERS, TeamSlot { role: MemberRole::Reviewer, ..WORKERS }, TESTERS]);
    let chief = TeamSlot { role: MemberRole::Chief, ..WORKERS };
    assert_eq!(applied(&rt, Some(&[WORKERS, chief])).unwrap_err().code(), "refused");
    assert_eq!(applied(&rt, Some(&[WORKERS])).unwrap(), ["mine", "w1"]);
    assert_eq!(team(&rt, &p), ["mine other", "r1 mock", "w1 other"]);
    assert_eq!(applied(&rt, Some(&[WORKERS])).unwrap(), Vec::<String>::new(), "it is the same already");

    assert_eq!(applied(&rt, None).unwrap(), ["t1"]);
    assert_eq!(
        (team(&rt, &p), differing(&rt, None, "p")),
        (vec!["mine other".into(), "w1 other".into(), "t1 mock".into()], Vec::new())
    );
    assert!(rt.board.ledger().member(r1.id).unwrap().unwrap().left);
    assert_eq!((state(&rt, task), revision(&rt)), (TaskState::Queued, Some(first)));
}

/// A harness whose arguments may pick its model and effort, and of whose models no list is read.
struct Picks;

impl Harness for Picks {
    fn id(&self) -> &'static str {
        "picks"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        MockHarness("picks").launch(member)
    }

    fn pick_flags(&self) -> cf_harness::pick::PickFlags {
        cf_harness::pick::PickFlags { model: &["--model"], effort: &["--effort"], ..Default::default() }
    }
}

/// A model and an effort picked in a member's arguments are the ones it runs on: the same slot,
/// though the Default Team has them picked from a list, or Project settings saves the member as it
/// is shown there, with a new name.
#[tokio::test]
async fn a_slot_follows_whichever_way_its_model_and_effort_are_given() {
    let words = |line: &str| line.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let in_args = MemberSpec { args: words("--model opus --keep --effort high"), ..on(WORKERS, "picks") };
    let picked = MemberSpec {
        model: Some("opus".into()),
        effort: Some("high".into()),
        args: words("--keep"),
        ..on(WORKERS, "picks")
    };
    for (first, second) in [(&in_args, &picked), (&picked, &in_args)] {
        let tmp = tempfile::tempdir().unwrap();
        let harnesses: Vec<Arc<dyn Harness>> = vec![Arc::new(Picks), Arc::new(MockHarness("mock"))];
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), harnesses);
        let p = project_with_chief(&rt, tmp.path(), "p");
        let same = || {
            assert_eq!(differing(&rt, None, "p"), []);
            assert_eq!(applied(&rt, None).unwrap(), Vec::<String>::new());
        };
        let (none, _) = saved(&rt, None, &[]);
        let (one, changed) = saved(&rt, Some(&none), std::slice::from_ref(first));
        assert_eq!((changed, team(&rt, &p)), (vec!["p".to_owned()], vec!["w1 picks".to_owned()]));
        same();
        let (two, changed) = saved(&rt, Some(&one), std::slice::from_ref(second));
        assert_eq!(changed, Vec::<String>::new(), "it is the same team");
        same();

        let BoardReply::Board { board } =
            rt.handle(None, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap()
        else {
            panic!("expected the board")
        };
        let shown = board.members.into_iter().find(|member| member.name == "w1").unwrap();
        assert_eq!((&shown.model, &shown.effort, &shown.args), (&picked.model, &picked.effort, &picked.args));
        let renamed = BoardCall::MemberChange {
            name: shown.name,
            new_name: Some("renamed".into()),
            harness: shown.harness,
            model: shown.model,
            effort: shown.effort,
            read: None,
            args: shown.args,
        };
        rt.handle(None, Some("p"), None, None, renamed).unwrap();
        same();
        let (_, changed) = saved(&rt, Some(&two), &[on(WORKERS, "mock")]);
        assert_eq!((changed, team(&rt, &p)), (vec!["p".to_owned()], vec!["renamed mock".to_owned()]));
    }
}

/// Which slots differ is the person's to see. A Default Team that cannot be read is said as it is
/// opened, saved or applied, stays as it is, and hides no project's board.
#[tokio::test]
async fn a_default_team_that_cannot_be_read_hides_no_board() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let grant = issue_grant(&rt, &chief, None, "chief");
    saved(&rt, None, &[on(WORKERS, "mock")]);
    assert_eq!((differing(&rt, None, "p"), differing(&rt, Some(&grant), "p")), (vec![WORKERS], Vec::new()));
    let store = rusqlite::Connection::open(&db).unwrap();
    store.execute("UPDATE app_settings SET value = 'not json' WHERE key = 'default_team'", []).unwrap();
    assert_eq!(differing(&rt, None, "p"), []);
    for (project, call) in [
        (None, BoardCall::DefaultTeamGet),
        (None, save(None, &[])),
        (Some("p"), BoardCall::TeamApplyDefault { slots: None }),
    ] {
        let why = rt.handle(None, project, None, None, call.clone()).unwrap_err().to_string();
        assert!(why.contains("app_settings.default_team"), "{call:?}: {why}");
    }
}

/// Each member of a Default Team is checked with its harness as it is saved, before the board's
/// turn; one saved already is kept, whatever its list says now.
#[cfg(unix)]
#[tokio::test]
async fn a_default_team_is_checked_with_its_harnesses_as_it_is_saved() {
    let tmp = tempfile::tempdir().unwrap();
    let marker = tmp.path().join("list-read");
    let adapter = Arc::new(super::sessions::ListedHarness { marker: marker.clone(), turn: Default::default() });
    let harnesses: Vec<Arc<dyn Harness>> = vec![adapter.clone(), Arc::new(cf_harness::Claude)];
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), harnesses);
    adapter.turn.set(rt.turn.clone()).unwrap();
    project_of(&rt, tmp.path(), "p");
    let listed = |model: &str| MemberSpec { model: Some(model.into()), ..on(WORKERS, "listed") };
    let resumes = MemberSpec { args: vec!["--resume".into(), "x".into()], ..on(WORKERS, "claude") };
    let chief = MemberSpec { role: MemberRole::Chief, ..on(WORKERS, "claude") };
    for (member, why) in [
        (listed("unknown"), "standard worker: "),
        (listed("unknown"), "lists no model unknown"),
        (on(WORKERS, "nowhere"), "standard worker: no harness is named \"nowhere\""),
        (resumes, "standard worker: a member of the Default Team cannot name a conversation: --resume x"),
        (chief, "not of the Chief or Counsel"),
    ] {
        let tried = rt.handle(None, None, None, None, save(None, &[member])).unwrap_err().to_string();
        assert!(tried.contains(why), "{tried}");
    }
    let many = rt.handle(None, None, None, None, save(None, &vec![on(WORKERS, "claude"); 6])).unwrap_err();
    assert!(many.to_string().contains("at most 5"), "{many}");
    assert_eq!(revision(&rt), None);

    let (first, _) = saved(&rt, None, &[listed("m-listed")]);
    std::fs::remove_file(&marker).unwrap();
    let (second, _) = saved(&rt, Some(&first), &[listed("m-listed"), listed("m-listed")]);
    assert!(!marker.exists(), "kept without a read of its list");
    let more = rt.handle(None, None, None, None, save(Some(&second), &[listed("m-listed"), listed("gone")]));
    assert!(more.is_err_and(|why| why.to_string().contains("lists no model gone")) && marker.exists());
    std::fs::remove_file(&marker).unwrap();
    assert_eq!(applied(&rt, None).unwrap(), ["w1", "w2"]);
    assert_eq!(differing(&rt, None, "p"), []);
    assert!(marker.exists(), "applied, it is checked again");
    std::fs::remove_file(&marker).unwrap();
    assert_eq!(hired(&rt, &[MemberSpec { tier: Some(Tier::Light), ..listed("m-listed") }]).unwrap(), ["w3"]);
    assert!(marker.exists(), "read, and before the turn, as the adapter checks");
}

/// Several members hired by one call: all of them or none, the unnamed ones named by their role with
/// no name a former member had, and what waits in line given once they are all there.
#[tokio::test]
async fn several_members_are_hired_at_once_or_not_at_all() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = two_harnesses(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    rt.handle(None, Some("p"), None, None, BoardCall::MemberRemove { name: "w1".into() }).unwrap();
    let tasks = [(); 2].map(|()| waiting(&rt, &p, WORKERS));

    let worker = on(WORKERS, "mock");
    let as_named = |name: &str| MemberSpec { name: name.into(), ..worker.clone() };
    for (bad, why) in [
        (on(WORKERS, "nowhere"), "no harness is named"),
        (as_named("Bad Name"), "name"),
        (MemberSpec { role: MemberRole::Counsel, tier: None, ..worker.clone() }, "are added on their own"),
        (MemberSpec { role: MemberRole::Advisor, ..worker.clone() }, "merged into `architect`"),
    ] {
        let tried = hired(&rt, &[worker.clone(), bad]).unwrap_err().to_string();
        assert!(tried.contains(why), "{tried}");
        assert_eq!((team(&rt, &p), tasks.map(|task| state(&rt, task))), (Vec::new(), [TaskState::Lined; 2]));
    }
    assert!(hired(&rt, &vec![worker.clone(); 6]).is_err());

    let call = BoardCall::MembersAdd { members: vec![worker.clone(), as_named("w2"), worker.clone()] };
    let replies = [(), ()].map(|()| rt.handle(None, Some("p"), None, Some("op-1"), call.clone()).unwrap());
    assert_eq!(replies[0], replies[1]);
    assert_eq!(team(&rt, &p), ["w3 mock", "w2 mock", "w4 mock"]);
    let holders = tasks.map(|task| rt.board.ledger().task(task).unwrap().unwrap().assignee);
    let ids: Vec<_> = rt.board.ledger().members(p.id).unwrap().iter().map(|member| Some(member.id)).collect();
    assert_eq!(holders, [ids[1], ids[2]], "one to each, none left waiting");
}
