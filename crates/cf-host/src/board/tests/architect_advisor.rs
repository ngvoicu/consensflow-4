//! The single Architect / Advisor role through the host (`T-1479`;
//! `.specs/orchestration-efficiency/audit-oe-01-02.md` §A.3): the retired `advisor` word refused
//! on every direct frame with nothing made, while a reply saved with it replays; a layout-44
//! store of both old roles reopened with every seat, state, hold and route word as it was; and
//! differing `architect` / `advisor` rules held apart, never leaked, and resolved by each of the
//! four choices, held work then given out in its order.

use cf_ledger::{HeldWhy, NewMember, Party, Refusal, RefusalCoverage, RefusalKind, Route};
use cf_proto::board::{parse_label, task_label, MemberSpec};
use cf_proto::{RoleRules, RulesConflictChoice, SlotWait, TaskState, GLOBAL_RULES_BLOCK_MAX_BYTES};
use serde_json::json;

use super::*;

const MERGED: &str =
    "the `advisor` role has been merged into `architect` (Architect / Advisor): use `architect` instead";

/// `call` as a client may still write it on the wire, `edit`ed to name the retired word.
fn frame(call: &BoardCall, edit: impl FnOnce(&mut serde_json::Value)) -> BoardCall {
    let mut wire = serde_json::to_value(call).unwrap();
    edit(&mut wire);
    let framed: BoardCall = serde_json::from_value(wire).unwrap();
    assert!(serde_json::to_string(&framed).unwrap().contains("\"advisor\""), "{framed:?}");
    framed
}

/// A seat as the ledger keeps it: an earlier build's `advisor` among them. A backup holds no
/// tier and no roles of its own.
fn seat(
    rt: &BoardRuntime,
    project: &cf_ledger::Project,
    name: &str,
    role: MemberRole,
    tier: Tier,
    backup_of: Option<i64>,
) -> cf_ledger::Member {
    rt.board
        .ledger()
        .member_add(
            &NewMember {
                project_id: project.id,
                name,
                role,
                harness: "mock",
                model: None,
                effort: None,
                model_name: None,
                args: &[],
                pass: &format!("p-{}-{name}", project.slug),
                tier: backup_of.is_none().then_some(tier),
                roles: if backup_of.is_some() { &[] } else { std::slice::from_ref(&role) },
                backup_of,
            },
            1,
        )
        .unwrap()
}

/// A task in `state`, routed to `route` and held by `assignee`, as an earlier build left it.
fn task_as_left(
    rt: &BoardRuntime,
    project: &cf_ledger::Project,
    title: &str,
    route: Option<Route>,
    assignee: Option<i64>,
    state: TaskState,
) -> i64 {
    let ledger = rt.board.ledger();
    let task = ledger.task_add(project.id, title, "As it was.", 2).unwrap();
    ledger.task_set_route(task.id, route).unwrap();
    ledger.task_set_assignee(task.id, assignee, 3).unwrap();
    if state == TaskState::Lined {
        ledger.task_line_up(task.id, 3).unwrap();
    } else {
        ledger.task_set_state(task.id, state, 3).unwrap();
    }
    task.id
}

/// What the board holds: its projects, each with its members and tasks, and the rules.
fn made(rt: &BoardRuntime) -> (Vec<(String, usize, usize)>, cf_ledger::GlobalRulesState) {
    let ledger = rt.board.ledger();
    let projects = ledger
        .projects()
        .unwrap()
        .iter()
        .map(|p| (p.slug.clone(), ledger.members(p.id).unwrap().len(), ledger.tasks(p.id).unwrap().len()))
        .collect();
    (projects, ledger.global_rules_state().unwrap())
}

fn advisor_route(tier: Tier) -> Option<Route> {
    Some(Route { role: MemberRole::Advisor, tier: Some(tier), asked: None })
}

