//! Shared board calls and fixtures for the Image Designer and Video Designer tests.

use cf_ledger::DefaultMember;
use cf_proto::board::MemberSpec;
use cf_proto::{ModelChoice, ModelListing, TeamSlot};

use super::*;

/// A runtime with each harness a host has, and the Chief's, `mock`, which generates neither images nor videos.
pub(super) fn every_harness(tmp: &Path) -> Arc<BoardRuntime> {
    let mut harnesses = cf_harness::all();
    harnesses.push(Arc::new(NamedHarness("mock")));
    make_runtime_with(tmp, Arc::new(ManualClock::at(NOW)), harnesses)
}

pub(super) fn in_role(name: &str, role: MemberRole, harness: &str) -> MemberSpec {
    MemberSpec { tier: Some(Tier::Standard), ..spec(name, role, harness) }
}

/// Pick the model `m-1` and effort `high` from a listing on this member’s harness.
pub(super) fn with_model(rt: &BoardRuntime, member: MemberSpec) -> MemberSpec {
    let mut model = ModelChoice::new("m-1", "m-1");
    model.efforts.push("high".into());
    let (_, read) = rt.models.read(&member.harness, true, || ModelListing::read(vec![model], NOW as i64, "test"));
    MemberSpec { model: Some("m-1".into()), effort: Some("high".into()), read, ..member }
}

pub(super) fn start(dir: &Path, name: &str, designer: MemberSpec) -> BoardCall {
    std::fs::create_dir_all(dir).unwrap();
    BoardCall::ProjectStart {
        sessions: Vec::new(),
        dir: dir.to_string_lossy().into_owned(),
        name: Some(name.into()),
        members: vec![spec("chief", MemberRole::Chief, "mock"), designer],
        specs: None,
    }
}

pub(super) fn hire(member: MemberSpec) -> BoardCall {
    BoardCall::MemberAdd {
        session_id: None,
        name: member.name,
        role: member.role,
        tier: member.tier,
        harness: member.harness,
        model: member.model,
        effort: member.effort,
        read: member.read,
        args: member.args,
        is_consensus_coordinator: false,
        in_consensus: false,
    }
}

pub(super) fn change(member: MemberSpec) -> BoardCall {
    BoardCall::MemberChange {
        name: member.name,
        new_name: None,
        harness: member.harness,
        model: member.model,
        effort: member.effort,
        read: member.read,
        args: member.args,
    }
}

pub(super) fn save(rt: &BoardRuntime, members: Vec<MemberSpec>) -> BoardCall {
    let saved = rt.board.ledger().default_team().unwrap();
    BoardCall::DefaultTeamSet { expected_revision: saved.map(|team| team.revision()), members }
}

/// Simulate a saved Default Team that predates the current capability checks.
pub(super) fn save_as_before(rt: &BoardRuntime, slots: &[(TeamSlot, &str)]) {
    let member = |&(slot, harness): &(TeamSlot, &str)| DefaultMember {
        role: slot.role,
        tier: slot.tier,
        harness: harness.into(),
        model: None,
        model_name: None,
        effort: None,
        args: Vec::new(),
    };
    let team = cf_ledger::DefaultTeam::new(slots.iter().map(member).collect()).unwrap();
    rt.board.ledger().default_team_set(&team).unwrap();
}

/// What `call` in the project `p` is refused with.
pub(super) fn refused(rt: &Arc<BoardRuntime>, call: BoardCall) -> String {
    match rt.handle(None, Some("p"), None, None, call) {
        Err(BoardError::Refused(why)) => why,
        other => panic!("{other:?}"),
    }
}

/// The team of the project `project`, its Chief left out: each its name, harness, model and effort.
pub(super) fn team(rt: &BoardRuntime, project: i64) -> Vec<(String, String, Option<String>, Option<String>)> {
    let members = rt.board.ledger().members(project).unwrap().into_iter().filter(|one| !one.standing());
    members.map(|one| (one.name, one.harness, one.model, one.effort)).collect()
}

pub(super) fn on(
    name: &str,
    harness: &str,
    runs: Option<(&str, &str)>,
) -> (String, String, Option<String>, Option<String>) {
    let (model, effort) = runs.unzip();
    (name.into(), harness.into(), model.map(str::to_owned), effort.map(str::to_owned))
}

/// Only the Chief and Counsel may switch, even when the destination supports the role.
pub(super) fn check_switch_refused(name: &str, role: MemberRole, harness: &str) {
    let tmp = tempfile::tempdir().unwrap();
    let rt = every_harness(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    member_on(&rt, &p, name, role, harness, None);
    let switch = |harness: &str| BoardCall::MemberSwitch {
        name: name.into(),
        harness: harness.into(),
        model: None,
        effort: None,
        read: None,
        now: true,
        skip_history: false,
    };
    let calls = cf_harness::all().into_iter().map(|one| switch(one.id()));
    for call in calls.chain([BoardCall::MemberSwitchNow { name: name.into() }]) {
        let why = refused(&rt, call);
        assert!(why.starts_with("only the Chief or Counsel is switched"), "{why}");
    }
    assert_eq!(team(&rt, p.id), [on(name, harness, None)]);
}