/// Every surface a role is written on refuses `advisor` with where its work went, before anything
/// is made: a project's primary and backup, a hire, a task by role, by name and after another,
/// and the global rules. A reply saved with the old word before still replays for its own
/// `op_id`, and `@advisor` stays a handle like any other.
#[tokio::test]
async fn architect_advisor_retired_word_is_refused_on_every_frame_while_saved_replies_replay() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let ar1 = seat(&rt, &p, "ar1", MemberRole::Architect, Tier::Standard, None);
    let route = Some(Route { role: MemberRole::Architect, tier: Some(Tier::Standard), asked: None });
    let first = task_as_left(&rt, &p, "First", route, Some(ar1.id), TaskState::Working);
    let dir = tmp.path().join("p2");
    std::fs::create_dir_all(&dir).unwrap();

    let start = BoardCall::ProjectStart {
        dir: dir.to_string_lossy().into_owned(),
        name: Some("p2".to_owned()),
        members: vec![
            spec("chief", MemberRole::Chief, "mock"),
            MemberSpec { tier: Some(Tier::Standard), ..spec("ar1", MemberRole::Architect, "mock") },
            MemberSpec { backup_of: Some("ar1".to_owned()), ..spec("ar1-b", MemberRole::Architect, "mock") },
        ],
        specs: None,
    };
    let hire = |name: &str, tier| BoardCall::MemberAdd {
        name: name.to_owned(),
        role: MemberRole::Architect,
        tier: Some(tier),
        harness: "mock".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
    };
    let task = |assignee: Option<&str>, tier: Option<Tier>, after: Option<String>| BoardCall::TaskNew {
        title: "Compare".to_owned(),
        brief: "Compare both and recommend one.".to_owned(),
        assignee: assignee.map(str::to_owned),
        tier,
        role: Some(MemberRole::Architect),
        needs: None,
        after,
        for_feature: None,
        checks: None,
        blind: false,
    };
    let rules = BoardCall::GlobalRulesSet {
        all: None,
        roles: vec![RoleRules { role: MemberRole::Architect, text: "Stay read-only.".to_owned() }],
    };
    let role_word = |w: &mut serde_json::Value| w["role"] = json!("advisor");
    let frames = [
        (None, frame(&start, |w| w["members"][1]["role"] = json!("advisor"))),
        (None, frame(&start, |w| w["members"][2]["role"] = json!("advisor"))),
        (Some("p"), frame(&hire("ad1", Tier::Standard), role_word)),
        (Some("p"), frame(&task(None, Some(Tier::Standard), None), role_word)),
        (Some("p"), frame(&task(Some("ar1"), None, None), role_word)),
        (Some("p"), frame(&task(None, None, Some(task_label(first))), role_word)),
        (None, frame(&rules, |w| w["roles"][0]["role"] = json!("advisor"))),
        (None, frame(&rules, |w| w["roles"][0] = json!({"role": "advisor", "text": ""}))),
    ];
    let before = made(&rt);
    for (n, (project, call)) in frames.into_iter().enumerate() {
        let refused = rt.handle(None, project, None, Some(&format!("op-retired-{n}")), call.clone()).unwrap_err();
        assert_eq!(refused.to_string(), MERGED, "{call:?}");
        assert_eq!(made(&rt), before, "{call:?} made something");
    }
    assert!(rt.board.ledger().project_by_slug("p2").unwrap().is_none());

    // A reply saved for a task by role before the merge holds the old word: it is given again,
    // as saved, for its own op_id, and nothing is made; the same call anew is refused.
    let legacy = frame(&task(None, Some(Tier::Standard), None), role_word);
    let view = rt.board.task_view(&rt.board.ledger().task(first).unwrap().unwrap()).unwrap();
    let saved =
        serde_json::to_string(&BoardReply::Task { task: view }).unwrap().replace("\"architect\"", "\"advisor\"");
    let digest = dispatch::request_digest(Some("p"), &legacy);
    rt.board.ledger().operation_receipt_put("person", "op-saved", &digest, &saved, NOW).unwrap();
    let BoardReply::Task { task: replayed } =
        rt.handle(None, Some("p"), None, Some("op-saved"), legacy.clone()).unwrap()
    else {
        panic!("expected the saved task");
    };
    assert_eq!(replayed.routed.map(|route| route.role), Some(MemberRole::Advisor));
    assert_eq!(replayed.assignee_role, Some(MemberRole::Advisor));
    assert_eq!(made(&rt), before);
    let fresh = rt.handle(None, Some("p"), None, Some("op-fresh"), legacy).unwrap_err();
    assert_eq!(fresh.to_string(), MERGED);

    // `@advisor` is a name: an Architect / Advisor of that name is hired and given work by name.
    let named = hire("advisor", Tier::Complex);
    let BoardReply::Member { member } = rt.handle(None, Some("p"), None, Some("op-named"), named).unwrap() else {
        panic!("expected the member");
    };
    assert_eq!((member.name.as_str(), member.role, member.stored_role), ("advisor", MemberRole::Architect, None));
    let BoardReply::Task { task: given } =
        rt.handle(None, Some("p"), None, Some("op-to-advisor"), task(Some("advisor"), None, None)).unwrap()
    else {
        panic!("expected the task");
    };
    assert_eq!(given.assignee.as_deref(), Some("advisor"));
    let stored = rt.board.ledger().member_by_name(p.id, "advisor").unwrap().unwrap();
    assert_eq!(stored.role, MemberRole::Architect);
}

/// A store an earlier build left on layout 44, both old roles in it: eight primaries in one tier
/// (five a slot holds; one stopped), a primary of each with its own backup, one that left, and
/// `advisor` routes in every task state, one held and one moved to its backup. Opened again by
/// the host, nothing is redistributed or rewritten, before or after the board gives out work:
/// each task keeps its holder, state, hold or move and its stored route word, each seat its
/// stored role and backup by ID, shown as the Architect / Advisor with where it came from.
/// Pooled, the over-full tier keeps its seats but takes no more, an omitted tier is refused where
/// two are held, a task named to an old Advisor as `architect` is its own, a continuation follows
/// its source's runner, a new route is stored as `architect`, and an old one given out keeps
/// `advisor`.
#[tokio::test]
async fn architect_advisor_layout_44_store_of_both_old_roles_reopens_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let mut standard = Vec::new();
    for name in ["ad1", "ad2", "ad3", "ad4"] {
        standard.push(seat(&rt, &p, name, MemberRole::Advisor, Tier::Standard, None));
    }
    for name in ["ar1", "ar2", "ar3", "ar4"] {
        standard.push(seat(&rt, &p, name, MemberRole::Architect, Tier::Standard, None));
    }
    let [ad1, ad2, ad3, ad4, ar1, ar2, ar3, ar4] = standard.try_into().unwrap();
    let ledger = rt.board.ledger();
    ledger.member_set_stopped(ad2.id, true).unwrap();
    let ad1_b = seat(&rt, &p, "ad1-b", MemberRole::Advisor, Tier::Standard, Some(ad1.id));
    let ar1_b = seat(&rt, &p, "ar1-b", MemberRole::Architect, Tier::Standard, Some(ar1.id));
    let ad5 = seat(&rt, &p, "ad5", MemberRole::Advisor, Tier::Complex, None);
    let gone = seat(&rt, &p, "ad6", MemberRole::Advisor, Tier::Complex, None);
    ledger.member_leave(gone.id, 4).unwrap();

    let std_route = advisor_route(Tier::Standard);
    let tasks = [
        ("queued", task_as_left(&rt, &p, "Queued", std_route, Some(ad1.id), TaskState::Queued)),
        ("working", task_as_left(&rt, &p, "Working", std_route, Some(ar2.id), TaskState::Working)),
        ("waiting", task_as_left(&rt, &p, "Waiting", std_route, Some(ad3.id), TaskState::Waiting)),
        ("done", task_as_left(&rt, &p, "Done", std_route, Some(ad4.id), TaskState::Done)),
        ("finished", task_as_left(&rt, &p, "Finished", std_route, Some(ar3.id), TaskState::Finished)),
        ("cancelled", task_as_left(&rt, &p, "Cancelled", std_route, None, TaskState::Cancelled)),
        ("backlog", task_as_left(&rt, &p, "Backlog", std_route, None, TaskState::Backlog)),
        ("checked", task_as_left(&rt, &p, "Checked", std_route, Some(ar3.id), TaskState::Checked)),
        ("reopened", task_as_left(&rt, &p, "Reopened", std_route, Some(ad3.id), TaskState::Reopened)),
        ("named lined", task_as_left(&rt, &p, "Named", None, Some(ad1.id), TaskState::Lined)),
        ("held", task_as_left(&rt, &p, "Held", std_route, Some(ad4.id), TaskState::Working)),
        ("moved", task_as_left(&rt, &p, "Moved", std_route, Some(ad1_b.id), TaskState::Queued)),
    ];
    let task_of = |what: &str| tasks.iter().find(|(name, _)| *name == what).unwrap().1;
    // Held for a usage limit with no backup to take it; the moved one is its backup's now, as
    // the board recorded the move.
    let held = Refusal {
        member_id: ad4.id,
        task_id: Some(task_of("held")),
        kind: RefusalKind::Usage,
        heading: "Usage limit reached".to_owned(),
        at_ms: 5,
        provider_reset_ms: None,
        coverage: RefusalCoverage::Held(HeldWhy::NoBackup),
        to_member_id: None,
        told: false,
        stage_id: None,
    };
    ledger.refusal_record(&held).unwrap();
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO refusals (member_id, task_id, kind, heading, at_ms, coverage, to_member_id, moved_by)
             VALUES (?1, ?2, 'usage', 'Usage limit reached', 5, 'moved', ?3, NULL)",
            [ad1.id, task_of("moved"), ad1_b.id],
        )
        .unwrap();
    let as_left: Vec<_> = tasks.iter().map(|(_, id)| ledger.task(*id).unwrap().unwrap()).collect();
    let refusals_left: Vec<_> = tasks.iter().map(|(_, id)| ledger.task_refusal(*id).unwrap()).collect();
    drop(rt);

    // Opened again.
    let (rt, _) = file_runtime(tmp.path());
    let ledger = rt.board.ledger();
    for (left, (what, id)) in as_left.iter().zip(&tasks) {
        let now = ledger.task(*id).unwrap().unwrap();
        assert_eq!(
            (now.state, now.assignee, now.route, now.first_given_to),
            (left.state, left.assignee, left.route, left.first_given_to),
            "{what}"
        );
    }
    let refusals_now: Vec<_> = tasks.iter().map(|(_, id)| ledger.task_refusal(*id).unwrap()).collect();
    assert_eq!(refusals_now, refusals_left);
    assert!(ledger.task_held(task_of("held")).unwrap());
    let moved = ledger.task_refusal(task_of("moved")).unwrap().unwrap();
    assert_eq!(
        (moved.member_id, moved.coverage, moved.to_member_id),
        (ad1.id, RefusalCoverage::Moved(Party::Board), Some(ad1_b.id))
    );
    for (seat, role, backup_of) in [
        (&ad1, MemberRole::Advisor, None),
        (&ar1, MemberRole::Architect, None),
        (&ad1_b, MemberRole::Advisor, Some(ad1.id)),
        (&ar1_b, MemberRole::Architect, Some(ar1.id)),
        (&gone, MemberRole::Advisor, None),
    ] {
        let now = ledger.member(seat.id).unwrap().unwrap();
        assert_eq!((now.name.as_str(), now.role, now.backup_of), (seat.name.as_str(), role, backup_of));
    }

    // The person's board: one role, with where each seat and route came from, never a role of its own.
    let BoardReply::Board { board } = rt.handle(None, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap()
    else {
        panic!("expected the board");
    };
    let shown = |name: &str| board.members.iter().find(|member| member.name == name).unwrap();
    for (name, stored) in [("ad1", Some(MemberRole::Advisor)), ("ar1", None), ("ad1-b", Some(MemberRole::Advisor))] {
        assert_eq!((shown(name).role, shown(name).stored_role), (MemberRole::Architect, stored), "{name}");
    }
    assert_eq!(shown("ad1-b").backup_of.as_deref(), Some("ad1"));
    assert_eq!(shown("ar1-b").backup_of.as_deref(), Some("ar1"));
    assert!(board.members.iter().all(|member| member.role != MemberRole::Advisor), "{:?}", board.members);
    let queued = board.tasks.iter().find(|task| task.title == "Queued").unwrap();
    let routed = queued.routed.unwrap();
    assert_eq!((routed.role, routed.stored_role), (MemberRole::Architect, Some(MemberRole::Advisor)));
    assert_eq!(queued.assignee_role, Some(MemberRole::Architect));

    // Eight primaries in standard (a stopped one among them) stay; a ninth is refused, a move back
    // into the full tier too, while a save of the tier a seat has, and a move out of it, are allowed.
    let hire = BoardCall::MemberAdd {
        name: "ar9".to_owned(),
        role: MemberRole::Architect,
        tier: Some(Tier::Standard),
        harness: "mock".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
    };
    let full = rt.handle(None, Some("p"), None, Some("op-hire"), hire.clone()).unwrap_err();
    assert_eq!(full.code(), "slot-taken", "{full}");
    let tier = |name: &str, tier| BoardCall::MemberTier { name: name.to_owned(), tier };
    rt.handle(None, Some("p"), None, Some("op-same-tier"), tier("ad2", Tier::Standard)).unwrap();
    rt.handle(None, Some("p"), None, Some("op-tier-out"), tier("ar4", Tier::Light)).unwrap();
    let back = rt.handle(None, Some("p"), None, Some("op-tier-back"), tier("ar4", Tier::Standard)).unwrap_err();
    assert_eq!(back.code(), "slot-taken", "{back}");
    assert_eq!(ledger.member(ad2.id).unwrap().unwrap().role, MemberRole::Advisor);
    // An edit of a seat there is allowed, and so is a departure; seven still take no more.
    let edit = BoardCall::MemberChange {
        name: "ad2".to_owned(),
        new_name: None,
        harness: "mock".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: vec!["--quiet".to_owned()],
    };
    rt.handle(None, Some("p"), None, Some("op-edit"), edit).unwrap();
    assert_eq!(ledger.member(ad2.id).unwrap().unwrap().role, MemberRole::Advisor);
    let leave = BoardCall::MemberRemove { name: "ad2".to_owned(), handover_to: None };
    rt.handle(None, Some("p"), None, Some("op-leave"), leave).unwrap();
    let still = rt.handle(None, Some("p"), None, Some("op-hire-7"), hire.clone()).unwrap_err();
    assert_eq!(still.code(), "slot-taken", "{still}");

    // Pooled over three tiers now: a task by role with no tier is refused; one by tier is stored
    // as `architect`, though the seat it goes to was added as `advisor`.
    let as_architect = |title: &str, tier, assignee: Option<&str>, after: Option<String>| BoardCall::TaskNew {
        title: title.to_owned(),
        brief: "Compare.".to_owned(),
        assignee: assignee.map(str::to_owned),
        tier,
        role: Some(MemberRole::Architect),
        needs: None,
        after,
        for_feature: None,
        checks: None,
        blind: false,
    };
    let by_role = |title: &str, tier| as_architect(title, tier, None, None);
    let ambiguous = rt.handle(None, Some("p"), None, Some("op-no-tier"), by_role("No tier", None)).unwrap_err();
    assert!(ambiguous.to_string().contains("name the tier too"), "{ambiguous}");
    let BoardReply::Task { task } =
        rt.handle(None, Some("p"), None, Some("op-complex"), by_role("Complex", Some(Tier::Complex))).unwrap()
    else {
        panic!("expected the task");
    };
    assert_eq!(task.assignee.as_deref(), Some(ad5.name.as_str()));
    assert_eq!(ledger.member(ad5.id).unwrap().unwrap().role, MemberRole::Advisor);
    let new_route = ledger.task(parse_label('T', &task.id).unwrap()).unwrap().unwrap().route;
    assert_eq!(new_route, Some(Route { role: MemberRole::Architect, tier: Some(Tier::Complex), asked: None }));

    // An old route waiting in line is given to the pool's free seat and keeps its stored word.
    let lined = task_as_left(&rt, &p, "Lined", advisor_route(Tier::Light), None, TaskState::Lined);
    assert!(rt.board.give_project_in_line(p.id).unwrap());
    let given = ledger.task(lined).unwrap().unwrap();
    assert_eq!((given.state, given.assignee), (TaskState::Queued, Some(ar4.id)));
    assert_eq!(given.route, advisor_route(Tier::Light));

    // Named to an old Advisor as `architect`, it is that seat's; one after an old route follows
    // whoever ran its source.
    let named = as_architect("Named as architect", None, Some("ad3"), None);
    let BoardReply::Task { task } = rt.handle(None, Some("p"), None, Some("op-named"), named).unwrap() else {
        panic!("expected the task");
    };
    assert_eq!(task.assignee.as_deref(), Some("ad3"));
    let after = as_architect("After", None, None, Some(task_label(task_of("working"))));
    let BoardReply::Task { task } = rt.handle(None, Some("p"), None, Some("op-after"), after).unwrap() else {
        panic!("expected the task");
    };
    assert_eq!(task.assignee.as_deref(), Some("ar2"));

    // After all the board gave out, nothing it held before moved.
    for (left, (what, id)) in as_left.iter().zip(&tasks) {
        let now = ledger.task(*id).unwrap().unwrap();
        assert_eq!((now.assignee, now.route), (left.assignee, left.route), "{what}");
    }
    let refusals_now: Vec<_> = tasks.iter().map(|(_, id)| ledger.task_refusal(*id).unwrap()).collect();
    assert_eq!(refusals_now, refusals_left);
}

/// Differing `architect` and `advisor` blocks of the most a block holds, each with a marker:
/// read whole by the person alone; edits of `architect` and new Architect / Advisor work refused
/// with words that hold neither; no reply to the Chief or the person outside the rules holds
/// either; work in line for the role held in its order with its needs. Stale, oversize and
/// repeated resolves change nothing; each of the four choices resolves it, and the first gives
/// the held work out in line order, the rest staying where their needs or the slot keep them.
#[tokio::test]
async fn architect_advisor_rules_conflict_is_held_unleaked_and_resolved_by_each_choice() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let chief = rt.board.ledger().chief(p.id).unwrap().unwrap();
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 1, NOW).unwrap();
    let ar1 = seat(&rt, &p, "ar1", MemberRole::Architect, Tier::Complex, None);
    let ad1 = seat(&rt, &p, "ad1", MemberRole::Advisor, Tier::Standard, None);
    let running = task_as_left(&rt, &p, "Running", advisor_route(Tier::Standard), Some(ad1.id), TaskState::Working);
    let first = task_as_left(&rt, &p, "First in line", advisor_route(Tier::Complex), None, TaskState::Lined);
    let second = task_as_left(&rt, &p, "Second in line", advisor_route(Tier::Complex), None, TaskState::Lined);
    let needing = task_as_left(&rt, &p, "Needs running", advisor_route(Tier::Complex), None, TaskState::Lined);
    rt.board.ledger().task_dependencies_add(needing, &[running]).unwrap();

    let block = |marker: &str, fill: &str| {
        let text = format!("{marker} {}", fill.repeat(GLOBAL_RULES_BLOCK_MAX_BYTES));
        text[..GLOBAL_RULES_BLOCK_MAX_BYTES].to_owned()
    };
    let (arch, adv) = (block("ARCH-PRIVATE-7f3", "a"), block("ADV-PRIVATE-9c1", "b"));
    let leaks = |said: &str| ["ARCH-PRIVATE-7f3", "ADV-PRIVATE-9c1"].iter().any(|marker| said.contains(marker));
    let conflict_of = |arch: &str, adv: &str| {
        rt.board
            .ledger()
            .global_rules_patch_state(
                None,
                &[
                    RoleRules { role: MemberRole::Architect, text: arch.to_owned() },
                    RoleRules { role: MemberRole::Advisor, text: adv.to_owned() },
                ],
            )
            .unwrap()
            .architect_conflict
            .unwrap()
            .token
    };
    let token = conflict_of(&arch, &adv);
    let get = |pass: Option<&str>| rt.handle(pass, None, None, None, BoardCall::GlobalRulesGet);

    // The person reads both whole; a member reads neither.
    let BoardReply::GlobalRules { settings, .. } = get(None).unwrap() else { panic!("expected the rules") };
    let conflict = settings.architect_conflict.clone().unwrap();
    assert_eq!((conflict.architect.as_str(), conflict.architect_bytes), (arch.as_str(), 2_500));
    assert_eq!((conflict.advisor.as_str(), conflict.advisor_bytes), (adv.as_str(), 2_500));
    assert_eq!(settings.rules.for_role(MemberRole::Architect), ("", ""));
    let members_get = get(Some("rg-chief")).unwrap_err();
    assert!(matches!(members_get, BoardError::NotAllowed(_)) && !leaks(&members_get.to_string()), "{members_get}");

    // Edits of `architect` and new work for the role are refused in words that hold neither block;
    // another role's block is still edited.
    let state = || rt.board.ledger().global_rules_state().unwrap();
    let before = state();
    let edit = |text: &str| BoardCall::GlobalRulesSet {
        all: None,
        roles: vec![RoleRules { role: MemberRole::Architect, text: text.to_owned() }],
    };
    for (n, call) in [edit("Mine."), edit("")].into_iter().enumerate() {
        let refused = rt.handle(None, None, None, Some(&format!("op-edit-{n}")), call).unwrap_err();
        assert_eq!(refused.to_string(), cf_engine::ARCHITECT_RULES_CONFLICT_EDIT_REFUSAL);
    }
    assert_eq!(state(), before);
    let worker = BoardCall::GlobalRulesSet {
        all: None,
        roles: vec![RoleRules { role: MemberRole::Worker, text: "Run the tests.".to_owned() }],
    };
    let BoardReply::GlobalRules { settings, .. } = rt.handle(None, None, None, Some("op-worker"), worker).unwrap()
    else {
        panic!("expected the rules");
    };
    assert_eq!(settings.architect_conflict.map(|c| c.token), Some(token.clone()));
    let tasks_before = rt.board.ledger().tasks(p.id).unwrap().len();
    let new_task = |assignee: Option<&str>, tier| BoardCall::TaskNew {
        title: "New".to_owned(),
        brief: "Compare.".to_owned(),
        assignee: assignee.map(str::to_owned),
        tier,
        role: Some(MemberRole::Architect),
        needs: None,
        after: None,
        for_feature: None,
        checks: None,
        blind: false,
    };
    for (n, call) in [new_task(None, Some(Tier::Complex)), new_task(Some("ad1"), None)].into_iter().enumerate() {
        let refused = rt.handle(None, Some("p"), None, Some(&format!("op-new-{n}")), call).unwrap_err();
        assert_eq!(refused.to_string(), cf_engine::ARCHITECT_RULES_CONFLICT_TASK_REFUSAL);
    }
    assert_eq!(rt.board.ledger().tasks(p.id).unwrap().len(), tasks_before);

    // The boards hold neither block; the work in line waits for the conflict, in its order, and
    // the one with a need still waits on its need first.
    for pass in [None, Some("rg-chief")] {
        let reply = rt.handle(pass, Some("p"), None, None, BoardCall::Show { tasks: None }).unwrap();
        assert!(!leaks(&serde_json::to_string(&reply).unwrap()), "{pass:?}");
        let BoardReply::Board { board } = reply else { panic!("expected the board") };
        let shown = |title: &str| board.tasks.iter().find(|task| task.title == title).unwrap();
        for title in ["First in line", "Second in line"] {
            let task = shown(title);
            assert_eq!((task.state, task.slot_wait.as_ref()), (TaskState::Lined, Some(&SlotWait::RulesConflict)));
        }
        let needing = shown("Needs running");
        assert_eq!((needing.state, needing.slot_wait.as_ref()), (TaskState::Lined, None));
        assert_eq!(needing.needs, Some(vec![task_label(running)]));
    }
    assert!(!rt.board.give_project_in_line(p.id).unwrap());

    // Stale, oversize and member resolves change nothing.
    let resolve = |choice, token: &str| BoardCall::GlobalRulesResolve { choice, expected_token: token.to_owned() };
    let oversize = RulesConflictChoice::Replace { text: "x".repeat(GLOBAL_RULES_BLOCK_MAX_BYTES + 1) };
    let before = state();
    for (n, (pass, call)) in [
        (None, resolve(RulesConflictChoice::KeepArchitect, "stale")),
        (None, resolve(oversize, &token)),
        (Some("rg-chief"), resolve(RulesConflictChoice::Clear, &token)),
    ]
    .into_iter()
    .enumerate()
    {
        let refused = rt.handle(pass, None, None, Some(&format!("op-bad-{n}")), call).unwrap_err();
        assert!(!leaks(&refused.to_string()), "{refused}");
    }
    assert_eq!(state(), before);
    assert_eq!(rt.board.ledger().task(first).unwrap().unwrap().state, TaskState::Lined);

    // Kept: the architect block; the first in line goes to the free seat, the second waits for
    // it, and the one with a need waits on its need. A second resolve finds none to resolve.
    let BoardReply::GlobalRules { settings, .. } =
        rt.handle(None, None, None, Some("op-keep"), resolve(RulesConflictChoice::KeepArchitect, &token)).unwrap()
    else {
        panic!("expected the rules");
    };
    assert_eq!(settings.architect_conflict, None);
    assert_eq!(settings.rules.for_role(MemberRole::Architect).1, arch);
    let archive = settings.architect_archive.unwrap();
    assert_eq!((archive.architect.as_str(), archive.advisor.as_str()), (arch.as_str(), adv.as_str()));
    let ledger = rt.board.ledger();
    let given = ledger.task(first).unwrap().unwrap();
    assert_eq!((given.state, given.assignee), (TaskState::Queued, Some(ar1.id)));
    assert_eq!(given.route, advisor_route(Tier::Complex));
    for waiting in [second, needing] {
        let task = ledger.task(waiting).unwrap().unwrap();
        assert_eq!((task.state, task.assignee), (TaskState::Lined, None));
    }
    let again = rt.handle(None, None, None, Some("op-again"), resolve(RulesConflictChoice::KeepArchitect, &token));
    assert!(again.unwrap_err().to_string().contains("no unresolved"));

    // Each other choice, on a conflict of its own.
    for (n, (choice, kept)) in [
        (RulesConflictChoice::KeepAdvisor, "Advise only."),
        (RulesConflictChoice::Replace { text: "  One for both.\r\n".to_owned() }, "One for both."),
        (RulesConflictChoice::Clear, ""),
    ]
    .into_iter()
    .enumerate()
    {
        let fresh_tmp = tempfile::tempdir().unwrap();
        let fresh_rt = make_runtime(fresh_tmp.path(), Arc::new(ManualClock::at(NOW)));
        let token = fresh_rt
            .board
            .ledger()
            .global_rules_patch_state(
                None,
                &[
                    RoleRules { role: MemberRole::Architect, text: "Design first.".to_owned() },
                    RoleRules { role: MemberRole::Advisor, text: "Advise only.".to_owned() },
                ],
            )
            .unwrap()
            .architect_conflict
            .unwrap()
            .token;
        let BoardReply::GlobalRules { settings, .. } =
            fresh_rt.handle(None, None, None, Some(&format!("op-choice-{n}")), resolve(choice, &token)).unwrap()
        else {
            panic!("expected the rules");
        };
        assert_eq!((settings.architect_conflict, settings.rules.for_role(MemberRole::Architect).1), (None, kept));
        let archive = settings.architect_archive.unwrap();
        assert_eq!((archive.architect.as_str(), archive.advisor.as_str()), ("Design first.", "Advise only."));
        // Read again: what was archived is never given again.
        let BoardReply::GlobalRules { settings: read, .. } =
            fresh_rt.handle(None, None, None, None, BoardCall::GlobalRulesGet).unwrap()
        else {
            panic!("expected the rules");
        };
        assert_eq!((read.architect_conflict, read.architect_origin), (None, None));
        assert_eq!(read.rules.for_role(MemberRole::Architect).1, kept);
    }
}
