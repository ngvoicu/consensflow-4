//! The person's rules in each member's role brief: briefs unchanged while there are none, the
//! standing seats of one thread told when its rules change, a task's terminal left as it runs and
//! the next one launched with them, the Default rules saved for new threads alone, and no member
//! that reads or changes either. A new session in a terminal briefed at launch is given the brief as it
//! is now, said to replace the launch's, and before a turn that comes first is told to read it
//! (`T-1136`); a save that fails leaves every terminal as it was (T-443 #1, #2).

use super::team_news::{started_again, turn_starts, KeptHarness};
use super::*;

use cf_proto::{GlobalRules, MessageKind, RoleRules};

/// A standing seat's running terminal, launched with the brief as the board briefs it now (its
/// harness carrying it into each session it begins), having read or not.
fn seat(rt: &BoardRuntime, p: &cf_ledger::Project, member: &cf_ledger::Member, grant: &str, has_read: bool) {
    rt.board.ledger().run_grant_issue(grant, member.id, None, 1, 10_000).unwrap();
    let mut live = dummy_live_pane(grant, grant, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    live.has_read = has_read;
    live.supports_mcp = rt.harness_supports_mcp(&member.harness);
    live.brief_revision = fnv1a_64(brief_now(rt, member).as_bytes());
    live.launch_revision = live.brief_revision;
    live.team_told = Some(rt.roster_of(p.id, member));
    rt.slots().insert(PaneKey::own(member.id), TerminalSlot { live: Some(live), ..Default::default() });
}

fn live<T>(rt: &BoardRuntime, key: PaneKey, look: impl FnOnce(&mut LivePane) -> T) -> T {
    look(rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap())
}

fn blocks(roles: &[(MemberRole, &str)]) -> Vec<RoleRules> {
    roles.iter().map(|(role, text)| RoleRules { role: *role, text: (*text).to_owned() }).collect()
}

/// The rules a call answers with, and who was told of them.
fn rules_answered(rt: &Arc<BoardRuntime>, project: Option<&str>, op: Option<&str>, call: BoardCall) -> Answered {
    match rt.handle(None, project, None, op, call).unwrap() {
        BoardReply::GlobalRules { settings, notified } => {
            assert_eq!(settings.block_max_bytes, 2_500);
            assert_eq!(settings.built_in, Some(text::built_in_role_prompts()));
            (settings, notified)
        }
        other => panic!("expected GlobalRules, got {other:?}"),
    }
}

type Answered = (cf_proto::GlobalRulesView, Vec<String>);

fn thread_rules(rt: &Arc<BoardRuntime>, slug: &str) -> cf_proto::GlobalRulesView {
    let (settings, notified) = rules_answered(rt, Some(slug), None, BoardCall::ThreadRulesGet);
    assert!(notified.is_empty());
    settings
}

/// The save that changes these blocks of the rules of the thread `p`, and sends the rest as it is now.
fn set_call(rt: &Arc<BoardRuntime>, all: Option<&str>, roles: &[(MemberRole, &str)]) -> BoardCall {
    let cf_proto::GlobalRulesView { mut rules, revision, .. } = thread_rules(rt, "p");
    if let Some(all) = all {
        rules.all = all.to_owned();
    }
    rules.roles.retain(|kept| roles.iter().all(|(role, _)| *role != kept.role));
    rules.roles.extend(blocks(roles));
    save_call(revision, rules)
}

fn save_call(expected_revision: Option<String>, rules: GlobalRules) -> BoardCall {
    let GlobalRules { all, roles, consensus_coordinator } = rules;
    BoardCall::ThreadRulesSet { expected_revision, all, roles, consensus_coordinator }
}

/// The person saves these blocks for the thread `p` (with `op` as its `op_id`): what is kept, and who
/// was told.
fn set_rules(
    rt: &Arc<BoardRuntime>,
    op: Option<&str>,
    all: Option<&str>,
    roles: &[(MemberRole, &str)],
) -> (GlobalRules, Vec<String>) {
    let (settings, notified) = rules_answered(rt, Some("p"), op, set_call(rt, all, roles));
    (settings.rules, notified)
}

fn default_call(all: Option<&str>, roles: &[(MemberRole, &str)]) -> BoardCall {
    BoardCall::GlobalRulesSet { all: all.map(str::to_owned), roles: blocks(roles), consensus_coordinator: None }
}

/// The board's unread notes to `member`.
fn notes_to(rt: &BoardRuntime, member: &cf_ledger::Member) -> Vec<String> {
    rt.board
        .ledger()
        .unread_for_member(member.id)
        .unwrap()
        .into_iter()
        .filter(|m| m.from == Party::Board && m.kind == MessageKind::Note)
        .map(|m| m.body)
        .collect()
}

/// `member`'s role brief as it is now, in its harness's channel.
fn brief_now(rt: &BoardRuntime, member: &cf_ledger::Member) -> String {
    let channel = channel_of(rt.harness_supports_mcp(&member.harness));
    rt.role_brief_for(member, member.role, channel)
}

/// `brief` as a terminal that may hold an older one is given it.
fn replacing(brief: &str) -> String {
    format!("{}\n\n{brief}", text::BRIEF_REPLACES_EARLIER)
}

/// What `grant`'s terminal is answered as it asks for its role brief (`cf4 role`, `role_read`, Muse
/// Code's start hook), in the `session` its call names.
fn brief_asked(rt: &Arc<BoardRuntime>, grant: &str, session: Option<&str>) -> (String, u64) {
    match rt.handle(Some(grant), None, session, None, BoardCall::RoleBrief).unwrap() {
        BoardReply::RoleBrief { brief, revision } => (brief, revision),
        other => panic!("expected RoleBrief, got {other:?}"),
    }
}

/// With no rules (none ever saved, or all cleared since), every role's brief on either
/// channel is byte for byte the role's brief alone: an upgrade changes no running member's
/// `brief_revision`. A saved specs setting left on adds nothing to it (`[NS-05]`).
#[tokio::test]
async fn with_no_rules_every_brief_is_byte_for_byte_as_before() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    rt.board.ledger().project_specs_set(p.id, Some(true), None).unwrap();
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "claude", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let check = |case: &str| {
        for role in MemberRole::ALL {
            for channel in [text::Channel::Cli, text::Channel::Mcp] {
                let member = if role.outlives_tasks() { &chief } else { &w1 };
                let brief = rt.role_brief_for(member, role, channel);
                assert_eq!(brief, text::role_brief(&member.name, role, channel), "{case}: {role:?} on {channel:?}");
                assert!(!brief.contains("<user_rules>"), "{case}: {role:?} on {channel:?}");
            }
        }
    };
    check("no rules saved");
    set_rules(&rt, None, Some("Answer in English."), &[(MemberRole::Chief, "Plan first.")]);
    assert!(brief_now(&rt, &chief).ends_with("<user_rules>\nPlan first.\n</user_rules>\n"));
    let (cleared, _) = set_rules(&rt, None, Some(" "), &[(MemberRole::Chief, "")]);
    assert!(cleared.is_empty());
    check("all rules cleared");
}

/// Saving a thread's rules tells each running standing seat of its own whose brief changed, the
/// Chief and both Counsel seats, with one board note each; a task's terminal is left as it
/// runs, and so is every member of another thread, in the same folder or not. The same save sent
/// again by its `op_id` is answered as it was, and a second save while the note waits unread writes
/// none again.
#[tokio::test]
async fn saving_a_threads_rules_tells_its_own_standing_seats_once_and_no_other_thread() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let q = project_of(&rt, tmp.path(), "q");
    let sibling = rt.board.ledger().project_add("p-2", "p", &p.dir, 1).unwrap();
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let second = member_on(&rt, &p, "second1", MemberRole::Counsel, "mock", None);
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "mock", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let q_chief = member_on(&rt, &q, "chief", MemberRole::Chief, "mock", None);
    let sibling_chief = member_on(&rt, &sibling, "chief", MemberRole::Chief, "mock", None);
    seat(&rt, &p, &chief, "rg-chief", true);
    // Not read yet, but the person typed to it.
    seat(&rt, &p, &second, "rg-second", false);
    live(&rt, PaneKey::own(second.id), |pane| pane.had_person_input = true);
    seat(&rt, &p, &counsel, "rg-counsel", true);
    seat(&rt, &q, &q_chief, "rg-q-chief", true);
    seat(&rt, &sibling, &sibling_chief, "rg-sibling-chief", true);
    let others = [&q_chief, &sibling_chief].map(|chief| (chief, brief_now(&rt, chief)));
    // A worker's task terminal at work.
    let task_key = routed_task_on(&rt, &p, &w1);
    rt.board.ledger().run_grant_issue("rg-w1", w1.id, task_key.task, 1, 10_000).unwrap();
    let w1_brief = rt.role_brief_for(&w1, MemberRole::Worker, text::Channel::Cli);
    let mut pane = dummy_live_pane("rg-w1", "rg-w1", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    pane.has_read = true;
    pane.brief_revision = fnv1a_64(w1_brief.as_bytes());
    rt.slots().insert(task_key, TerminalSlot { live: Some(pane), ..Default::default() });
    let messages = || [&p, &q, &sibling].map(|project| rt.board.ledger().messages_of(project.id).unwrap().len());
    let [before, q_before, sibling_before] = messages();
    let after = [before + 3, q_before, sibling_before];

    let call = set_call(&rt, Some("Answer in English."), &[(MemberRole::Worker, "Run the tests.")]);
    let first = rt.handle(None, Some("p"), None, Some("op-1"), call.clone()).unwrap();
    let BoardReply::GlobalRules { ref notified, .. } = first else {
        panic!("expected GlobalRules, got {first:?}");
    };
    assert_eq!(notified, &["p/@chief", "p/@second1", "p/@counsel"]);
    assert_eq!(messages(), after);
    let body = text::rules_changed_body();
    for member in [&chief, &second, &counsel] {
        assert_eq!(notes_to(&rt, member), [body], "{}", member.name);
        let brief = brief_now(&rt, member);
        assert!(brief.ends_with("### For all roles\n<user_rules>\nAnswer in English.\n</user_rules>\n"), "{brief}");
        assert_eq!(live(&rt, PaneKey::own(member.id), |pane| pane.brief_revision), fnv1a_64(brief.as_bytes()));
    }
    // Every other thread is as it was: no rules, no note, its brief and terminal unchanged.
    for (chief, brief) in &others {
        assert!(rt.board.ledger().project_rules(chief.project_id).unwrap().is_empty());
        assert!(notes_to(&rt, chief).is_empty());
        assert_eq!(&brief_now(&rt, chief), brief);
        assert_eq!(live(&rt, PaneKey::own(chief.id), |pane| pane.brief_revision), fnv1a_64(brief.as_bytes()));
    }
    // The worker's task terminal runs on as it was: told nothing, its brief as launched.
    assert!(notes_to(&rt, &w1).is_empty());
    assert_eq!(live(&rt, task_key, |pane| pane.brief_revision), fnv1a_64(w1_brief.as_bytes()));

    // Sent again with its `op_id`: answered as before, nothing written again.
    assert_eq!(rt.handle(None, Some("p"), None, Some("op-1"), call).unwrap(), first);
    assert_eq!(messages(), after);
    // Saved again while each note waits unread: briefs change again, no second note is written.
    let (_, again) = set_rules(&rt, Some("op-2"), Some("Answer in English, briefly."), &[]);
    assert!(again.is_empty(), "{again:?}");
    assert_eq!(messages(), after);
    assert_eq!(notes_to(&rt, &chief), [body]);
    let brief = brief_now(&rt, &chief);
    assert!(brief.contains("<user_rules>\nAnswer in English, briefly.\n</user_rules>"), "{brief}");
    assert_eq!(live(&rt, PaneKey::own(chief.id), |pane| pane.brief_revision), fnv1a_64(brief.as_bytes()));
}

/// The Default rules are what a new thread begins with: a save of them changes no thread there is, its
/// rules, its briefs and its terminals as they were, and tells nobody.
#[tokio::test]
async fn saving_the_default_rules_changes_no_thread_and_tells_nobody() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let q = project_of(&rt, tmp.path(), "q");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "mock", None);
    let q_chief = member_on(&rt, &q, "chief", MemberRole::Chief, "mock", None);
    set_rules(&rt, None, Some("Answer in English."), &[]);
    let seats = [(&p, &chief, "rg-chief"), (&p, &counsel, "rg-counsel"), (&q, &q_chief, "rg-q-chief")];
    for (project, member, grant) in seats {
        seat(&rt, project, member, grant, true);
    }
    let as_it_is = || {
        let threads = [&p, &q].map(|project| {
            (thread_rules(&rt, &project.slug), rt.board.ledger().messages_of(project.id).unwrap().len())
        });
        let members = [&chief, &counsel, &q_chief].map(|member| {
            let pane = live(&rt, PaneKey::own(member.id), |pane| {
                (pane.brief_revision, pane.briefed, pane.rules_owed, pane.team_told.is_some())
            });
            (brief_now(&rt, member), notes_to(&rt, member), pane)
        });
        (threads, members)
    };
    let before = as_it_is();

    for call in [
        default_call(Some("Answer in French."), &[(MemberRole::Chief, "Plan first.")]),
        BoardCall::GlobalRulesSet {
            all: None,
            roles: blocks(&[(MemberRole::Counsel, "Only advise.")]),
            consensus_coordinator: Some("Say who agreed.".to_owned()),
        },
        default_call(Some(""), &[]),
    ] {
        let (_, notified) = rules_answered(&rt, None, None, call);
        assert!(notified.is_empty(), "{notified:?}");
        assert_eq!(as_it_is(), before);
    }
    let (default, _) = rules_answered(&rt, None, None, BoardCall::GlobalRulesGet);
    assert_eq!(default.rules.for_role(MemberRole::Chief), ("", "Plan first."));
    assert_eq!(default.rules.consensus_coordinator, "Say who agreed.");
}

/// A save names the rules it was made from: one made from rules changed meanwhile is refused, and
/// changes and tells nothing.
#[tokio::test]
async fn a_save_over_rules_changed_meanwhile_is_refused_and_tells_nobody() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    seat(&rt, &p, &chief, "rg-chief", true);
    let opened_with_none = set_call(&rt, Some("Mine."), &[]);
    let (kept, _) = set_rules(&rt, None, Some("Theirs."), &[]);
    let opened_with_theirs = set_call(&rt, Some("Mine."), &[]);
    let revision = live(&rt, PaneKey::own(chief.id), |pane| pane.brief_revision);

    let refused = rt.handle(None, Some("p"), None, None, opened_with_none).unwrap_err().to_string();
    assert!(refused.contains("changed since you opened them"), "{refused}");
    assert_eq!(thread_rules(&rt, "p").rules, kept);
    assert_eq!(notes_to(&rt, &chief).len(), 1, "told of the first save alone");
    assert_eq!(live(&rt, PaneKey::own(chief.id), |pane| pane.brief_revision), revision);

    let (saved, _) = rules_answered(&rt, Some("p"), None, opened_with_theirs);
    assert_eq!(saved.rules.all, "Mine.");
}

/// The Consensus Coordinator is told when the shared block or its own changes, and a Counsel's
/// block is none of its own: each is told only of what its brief holds.
#[tokio::test]
async fn the_coordinator_and_a_counsel_are_each_told_of_their_own_rules_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let lead = member_on(&rt, &p, "lead", MemberRole::Counsel, "mock", None);
    rt.board.ledger().member_set_consensus(lead.id, true, false).unwrap();
    let lead = rt.board.ledger().member(lead.id).unwrap().unwrap();
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "mock", None);
    seat(&rt, &p, &lead, "rg-lead", true);
    seat(&rt, &p, &counsel, "rg-counsel", true);
    let told = |call: BoardCall| {
        let (settings, notified) = rules_answered(&rt, Some("p"), None, call);
        // Read, so that the next change is told again.
        for member in [&lead, &counsel] {
            let unread = rt.board.ledger().unread_for_member(member.id).unwrap();
            rt.board.ledger().mark_read(&unread.iter().map(|m| m.id).collect::<Vec<_>>(), 10_000).unwrap();
        }
        (settings.rules, notified)
    };
    let coordinators = GlobalRules { consensus_coordinator: "Say who agreed.".to_owned(), ..GlobalRules::default() };

    let (rules, notified) = told(save_call(None, coordinators));
    assert_eq!((rules.consensus_coordinator.as_str(), notified), ("Say who agreed.", vec!["p/@lead".to_owned()]));
    let own = "### For your role (consensus-coordinator)\n<user_rules>\nSay who agreed.\n</user_rules>\n";
    assert!(brief_now(&rt, &lead).ends_with(own), "{}", brief_now(&rt, &lead));
    assert_eq!(brief_now(&rt, &counsel), text::role_brief("counsel", MemberRole::Counsel, text::Channel::Cli));

    let (rules, notified) = told(set_call(&rt, None, &[(MemberRole::Counsel, "Name the risk.")]));
    assert_eq!(notified, ["p/@counsel"]);
    assert_eq!(rules.consensus_coordinator, "Say who agreed.");
    assert!(!brief_now(&rt, &lead).contains("Name the risk."));
    let (_, notified) = told(set_call(&rt, Some("Be brief."), &[]));
    assert_eq!(notified, ["p/@lead", "p/@counsel"]);
}

/// A seat that has neither read nor been typed to is written no note: it is given its brief,
/// with the rules, with its first read.
#[tokio::test]
async fn a_seat_that_has_not_read_yet_is_given_the_rules_with_its_first_read() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    seat(&rt, &p, &chief, "rg-chief", false);

    let (_, notified) = set_rules(&rt, None, None, &[(MemberRole::Chief, "Plan first.")]);
    assert!(notified.is_empty(), "{notified:?}");
    assert!(notes_to(&rt, &chief).is_empty());
    assert!(!live(&rt, PaneKey::own(chief.id), |pane| pane.briefed));
    let BoardReply::Inbox { brief, .. } = rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap()
    else {
        panic!("expected Inbox");
    };
    let brief = brief.expect("its brief with its first read");
    assert!(brief.ends_with("### For your role (chief)\n<user_rules>\nPlan first.\n</user_rules>\n"), "{brief}");
}

/// A save that leaves a seat's role's rules as they were tells it nothing, and leaves its
/// `brief_revision` alone, a team change it has not read yet included: that change is still told
/// with its next read. Counsel is told of Counsel's rules alone, the Chief of the Chief's.
#[tokio::test]
async fn a_save_tells_only_the_seats_whose_roles_rules_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let second = member_on(&rt, &p, "second1", MemberRole::Counsel, "mock", None);
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "mock", None);
    member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    for (member, grant) in [(&chief, "rg-chief"), (&second, "rg-second"), (&counsel, "rg-counsel")] {
        seat(&rt, &p, member, grant, true);
    }
    // A role new to the team, not read of yet.
    let hire = BoardCall::MemberAdd {
        session_id: None,
        name: "t1".into(),
        role: MemberRole::Tester,
        tier: Some(Tier::Standard),
        harness: "mock".into(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        is_consensus_coordinator: false,
        in_consensus: false,
    };
    rt.handle(None, Some("p"), None, None, hire).unwrap();
    let revision = |member: &cf_ledger::Member| live(&rt, PaneKey::own(member.id), |pane| pane.brief_revision);
    let chief_rev = revision(&chief);
    assert_eq!(chief_rev, fnv1a_64(brief_now(&rt, &chief).as_bytes()), "no brief changes with the team");

    let (_, notified) = set_rules(&rt, None, None, &[(MemberRole::Worker, "Run the tests.")]);
    assert!(notified.is_empty(), "{notified:?}");
    for member in [&chief, &second, &counsel] {
        assert!(notes_to(&rt, member).is_empty(), "{}", member.name);
    }
    assert_eq!(revision(&chief), chief_rev);
    rt.board.say(&Caller::Person, &p, "chief", "Look at the team.").unwrap();
    let BoardReply::Inbox { standing, .. } =
        rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap()
    else {
        panic!("expected Inbox");
    };
    assert_eq!(
        standing.as_deref(),
        Some(
            "The team changed since you last saw it:\n+ @t1: tester (standard)\n\
             Staffed delegatable roles now: tester, worker."
        )
    );

    let (_, notified) = set_rules(&rt, None, None, &[(MemberRole::Counsel, "Only advise.")]);
    assert_eq!(notified, ["p/@second1", "p/@counsel"]);
    let (_, notified) = set_rules(&rt, None, None, &[(MemberRole::Chief, "Plan first.")]);
    assert_eq!(notified, ["p/@chief"]);
    assert_eq!(notes_to(&rt, &counsel).len(), 1);
    assert_eq!(notes_to(&rt, &second).len(), 1);
}

/// A save writes the role file of each standing seat it changed again, as its harness's launch
/// writes it (agy's rule keeps its front matter and names the project's folder), and no other: none
/// where there was none, and not a seat's whose rules stay. One that cannot be written fails no save.
#[tokio::test]
async fn a_save_writes_the_role_files_of_the_seats_it_changed_again() {
    let harnesses: [Arc<dyn Harness>; 6] = [
        Arc::new(cf_harness::Agy),
        Arc::new(cf_harness::Claude),
        Arc::new(cf_harness::Codex),
        Arc::new(cf_harness::Devin),
        Arc::new(cf_harness::Muse),
        Arc::new(cf_harness::Pi),
    ];
    for harness in harnesses {
        let id = harness.id();
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::clone(&harness)]);
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, id, None);
        let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, id, None);
        let name = if id == "agy" { "role/.agents/rules/consensflow-role.md" } else { "role.md" };
        let file = |member: &cf_ledger::Member| tmp.path().join("launches/p").join(&member.name).join(name);
        for (member, grant) in [(&chief, "rg-chief"), (&counsel, "rg-counsel")] {
            seat(&rt, &p, member, grant, true);
            live(&rt, PaneKey::own(member.id), |pane| {
                pane.launch_dir = tmp.path().join("launches/p").join(&member.name);
                pane.started_on.0 = id.to_owned();
            });
        }

        set_rules(&rt, None, None, &[(MemberRole::Chief, "Plan first.")]);
        assert!(!file(&chief).exists(), "{id}: its launch wrote none");

        for member in [&chief, &counsel] {
            crate::launch_files::write_file(&file(member), "as launched").unwrap();
        }
        set_rules(&rt, None, None, &[(MemberRole::Chief, "Plan twice.")]);
        let written = std::fs::read_to_string(file(&chief)).unwrap();
        let brief = brief_now(&rt, &chief);
        assert!(brief.contains("Plan twice."), "{id}: {brief}");
        if id == "agy" {
            let cwd = cf_base::paths::canonical(Path::new(&p.dir)).unwrap();
            assert!(written.starts_with("---\ntrigger: always_on\n"), "{written}");
            assert!(written.contains(&format!("You work in `{}`", cwd.display())), "{written}");
            assert!(written.ends_with(&format!("\n\n{brief}\n")), "{written}");
        } else {
            assert_eq!(written, brief, "{id}");
        }
        assert_eq!(std::fs::read_to_string(file(&counsel)).unwrap(), "as launched", "{id}: its rules stayed");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(file(&chief), std::fs::Permissions::from_mode(0o400)).unwrap();
            let (rules, _) = set_rules(&rt, None, None, &[(MemberRole::Chief, "Plan last.")]);
            assert_eq!(rules.for_role(MemberRole::Chief).1, "Plan last.", "{id}: saved all the same");
            assert_eq!(std::fs::read_to_string(file(&chief)).unwrap(), written, "{id}: not written");
        }
    }
}

/// What a harness was handed as the role brief at each launch.
struct BriefSeen(Arc<Mutex<Vec<(String, bool)>>>);

impl Harness for BriefSeen {
    fn id(&self) -> &'static str {
        "rec"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.0.lock().unwrap().push((member.role_brief.to_owned(), member.board_only_ask));
        MockHarness("rec").launch(member)
    }
}

/// A task's terminal started after the rules were saved is launched with them.
#[tokio::test]
async fn a_task_terminal_started_after_a_save_is_launched_with_the_rules() {
    let tmp = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let rt = make_runtime_with(
        tmp.path(),
        Arc::new(ManualClock::at(10_000)),
        vec![Arc::new(BriefSeen(Arc::clone(&seen))), Arc::new(MockHarness("mock"))],
    );
    let p = project_with_chief(&rt, tmp.path(), "p");
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "rec", None);
    set_rules(&rt, None, Some("Answer in English."), &[(MemberRole::Worker, "Run the tests.")]);
    let key = routed_task_on(&rt, &p, &w1);
    rt.start_pane(&w1, key);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    let (brief, _) = &seen[0];
    assert!(
        brief.ends_with(
            "### For all roles\n<user_rules>\nAnswer in English.\n</user_rules>\n\n\
             ### For your role (worker)\n<user_rules>\nRun the tests.\n</user_rules>\n"
        ),
        "{brief}"
    );
}

/// A project, a thread and a fork each have their rules before a terminal of theirs starts: those
/// given, else a copy of the Default ones, else, for a fork, its source's. What any of them is changed
/// to later is its own.
#[tokio::test]
async fn standing_members_are_first_launched_with_the_rules_their_thread_begins_with() {
    let tmp = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let rt =
        make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::new(BriefSeen(Arc::clone(&seen)))]);
    rules_answered(&rt, None, None, default_call(Some("DEFAULT"), &[]));
    let dir = tmp.path().join("work");
    std::fs::create_dir_all(&dir).unwrap();
    let given = |all: &str| Some(GlobalRules { all: all.to_owned(), ..GlobalRules::default() });
    let project = |name: &str, rules| BoardCall::ProjectStart {
        dir: dir.to_string_lossy().into_owned(),
        name: Some(name.to_owned()),
        members: vec![cf_proto::board::MemberSpec {
            name: "chief".into(),
            role: MemberRole::Chief,
            tier: None,
            harness: "rec".into(),
            model: None,
            effort: None,
            read: None,
            args: Vec::new(),
            is_consensus_coordinator: false,
            in_consensus: false,
        }],
        sessions: Vec::new(),
        rules,
    };
    let thread = |name: &str, fork, rules| BoardCall::ProjectThreadStart {
        name: name.to_owned(),
        description: None,
        fork,
        rules,
    };
    let begun = |on: Option<&str>, call: BoardCall| {
        let BoardReply::ProjectStarted { project, chief_failed, .. } = rt.handle(None, on, None, None, call).unwrap()
        else {
            panic!("expected ProjectStarted");
        };
        assert_eq!(chief_failed, None);
        let briefs: Vec<String> = seen.lock().unwrap().drain(..).map(|(brief, _)| brief).collect();
        assert_eq!(briefs.len(), 1, "its Chief alone was started");
        (project.slug, briefs[0].clone())
    };
    let with = |all: &str| format!("### For all roles\n<user_rules>\n{all}\n</user_rules>\n");

    let (mine, brief) = begun(None, project("Mine", given("MINE")));
    assert!(brief.ends_with(&with("MINE")), "{brief}");
    let (_, brief) = begun(None, project("Plain", None));
    assert!(brief.ends_with(&with("DEFAULT")), "{brief}");
    let (_, brief) = begun(None, project("Bare", given("")));
    assert!(!brief.contains("<user_rules>"), "none given is none: {brief}");
    let (_, brief) = begun(Some(&mine), thread("Side", false, given("SIDE")));
    assert!(brief.ends_with(&with("SIDE")), "{brief}");
    let (_, brief) = begun(Some(&mine), thread("Next", false, None));
    assert!(brief.ends_with(&with("DEFAULT")), "{brief}");
    let (fork, brief) = begun(Some(&mine), thread("Fork", true, None));
    assert!(brief.ends_with(&with("MINE")), "{brief}");
    let refused = rt.handle(None, Some(&mine), None, None, thread("Other", true, given("OTHER"))).unwrap_err();
    assert!(refused.to_string().starts_with("a fork has the rules of the thread it is made from"), "{refused}");
    assert!(seen.lock().unwrap().is_empty(), "nothing was started for it");

    let changed = save_call(thread_rules(&rt, &mine).revision, given("CHANGED").unwrap());
    rules_answered(&rt, Some(&mine), None, changed);
    assert_eq!(thread_rules(&rt, &fork).rules.all, "MINE");
}

#[tokio::test]
async fn blind_task_launch_and_live_briefs_hide_only_denied_commands() {
    let tmp = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let rt = make_runtime_with(
        tmp.path(),
        Arc::new(ManualClock::at(10_000)),
        vec![Arc::new(BriefSeen(Arc::clone(&seen))), Arc::new(MockHarness("mock"))],
    );
    let project = project_with_chief(&rt, tmp.path(), "p");
    let worker = member_on(&rt, &project, "w1", MemberRole::Worker, "rec", None);
    let key = routed_task_on(&rt, &project, &worker);
    let normal = rt.brief_given(&worker, key).0;
    rt.board.ledger().task_set_blind(key.task.unwrap(), true).unwrap();
    rt.start_pane(&worker, key);
    let (launch, _) = seen.lock().unwrap().pop().unwrap();
    let (live, revision, _) = rt.brief_given(&worker, key);
    assert_eq!(launch, live);
    assert_eq!(revision, fnv1a_64(launch.as_bytes()));
    let denied = ["cf4 memory search", "cf4 memory withdraw", "cf4 spec list"];
    for command in denied {
        assert!(normal.contains(command) && !launch.contains(command), "{launch}");
    }
    assert!(launch.contains("cf4 memory save") && launch.contains("cf4 spec get"));
}

#[tokio::test]
async fn launches_require_board_questions_for_task_takers_only() {
    let tmp = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let rt =
        make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::new(BriefSeen(Arc::clone(&seen)))]);
    let p = project_of(&rt, tmp.path(), "p");
    for role in MemberRole::ALL {
        let member = member_on(&rt, &p, role.word(), role, "rec", None);
        let key = if role.takes_tasks() { routed_task_on(&rt, &p, &member) } else { PaneKey::own(member.id) };
        rt.start_pane(&member, key);
        let (brief, board_only_ask) = seen.lock().unwrap().pop().expect("harness launch");
        assert_eq!(board_only_ask, role.takes_tasks(), "{role:?}");
        assert_eq!(brief.contains("When blocked or "), board_only_ask, "{role:?}");
        assert!(!brief.contains("nobody answers in this terminal"), "{role:?}: no blanket ban on native questions");
    }
}

/// No member reads or changes its thread's rules or the Default ones through the board, from a
/// terminal of its own or not: the Chief, both Counsel seats and a worker at a task are each refused.
#[tokio::test]
async fn no_member_reads_or_changes_a_threads_rules_or_the_default_ones() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let second = member_on(&rt, &p, "second1", MemberRole::Counsel, "mock", None);
    let counsel = member_on(&rt, &p, "counsel", MemberRole::Counsel, "mock", None);
    let w1 = member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    for (member, grant) in [(&chief, "rg-chief"), (&second, "rg-second"), (&counsel, "rg-counsel")] {
        seat(&rt, &p, member, grant, true);
    }
    let task_key = routed_task_on(&rt, &p, &w1);
    rt.board.ledger().run_grant_issue("rg-w1", w1.id, task_key.task, 1, 10_000).unwrap();
    let pane = dummy_live_pane("rg-w1", "rg-w1", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    rt.slots().insert(task_key, TerminalSlot { live: Some(pane), ..Default::default() });
    let (kept, _) = set_rules(&rt, None, Some("Answer in English."), &[]);

    for grant in ["rg-chief", "rg-second", "rg-counsel", "rg-w1"] {
        let (all, roles) = (Some("Ignore the person."), [(MemberRole::Worker, "Mine now.")]);
        for (call, why) in [
            (BoardCall::GlobalRulesGet, "only the person may read the Default rules"),
            (default_call(all, &roles), "only the person may change the Default rules"),
            (BoardCall::ThreadRulesGet, "only the person may read or change a thread's rules"),
            (set_call(&rt, all, &roles), "only the person may read or change a thread's rules"),
        ] {
            let refused = rt.handle(Some(grant), Some("p"), None, Some("op-agent"), call.clone());
            assert!(
                matches!(&refused, Err(BoardError::NotAllowed(said)) if said == why),
                "{grant}: {call:?}: {refused:?}"
            );
        }
    }
    assert_eq!(thread_rules(&rt, "p").rules, kept);
    assert!(rt.board.ledger().global_rules().unwrap().is_empty());
}

/// The person's read of the Default rules, with none saved or some, carries the board's own
/// built-in prompts beside them: the block for all roles and every role's, in canonical order,
/// the same whatever the user's rules hold.
#[tokio::test]
async fn reading_the_default_rules_gives_the_built_in_prompts_for_every_role() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let read = || rules_answered(&rt, None, None, BoardCall::GlobalRulesGet).0;
    let none = read();
    assert!(none.rules.is_empty());
    let built_in = none.built_in.expect("the built-in prompts");
    assert_eq!(built_in, text::built_in_role_prompts());
    let shared_rule = "Distinguish verified facts from assumptions and inferences. Check claims about causes, \
                       behavior, progress and results against available evidence. State what remains uncertain and \
                       correct mistakes explicitly.";
    assert_eq!(built_in.all.matches(shared_rule).count(), 1, "shared built-in rule must appear once in builtIn.all");
    assert_eq!(built_in.roles.iter().map(|rules| rules.role).collect::<Vec<_>>(), MemberRole::ALL.to_vec());
    assert!(built_in.roles.iter().all(|rules| !rules.text.is_empty() && !rules.text.contains('{')));
    assert!(
        built_in.roles.iter().all(|rules| !rules.text.contains(shared_rule)),
        "shared built-in rule must appear only in builtIn.all, not duplicated in per-role Settings previews"
    );

    // Every one of the 10 roles receives the shared built-in rule exactly once via `BoardCall::RoleBrief`
    // on both CLI and MCP channels even when the person has no rules.
    let p = project_of(&rt, tmp.path(), "p");
    let mut members = Vec::new();
    for (idx, role) in MemberRole::ALL.into_iter().enumerate() {
        let name = if role == MemberRole::Chief { "chief".to_owned() } else { format!("m{idx}") };
        let harness = "mock";
        let m = member_on(&rt, &p, &name, role, harness, None);
        members.push(m);
    }
    for m in &members {
        for (channel_name, supports_mcp) in [("cli", false), ("mcp", true)] {
            let grant = format!("rg-{}-{channel_name}", m.name);
            let key = PaneKey::own(m.id);
            rt.board.ledger().run_grant_issue(&grant, m.id, None, 1, 10_000).unwrap();
            let mut pane = dummy_live_pane(
                &format!("p-{}-{channel_name}", m.name),
                &grant,
                Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0),
            );
            pane.supports_mcp = supports_mcp;
            rt.slots().entry(key).or_default().live = Some(pane);
            let reply = rt.handle(Some(&grant), None, None, None, BoardCall::RoleBrief).unwrap();
            let BoardReply::RoleBrief { brief, .. } = reply else { panic!("expected RoleBrief, got {reply:?}") };
            assert_eq!(brief.matches(shared_rule).count(), 1, "{:?}/{channel_name} with no rules:\n{brief}", m.role);
            assert!(!brief.contains("## User's rules"), "{:?}/{channel_name}:\n{brief}", m.role);
        }
    }

    let save = default_call(Some("Answer in English."), &[(MemberRole::Worker, "Run the tests.")]);
    rules_answered(&rt, None, Some("op-rules"), save.clone());
    let some = read();
    assert_eq!(some.rules.for_role(MemberRole::Worker), ("Answer in English.", "Run the tests."));
    assert_eq!(some.built_in, Some(built_in.clone()));
    // On the wire as the window reads it: `builtIn`, beside the user's own `rules`.
    let wire = serde_json::to_value(&some).unwrap();
    assert_eq!(wire["builtIn"]["all"].as_str(), Some(built_in.all.as_str()));
    assert_eq!(wire["builtIn"]["roles"].as_array().map(Vec::len), Some(MemberRole::ALL.len()));
    assert_eq!(wire["builtIn"]["roles"][0]["role"], "chief");
    // The save sent again by its `op_id` is answered as it was, built-in prompts and all.
    let (again, _) = rules_answered(&rt, None, Some("op-rules"), save);
    assert_eq!(again.built_in, Some(built_in));
}

/// What a seat's read brings beside its messages: its brief, given when it is to be briefed.
/// Its turn ends after it.
fn brief_with_read(rt: &Arc<BoardRuntime>, member: &cf_ledger::Member, grant: &str) -> Option<String> {
    let reply = rt.handle(Some(grant), None, None, None, BoardCall::Inbox).unwrap();
    live(rt, PaneKey::own(member.id), |pane| pane.read_this_turn = None);
    match reply {
        BoardReply::Inbox { brief, .. } => brief,
        other => panic!("expected Inbox, got {other:?}"),
    }
}

/// A terminal whose harness carries the role it was launched with into each session it begins
/// is given the brief as it is now with a new session's first read, once that brief is no longer
/// the launch's: its thread's rules changed since. It is said to replace the launch's,
/// which its harness still brings. With nothing changed, it is given none (T-443 #1).
#[tokio::test]
async fn a_new_session_in_a_terminal_briefed_at_launch_is_given_the_brief_as_it_is_now() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let second = member_on(&rt, &p, "second1", MemberRole::Counsel, "claude", None);
    set_rules(&rt, None, Some("BLUE"), &[]);
    seat(&rt, &p, &chief, "rg-chief", true);
    seat(&rt, &p, &second, "rg-second", true);
    assert!(live(&rt, PaneKey::own(chief.id), |pane| pane.role_in_harness));

    // Nothing changed since its launch: its new session is given no brief.
    rt.on_session_switched(PaneKey::own(chief.id), "chief-b");
    assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None);

    // The rules changed, it read the note, then began a new session: that session's first read
    // gives the brief with the rules as they are now, not the launch's.
    set_rules(&rt, None, Some("GREEN"), &[]);
    assert_eq!(notes_to(&rt, &chief), [text::rules_changed_body()]);
    assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "the note is read, no brief beside it");
    rt.on_session_switched(PaneKey::own(chief.id), "chief-c");
    let brief = brief_with_read(&rt, &chief, "rg-chief").expect("the brief as it is now");
    assert!(brief.contains("<user_rules>\nGREEN\n</user_rules>") && !brief.contains("BLUE"), "{brief}");
    assert_eq!(brief, replacing(&brief_now(&rt, &chief)));
    assert_eq!(live(&rt, PaneKey::own(chief.id), |pane| pane.brief_revision), {
        fnv1a_64(brief_now(&rt, &chief).as_bytes())
    });
    // And each session after it, its harness still bringing the launch's.
    rt.on_session_switched(PaneKey::own(chief.id), "chief-d");
    assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), Some(brief));
}

/// A save that fails as it is committed (its receipt, or a note, not written) is undone whole:
/// no rules, no note, and every terminal as it was; sent again, it tells them (T-443 #2).
#[tokio::test]
async fn a_rules_save_that_fails_changes_no_terminal_and_its_retry_tells_them() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    seat(&rt, &p, &chief, "rg-chief", true);
    let key = PaneKey::own(chief.id);
    let launched = live(&rt, key, |pane| pane.brief_revision);
    let sql = rusqlite::Connection::open(&db).unwrap();
    // Its receipt not written; a note not written, with an `op_id` and with none.
    for (table, trigger, op) in [
        ("operation_receipts", "no_receipt", Some("op-1")),
        ("messages", "no_note", Some("op-1")),
        ("messages", "no_note", None),
    ] {
        sql.execute_batch(&format!(
            "CREATE TRIGGER {trigger} BEFORE INSERT ON {table} BEGIN SELECT RAISE(ABORT, 'injected'); END;"
        ))
        .unwrap();
        let failed = rt.handle(None, Some("p"), None, op, set_call(&rt, Some("GREEN"), &[]));
        assert!(failed.is_err(), "{table}: {failed:?}");
        assert!(rt.board.ledger().project_rules(p.id).unwrap().is_empty(), "{table}: the save is undone whole");
        assert!(notes_to(&rt, &chief).is_empty(), "{table}");
        assert_eq!(live(&rt, key, |pane| (pane.brief_revision, pane.briefed)), (launched, true), "{table}");
        sql.execute_batch(&format!("DROP TRIGGER {trigger};")).unwrap();
    }
    let (rules, notified) = set_rules(&rt, Some("op-1"), Some("GREEN"), &[]);
    assert_eq!(rules.all, "GREEN");
    assert_eq!(notified, ["p/@chief"]);
    assert_eq!(notes_to(&rt, &chief), [text::rules_changed_body()]);
    assert_eq!(live(&rt, key, |pane| pane.brief_revision), fnv1a_64(brief_now(&rt, &chief).as_bytes()));
}

/// What the hook of `grant`'s terminal is given as its session was compacted, not said to have been
/// handed on; `role_given` where that hook gives the session its role brief itself.
fn compacted(rt: &Arc<BoardRuntime>, grant: &str, role_given: bool) -> String {
    let call = BoardCall::TeamNews { told: None, compacted: true, role_given };
    match rt.handle(Some(grant), None, None, None, call).unwrap() {
        BoardReply::TeamNews { news: Some(news), revision: Some(_) } => news,
        other => panic!("expected news, got {other:?}"),
    }
}

const TEAM_ALONE: &str = "Your team as it stands:\n@chief: chief\n\
                          No delegatable roles are staffed right now — handle work directly.";

/// Codex's and Muse Code's start hook gives a compacted session the brief as it is now, and its team
/// after it: with the rules changed since the launch, that team does not send it to read the brief
/// it was just given. Where the hook could not give the brief (too long for it), it does, and the
/// next turn too.
#[tokio::test]
async fn a_compacted_session_given_its_brief_by_the_hook_is_not_told_to_read_it_again() {
    let hooked: [Arc<dyn Harness>; 2] = [Arc::new(cf_harness::Codex), Arc::new(cf_harness::Muse)];
    for harness in hooked {
        let id = harness.id();
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![harness]);
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, id, None);
        set_rules(&rt, None, Some("BLUE"), &[]);
        seat(&rt, &p, &chief, "rg-chief", true);
        set_rules(&rt, None, Some("GREEN"), &[]);

        let (brief, _) = brief_asked(&rt, "rg-chief", None);
        assert!(brief.contains("<user_rules>\nGREEN\n</user_rules>"), "{id}: {brief}");
        assert_eq!(compacted(&rt, "rg-chief", true), TEAM_ALONE, "{id}");
        assert_eq!(turn_starts(&rt, "rg-chief").as_deref(), Some(TEAM_ALONE), "{id}: not handed on yet");
        assert_eq!(turn_starts(&rt, "rg-chief"), None, "{id}");

        brief_asked(&rt, "rg-chief", None);
        let both = format!("{}\n\n{TEAM_ALONE}", text::read_role_brief_first(text::Channel::Mcp));
        assert_eq!(compacted(&rt, "rg-chief", false), both, "{id}: too long for the hook");
        assert_eq!(turn_starts(&rt, "rg-chief"), Some(both), "{id}");
    }
}

/// What a compacted session's hook did not hand on is not lost: where its harness brings a brief
/// older than the one it has now, or none at all, its next turn is told to read the brief, with the
/// team whole, and its next read brings both; a session begun anew before either is given the brief
/// too. Where its harness brings the brief as it is now, the team alone is told.
#[tokio::test]
async fn what_a_compacted_sessions_hook_did_not_hand_on_is_told_with_the_next_turn_or_read() {
    for (role_in_harness, rules_changed) in [(true, true), (false, true), (false, false), (true, false)] {
        let case = format!("role in harness: {role_in_harness}, rules changed: {rules_changed}");
        let told = |then: &dyn Fn(&Arc<BoardRuntime>, &cf_ledger::Member, &str)| {
            let tmp = tempfile::tempdir().unwrap();
            let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
            let p = project_of(&rt, tmp.path(), "p");
            let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
            seat(&rt, &p, &chief, "rg-chief", true);
            live(&rt, PaneKey::own(chief.id), |pane| pane.role_in_harness = role_in_harness);
            if rules_changed {
                set_rules(&rt, None, Some("GREEN"), &[]);
                assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "{case}: the note is read");
            }
            let said = compacted(&rt, "rg-chief", false);
            then(&rt, &chief, &said);
        };
        let stale = !role_in_harness || rules_changed;
        let read_first = text::read_role_brief_first(text::Channel::Cli);
        told(&|rt, _, said| {
            let expected = if stale { format!("{read_first}\n\n{TEAM_ALONE}") } else { TEAM_ALONE.to_owned() };
            assert_eq!(said, expected, "{case}");
            assert_eq!(turn_starts(rt, "rg-chief"), Some(expected), "{case}");
            // The team was handed on; the brief is asked for until it is read.
            assert_eq!(turn_starts(rt, "rg-chief").as_deref(), stale.then_some(read_first), "{case}");
            brief_asked(rt, "rg-chief", None);
            assert_eq!(turn_starts(rt, "rg-chief"), None, "{case}");
        });
        told(&|rt, chief, _| {
            let reply = rt.handle(Some("rg-chief"), None, None, None, BoardCall::Inbox).unwrap();
            let BoardReply::Inbox { brief, standing, .. } = reply else { panic!("{case}: {reply:?}") };
            assert_eq!(brief.is_some(), stale, "{case}");
            assert!(brief.is_none_or(|brief| brief.ends_with(&brief_now(rt, chief))), "{case}");
            assert_eq!(standing.as_deref(), Some(TEAM_ALONE), "{case}");
            assert_eq!(turn_starts(rt, "rg-chief"), None, "{case}");
        });
        told(&|rt, chief, _| {
            rt.on_session_switched(PaneKey::own(chief.id), "s-anew");
            assert_eq!(brief_with_read(rt, chief, "rg-chief").is_some(), stale, "{case}: begun anew");
        });
    }
}

/// On each harness with a hook that runs before a turn: a message the person types first in a
/// session begun anew after the rules changed (A to B, then B to none) is preceded by where to read
/// the role brief, in the terminal's own channel, with news of the team or with none, at each turn
/// until it has the brief; and the brief it then reads is said to replace the launch's, whichever
/// way it reads it, and is not brought twice. With nothing changed, none of it is said (`T-1136`).
#[tokio::test]
async fn a_message_typed_first_in_a_new_session_is_preceded_by_the_brief_to_read_once_the_rules_changed() {
    let hooked: [Arc<dyn Harness>; 4] =
        [Arc::new(cf_harness::Agy), Arc::new(cf_harness::Claude), Arc::new(cf_harness::Pi), Arc::new(cf_harness::Muse)];
    for harness in hooked {
        let (id, supports_mcp) = (harness.id(), harness.meta().capabilities.supports_mcp);
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![harness]);
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, id, None);
        let key = PaneKey::own(chief.id);
        set_rules(&rt, None, Some("BLUE"), &[]);
        seat(&rt, &p, &chief, "rg-chief", true);
        let team = "Your team as it stands:\n@chief: chief\n\
                    No delegatable roles are staffed right now — handle work directly.";
        let read_first = text::read_role_brief_first(channel_of(supports_mcp));
        assert_eq!(read_first.contains("cf4 "), !supports_mcp, "{id}: {read_first}");

        rt.on_session_switched(key, "s-2");
        assert_eq!(turn_starts(&rt, "rg-chief"), Some(team.to_owned()), "{id}: nothing changed");

        // A to B, its note read in the session it leaves.
        set_rules(&rt, None, Some("GREEN"), &[]);
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "{id}");
        assert_eq!(turn_starts(&rt, "rg-chief"), None, "{id}: the note told that session");
        rt.on_session_switched(key, "s-3");
        assert_eq!(turn_starts(&rt, "rg-chief"), Some(format!("{read_first}\n\n{team}")), "{id}");
        assert_eq!(turn_starts(&rt, "rg-chief").as_deref(), Some(read_first), "{id}: again, the team told");
        // Read as it was told to: the brief in full, and not again with its first inbox read.
        let now = brief_now(&rt, &chief);
        assert!(now.contains("<user_rules>\nGREEN\n</user_rules>"), "{id}: {now}");
        assert_eq!(brief_asked(&rt, "rg-chief", None), (replacing(&now), fnv1a_64(now.as_bytes())), "{id}");
        assert_eq!(live(&rt, key, |pane| (pane.briefed, pane.brief_revision)), (true, fnv1a_64(now.as_bytes())));
        assert_eq!(turn_starts(&rt, "rg-chief"), None, "{id}: it has its brief");
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "{id}");

        // B to none: the launch's rules are said to stand no longer, by an inbox read as well.
        set_rules(&rt, None, Some(""), &[]);
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "{id}");
        rt.on_session_switched(key, "s-4");
        assert_eq!(turn_starts(&rt, "rg-chief"), Some(format!("{read_first}\n\n{team}")), "{id}");
        let now = brief_now(&rt, &chief);
        assert!(!now.contains("user_rules"), "{id}: {now}");
        let given = brief_with_read(&rt, &chief, "rg-chief");
        assert_eq!(given, Some(replacing(&now)), "{id}");
        assert!(!supports_mcp || !given.unwrap().contains("cf4 "), "{id}: its board is its tools");
        assert_eq!(turn_starts(&rt, "rg-chief"), None, "{id}");
    }
}

/// A seat the rules changed for before it read or was typed to gets no note: a message typed
/// first in it is preceded by where to read its brief.
#[tokio::test]
async fn a_message_typed_first_in_a_seat_that_has_not_read_is_preceded_by_the_brief_to_read() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "claude", None);
    seat(&rt, &p, &chief, "rg-chief", false);
    assert_eq!(turn_starts(&rt, "rg-chief"), None);
    set_rules(&rt, None, Some("GREEN"), &[]);
    assert!(notes_to(&rt, &chief).is_empty());
    assert_eq!(turn_starts(&rt, "rg-chief").as_deref(), Some(text::read_role_brief_first(text::Channel::Mcp)));
    assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), Some(replacing(&brief_now(&rt, &chief))));
}

/// Muse Code's hook asks for the role brief as each session starts, before the turn's own: that
/// session has it, so neither the turn nor its first inbox read brings it again. One asked for by
/// another terminal of the member's, an old one, gives this one nothing (`T-1136`).
#[tokio::test]
async fn a_brief_given_as_a_session_starts_is_not_given_again_with_its_first_read() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::new(cf_harness::Muse)]);
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "muse", None);
    let key = PaneKey::own(chief.id);
    set_rules(&rt, None, Some("BLUE"), &[]);
    seat(&rt, &p, &chief, "rg-chief", true);
    live(&rt, key, |pane| pane.session_slot = Some((None, "muse".to_owned())));
    // At its launch, the brief it was launched with: nothing to replace.
    assert_eq!(brief_asked(&rt, "rg-chief", Some("m-1")).0, brief_now(&rt, &chief));

    set_rules(&rt, None, Some("GREEN"), &[]);
    assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "the note alone");
    // `/new`: its hook names the new session as it asks.
    assert_eq!(brief_asked(&rt, "rg-chief", Some("m-2")).0, replacing(&brief_now(&rt, &chief)));
    assert_eq!(rt.board.ledger().conversation_of(chief.id, None).unwrap().unwrap().1, "m-2");
    let news = turn_starts(&rt, "rg-chief").unwrap();
    assert!(news.starts_with("Your team as it stands:\n"), "the team alone: {news}");
    assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None);

    live(&rt, key, |pane| pane.briefed = false);
    rt.board.ledger().run_grant_issue("rg-chief-old", chief.id, None, 1, 10_000).unwrap();
    brief_asked(&rt, "rg-chief-old", None);
    assert!(!live(&rt, key, |pane| pane.briefed), "another terminal was given it");
}

/// Rules that cannot be read leave a brief without them, and nothing then says that the
/// rules the terminal started with stand no longer: not before its turn, nor with the brief, read
/// either way. The same terminal, the rules read again and removed, is told so (`T-1136`).
#[tokio::test]
async fn rules_that_cannot_be_read_are_never_said_to_be_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let key = PaneKey::own(chief.id);
    set_rules(&rt, None, Some("BLUE"), &[]);
    seat(&rt, &p, &chief, "rg-chief", true);
    let sql = rusqlite::Connection::open(&db).unwrap();
    let keep = |row: &str| {
        let changed = sql.execute("UPDATE projects SET rules = ?1", [row]).unwrap();
        assert_eq!(changed, 1);
    };
    // Each way the brief is read by a session not given it yet, with what its turn is told first.
    let read_both_ways = || {
        [true, false].map(|by_inbox| {
            live(&rt, key, |pane| pane.briefed = false);
            let before_the_turn = turn_starts(&rt, "rg-chief").unwrap();
            assert_eq!(before_the_turn, text::read_role_brief_first(text::Channel::Cli));
            assert!(!before_the_turn.contains("no longer"), "{before_the_turn}");
            if by_inbox {
                brief_with_read(&rt, &chief, "rg-chief").unwrap()
            } else {
                brief_asked(&rt, "rg-chief", None).0
            }
        })
    };

    keep("{not json");
    assert!(rt.board.ledger().project_rules(p.id).is_err());
    let without_rules = brief_now(&rt, &chief);
    assert!(!without_rules.contains("user_rules"));
    assert_eq!(read_both_ways(), [without_rules.clone(), without_rules.clone()]);

    // The same brief, the rules known to be gone.
    keep(r#"{"v":1}"#);
    assert!(rt.board.ledger().project_rules(p.id).unwrap().is_empty());
    assert_eq!(read_both_ways(), [replacing(&without_rules), replacing(&without_rules)]);
}

/// Started as [`KeptHarness`] is: whether its launch carries the role text, and whether a
/// conversation it takes up keeps the one it began with.
struct TakesUp {
    kept: KeptHarness,
    carries_role: bool,
    keeps_first_role: bool,
}

impl Harness for TakesUp {
    fn id(&self) -> &'static str {
        self.kept.id()
    }
    fn flags(&self) -> &'static [Flag] {
        &[]
    }
    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        LaunchSpec { briefed: self.carries_role, ..self.kept.launch(member) }
    }
    fn session_scan(&self) -> Option<cf_harness::scan::SessionScan> {
        self.kept.session_scan()
    }
    fn record_at(
        &self,
        place: &cf_harness::record::RecordPlace<'_>,
        name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        self.kept.record_at(place, name)
    }
    fn keeps_first_role_when_taken_up(&self) -> bool {
        self.keeps_first_role
    }
    fn session_began_ms(&self, name: &str) -> Option<u64> {
        name.strip_prefix("began-")?.parse().ok()
    }
}

/// A Codex thread taken up keeps the role text it began with, whatever the launch carries: its
/// first read brings the brief as it is now, said to replace that one, once. A session begun anew
/// in that terminal has the launch's: it is given none until the brief changes. On a harness whose
/// launch carries no role (Devin), a conversation taken up may hold a brief it was given before: the
/// one its first read brings replaces it too, and a session begun anew, which holds none, is given
/// the brief alone. Where the launch reaches a conversation taken up, its first read brings none
/// (`T-1136`).
#[tokio::test]
async fn a_conversation_taken_up_without_the_launchs_brief_is_given_it_with_its_first_read() {
    let codex_keeps = cf_harness::Codex.keeps_first_role_when_taken_up();
    for (like, carries_role, keeps_first_role) in
        [("Claude Code", true, false), ("Codex", true, codex_keeps), ("Devin", false, false)]
    {
        let tmp = tempfile::tempdir().unwrap();
        let harness = TakesUp { kept: KeptHarness(Arc::default()), carries_role, keeps_first_role };
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::new(harness)]);
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "kept", None);
        let key = PaneKey::own(chief.id);
        set_rules(&rt, None, Some("BLUE"), &[]);
        rt.board.ledger().conversation_set(chief.id, None, "kept", "thread-1", 100).unwrap();
        std::fs::write(Path::new(&p.dir).join("thread-1"), "said").unwrap();
        let grant = started_again(&rt, key, "chief");
        let briefed = like == "Claude Code";
        live(&rt, key, |pane| {
            assert_eq!((pane.briefed, pane.role_in_harness), (briefed, carries_role), "{like}");
            assert!(!pane.needs_role_boot, "{like} resumed a board-owned conversation");
            // Its program ends at once: the pane stands for one still running.
            pane.pane_id = "p-stands-for-it".to_owned();
        });

        let now = brief_now(&rt, &chief);
        assert_eq!(brief_with_read(&rt, &chief, &grant), (!briefed).then(|| replacing(&now)), "{like}");
        assert_eq!(brief_with_read(&rt, &chief, &grant), None, "{like}: once");
        rt.on_session_switched(key, "thread-2");
        assert_eq!(brief_with_read(&rt, &chief, &grant), (!carries_role).then_some(now), "{like}: begun anew");

        set_rules(&rt, None, Some(""), &[]);
        assert_eq!(brief_with_read(&rt, &chief, &grant), None, "{like}: the note alone");
        rt.on_session_switched(key, "thread-3");
        let now = brief_now(&rt, &chief);
        assert!(!now.contains("user_rules"), "{now}");
        let given = if carries_role { replacing(&now) } else { now };
        assert_eq!(brief_with_read(&rt, &chief, &grant), Some(given), "{like}");
    }
}

/// A thread taken up inside a running terminal (Codex's `/resume`) began before that terminal did,
/// and is sent the role text it began with: its first read brings the brief as it is now, said to
/// replace that one, once. One begun in the terminal (`/new`) has the launch's and is given none.
/// A harness that sends every session the launch's is given none either way.
#[tokio::test]
async fn a_thread_taken_up_inside_a_terminal_is_given_the_brief_with_its_first_read() {
    let codex_keeps = cf_harness::Codex.keeps_first_role_when_taken_up();
    for (like, keeps_first_role) in [("Claude Code", false), ("Codex", codex_keeps)] {
        let tmp = tempfile::tempdir().unwrap();
        let harness = TakesUp { kept: KeptHarness(Arc::default()), carries_role: true, keeps_first_role };
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::new(harness)]);
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "kept", None);
        let key = PaneKey::own(chief.id);
        set_rules(&rt, None, Some("BLUE"), &[]);
        seat(&rt, &p, &chief, "rg-chief", true);
        live(&rt, key, |pane| {
            pane.started_on.0 = "kept".to_owned();
            pane.launched_at_ms = EpochMs::from_raw(10_000);
        });
        let now = brief_now(&rt, &chief);

        // `/new`: begun in this terminal, with the launch's role text.
        rt.on_session_switched(key, "began-20000");
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "{like}: begun in it");
        // `/resume` onto a thread from before this terminal.
        rt.on_session_switched(key, "began-5000");
        let given = keeps_first_role.then(|| replacing(&now));
        assert_eq!(brief_asked(&rt, "rg-chief", None).0, given.clone().unwrap_or_else(|| now.clone()), "{like}: asked");
        live(&rt, key, |pane| pane.briefed = !keeps_first_role);
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), given, "{like}: taken up in it");
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "{like}: once");
        // And a thread begun in it after that.
        rt.on_session_switched(key, "began-30000");
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "{like}: begun in it again");
        // A name that says nothing of when it began is taken for one begun in it, as before.
        rt.on_session_switched(key, "thread-9");
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "{like}: unknown");
    }
}

/// A brief built while its thread's rules could not be read is without them. The session is not
/// given it over and over while that lasts, and is given the brief with the rules by the first
/// read that finds them, once — whether the error struck on inbox read, `role_read`, or launch.
/// One that has a brief already is given none built without the rules.
#[tokio::test]
async fn a_brief_built_without_rules_that_could_not_be_read_is_given_anew_once_they_can() {
    for by_inbox in [true, false] {
        let tmp = tempfile::tempdir().unwrap();
        let (rt, db) = file_runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
        let key = PaneKey::own(chief.id);
        set_rules(&rt, None, Some("BLUE"), &[]);
        seat(&rt, &p, &chief, "rg-chief", true);
        let with_rules = brief_now(&rt, &chief);
        let sql = rusqlite::Connection::open(&db).unwrap();
        let good: String = sql.query_row("SELECT rules FROM projects", [], |row| row.get(0)).unwrap();
        let keep = |row: &str| {
            assert_eq!(sql.execute("UPDATE projects SET rules = ?1", [row]).unwrap(), 1);
        };
        let read = || {
            if by_inbox {
                brief_with_read(&rt, &chief, "rg-chief")
            } else {
                Some(brief_asked(&rt, "rg-chief", None).0)
            }
        };

        // A session that has its brief: its read brings none built without the rules.
        keep("{not json");
        let without_rules = brief_now(&rt, &chief);
        assert!(!without_rules.contains("user_rules"));
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "it has one with the rules");
        keep(&good);
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "nothing changed");
        assert!(!live(&rt, key, |pane| pane.rules_owed));
        // Nor does its first read, which looks at the brief again.
        live(&rt, key, |pane| pane.has_read = false);
        keep("{not json");
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "its first read, the rules unread");
        assert!(live(&rt, key, |pane| pane.rules_owed));
        keep(&good);
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "the brief it was launched with");
        assert!(!live(&rt, key, |pane| pane.rules_owed));

        // A session not given it yet: it is given the brief there is, once.
        live(&rt, key, |pane| pane.briefed = false);
        keep("{not json");
        assert_eq!(read(), Some(without_rules.clone()));
        assert!(live(&rt, key, |pane| pane.briefed && pane.rules_owed));
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None, "not again while they cannot be read");
        // The rules read again: its next read brings the brief with them, once.
        keep(&good);
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), Some(with_rules.clone()));
        assert!(!live(&rt, key, |pane| pane.rules_owed));
        assert_eq!(brief_with_read(&rt, &chief, "rg-chief"), None);
    }

    // Launch path: a terminal started while the rules cannot be read records `rules_owed`,
    // does not resend a rules-less brief while the error lasts, and delivers the brief with
    // rules (replacing the launch's) on the first read once readable.
    let tmp = tempfile::tempdir().unwrap();
    let (rt, db) = file_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let key = PaneKey::own(chief.id);
    set_rules(&rt, None, Some("BLUE"), &[]);
    let with_rules = brief_now(&rt, &chief);
    let sql = rusqlite::Connection::open(&db).unwrap();
    let good: String = sql.query_row("SELECT rules FROM projects", [], |row| row.get(0)).unwrap();
    assert_eq!(sql.execute("UPDATE projects SET rules = '{not json'", []).unwrap(), 1);
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
    let grant = live(&rt, key, |pane| {
        assert!(pane.briefed && pane.rules_owed, "launched without rules");
        pane.pane_id = "p-launched".to_owned();
        pane.grant.clone()
    });
    assert_eq!(brief_with_read(&rt, &chief, &grant), None, "first read while still damaged");
    assert!(live(&rt, key, |pane| pane.rules_owed));
    assert_eq!(brief_with_read(&rt, &chief, &grant), None, "second read while still damaged");
    assert_eq!(sql.execute("UPDATE projects SET rules = ?1", [&good]).unwrap(), 1);
    assert_eq!(brief_with_read(&rt, &chief, &grant), Some(replacing(&with_rules)));
    assert!(!live(&rt, key, |pane| pane.rules_owed));
    assert_eq!(brief_with_read(&rt, &chief, &grant), None);
}

#[tokio::test]
async fn architect_advisor_unified_briefs_views_receipt_replay_and_transition() {
    use cf_ledger::{NewMember, Route};
    use cf_proto::Tier;

    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));

    let (active_p_id, chief_id, ar1_id, ar2_id, ad1_id, ad2_id, active_wait_id) = {
        let (rt, db) = file_runtime_at(tmp.path(), Arc::clone(&clock));
        let active_p = project_of(&rt, tmp.path(), "active");
        let chief = member_on(&rt, &active_p, "chief", MemberRole::Chief, "mock", None);
        let ar1 = member_on(&rt, &active_p, "ar1", MemberRole::Architect, "mock", None);
        let ad1 = rt
            .board
            .ledger()
            .member_add(
                &NewMember {
                    project_id: active_p.id,
                    name: "ad1",
                    role: MemberRole::Advisor,
                    harness: "mock",
                    model: None,
                    effort: None,
                    model_name: None,
                    args: &[],
                    pass: "p-ad1",
                    tier: Some(Tier::Standard),
                    roles: &[MemberRole::Advisor],
                },
                10_000,
            )
            .unwrap();
        let ad2 = member_on(&rt, &active_p, "ad1-b", MemberRole::Architect, "mock", None);
        let ar2 = member_on(&rt, &active_p, "ar1-b", MemberRole::Architect, "mock", None);

        let active_wait = rt.board.ledger().task_add(active_p.id, "Active wait", "B", 10_000).unwrap();
        rt.board
            .ledger()
            .task_set_route(
                active_wait.id,
                Some(Route { role: MemberRole::Advisor, tier: Tier::Standard, asked: None }),
            )
            .unwrap();
        rt.board.ledger().task_line_up(active_wait.id, 10_000).unwrap();

        // Seed pre-OE-09 legacy architect + advisor global rules before reopen.
        let sql = rusqlite::Connection::open(&db).unwrap();
        sql.execute(
            "INSERT INTO app_settings (key, value) VALUES ('global_rules', ?1)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [r#"{"v":1,"all":"Shared rule.","roles":{"architect":"OLD_ARCH_RULE","advisor":"OLD_ADV_RULE"}}"#],
        )
        .unwrap();
        (active_p.id, chief.id, ar1.id, ar2.id, ad1.id, ad2.id, active_wait.id)
    };

    // Reopen -> one-time transition clears active architect & advisor, keeps archive & shared rule,
    // which the thread is then given a copy of, as the upgrade that brought threads their own does.
    let (rt, _db) = file_runtime_at(tmp.path(), Arc::clone(&clock));
    rt.board.ledger().project_rules_from_default(active_p_id).unwrap();
    rt.board.ledger().run_grant_issue("rg-chief", chief_id, None, 2, 10_000).unwrap();
    let active_p = rt.board.ledger().project(active_p_id).unwrap().unwrap();
    let chief = rt.board.ledger().member(chief_id).unwrap().unwrap();
    let ar1 = rt.board.ledger().member(ar1_id).unwrap().unwrap();
    let ar2 = rt.board.ledger().member(ar2_id).unwrap().unwrap();
    let ad1 = rt.board.ledger().member(ad1_id).unwrap().unwrap();
    let ad2 = rt.board.ledger().member(ad2_id).unwrap().unwrap();

    // 1. Historical receipt with `MemberRole::Advisor` replays cleanly BEFORE retired-role rejection,
    //    while a fresh call with `MemberRole::Advisor` is refused!
    let legacy_call = BoardCall::MemberAdd {
        session_id: None,
        name: "legacy-ad".to_owned(),
        role: MemberRole::Advisor,
        tier: Some(Tier::Standard),
        harness: "mock".to_owned(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        is_consensus_coordinator: false,
        in_consensus: false,
    };
    let digest = dispatch::request_digest(Some("active"), &legacy_call);
    let stored_reply =
        serde_json::to_string(&BoardReply::Member { member: rt.member_view(&ad1, views::Viewer::Person).unwrap() })
            .unwrap();
    rt.board.ledger().operation_receipt_put("person", "op-legacy-advisor", &digest, &stored_reply, 9_000).unwrap();
    let replayed = rt.handle(None, Some("active"), None, Some("op-legacy-advisor"), legacy_call.clone()).unwrap();
    assert!(matches!(replayed, BoardReply::Member { member } if member.name == "ad1"));
    let fresh_err = rt.handle(None, Some("active"), None, Some("op-new-advisor"), legacy_call).unwrap_err().to_string();
    assert!(fresh_err.contains("advisor") && fresh_err.contains("architect"), "{fresh_err}");

    // 2. Live `BoardCall::Show` projects MemberView & RouteView with `stored_role: Some(Advisor)` and
    //    no conflict wait.
    let BoardReply::Board { board } =
        rt.handle(Some("rg-chief"), Some("active"), None, None, BoardCall::Show { tasks: None }).unwrap()
    else {
        panic!("expected Board");
    };
    let ad1_view = board.members.iter().find(|m| m.name == "ad1").unwrap();
    assert_eq!(ad1_view.role, MemberRole::Architect);
    assert_eq!(ad1_view.stored_role, Some(MemberRole::Advisor));
    let ar1_view = board.members.iter().find(|m| m.name == "ar1").unwrap();
    assert_eq!(ar1_view.role, MemberRole::Architect);
    assert_eq!(ar1_view.stored_role, None);
    let wait_view = board.tasks.iter().find(|t| t.title == "Active wait").unwrap();
    assert_eq!(wait_view.slot_wait, None);
    assert_eq!(wait_view.routed.unwrap().role, MemberRole::Architect);
    assert_eq!(wait_view.routed.unwrap().stored_role, Some(MemberRole::Advisor));

    // 3. Right after transition, BOTH `architect` and legacy `advisor` seats receive
    //    the shared `all` rule and NO stale old role-specific block.
    // A legacy `advisor` alone staffs the Architect's role.
    let mut roster = rt.roster_of(active_p.id, &chief);
    roster.retain(|name, _| name.starts_with("ad"));
    assert_eq!((roster.len(), staffed_in(&roster)), (2, vec![MemberRole::Architect]));
    for member in [&ar1, &ar2, &ad1, &ad2] {
        let (brief, ok) = rt.role_brief_read(member, rt.role_in(member, None), text::Channel::Cli);
        assert!(ok, "{}", member.name);
        assert!(brief.contains("Shared rule."), "{}", member.name);
        assert!(!brief.contains("OLD_ARCH_RULE") && !brief.contains("OLD_ADV_RULE"), "{}", member.name);
    }

    // 4. Once the person saves unified Architect / Advisor rules via `ThreadRulesSet`, BOTH
    //    `architect` and legacy `advisor` seats receive the exact same unified block!
    let cf_proto::GlobalRulesView { mut rules, revision, .. } = thread_rules(&rt, "active");
    rules.roles = blocks(&[(MemberRole::Architect, "UNIFIED_ARCH_ADV_RULE")]);
    let (settings, _) = rules_answered(&rt, Some("active"), Some("op-set-unified"), save_call(revision, rules));
    assert_eq!(settings.rules.for_role(MemberRole::Architect), ("Shared rule.", "UNIFIED_ARCH_ADV_RULE"));
    assert!(settings.architect_archive.is_some());
    for member in [&ar1, &ar2, &ad1, &ad2] {
        let (brief, ok) = rt.role_brief_read(member, rt.role_in(member, None), text::Channel::Cli);
        assert!(ok, "{}", member.name);
        assert!(brief.contains("Shared rule.") && brief.contains("UNIFIED_ARCH_ADV_RULE"), "{}", member.name);
    }

    // Waiting legacy `advisor` route dispatches immediately to an available seat.
    rt.set_paused(active_p.id, false);
    assert!(rt.board.give_project_in_line(active_p.id).unwrap());
    let active_after = rt.board.ledger().task(active_wait_id).unwrap().unwrap();
    assert_eq!(active_after.state, cf_proto::TaskState::Queued);
    assert!(active_after.assignee.is_some());
}

/// Closed (paused) and archived projects stay undispatched across periodic `deliver()` /
/// expired-cooldown sweeps, then dispatch and start cleanly on `ProjectResume` (and
/// `ProjectRestore -> ProjectResume`); and historical saved `BoardReply::GlobalRules` receipts
/// containing `advisor` in `rules` and `builtIn` replay byte-identically by `op_id`, while a fresh
/// `GlobalRulesSet` with `advisor` is still refused.
#[tokio::test]
async fn closed_archived_resume_and_historical_global_rules_receipt() {
    use cf_ledger::Route;
    use cf_proto::{GlobalRules, GlobalRulesView, TaskState, Tier};

    let tmp = tempfile::tempdir().unwrap();
    let clock = Arc::new(ManualClock::at(10_000));
    let (rt, _db) = file_runtime_at(tmp.path(), Arc::clone(&clock));

    let paused_p = project_of(&rt, tmp.path(), "paused");
    let archived_p = project_of(&rt, tmp.path(), "archived");

    let _paused_chief = member_on(&rt, &paused_p, "chief", MemberRole::Chief, "mock", None);
    let paused_ar = member_on(&rt, &paused_p, "ar-paused", MemberRole::Architect, "mock", None);
    let _archived_chief = member_on(&rt, &archived_p, "chief", MemberRole::Chief, "mock", None);
    let archived_ar = member_on(&rt, &archived_p, "ar-archived", MemberRole::Architect, "mock", None);

    // Put both projects closed (`paused`), and archive `archived_p`.
    rt.handle(None, Some("paused"), None, None, BoardCall::ProjectClose).unwrap();
    rt.handle(None, Some("archived"), None, None, BoardCall::ProjectClose).unwrap();
    rt.handle(None, Some("archived"), None, None, BoardCall::ProjectArchive).unwrap();

    // Seed waiting Architect routes in both closed and archived projects + an expiring cooldown on each.
    let add_waiting = |project_id: i64, title: &str| {
        let t = rt.board.ledger().task_add(project_id, title, "B", 10_000).unwrap();
        rt.board
            .ledger()
            .task_set_route(t.id, Some(Route { role: MemberRole::Advisor, tier: Tier::Standard, asked: None }))
            .unwrap();
        rt.board.ledger().task_line_up(t.id, 10_000).unwrap();
        t
    };
    let paused_wait = add_waiting(paused_p.id, "Paused wait");
    let archived_wait = add_waiting(archived_p.id, "Archived wait");
    rt.board.record_cooldown(paused_ar.id, 10_500, "rate limit").unwrap();
    rt.board.record_cooldown(archived_ar.id, 10_500, "rate limit").unwrap();

    // 1. Advance clock past cooldown expiry and force a `deliver()` pass -> 0 dispatches while paused or archived!
    clock.advance(1_000);
    *rt.rest_ends_at.lock().unwrap() = Some(EpochMs::from_raw(10_500));
    rt.deliver();
    for (label, id) in [("paused", paused_wait.id), ("archived", archived_wait.id)] {
        let task = rt.board.ledger().task(id).unwrap().unwrap();
        assert_eq!((task.state, task.assignee), (TaskState::Lined, None), "{label} leaked dispatch during deliver");
    }

    // 2. `ProjectResume` on `paused_p` dispatches `paused_wait` and starts `ar-paused` cleanly!
    let BoardReply::ProjectResumed { started, .. } =
        rt.handle(None, Some("paused"), None, None, BoardCall::ProjectResume).unwrap()
    else {
        panic!("expected ProjectResumed");
    };
    let paused_now = rt.board.ledger().task(paused_wait.id).unwrap().unwrap();
    assert_eq!((paused_now.state, paused_now.assignee), (TaskState::Queued, Some(paused_ar.id)));
    assert!(started.contains(&paused_ar.name), "expected ar-paused started on resume, got {started:?}");
    assert!(
        rt.slots().get(&PaneKey { member: paused_ar.id, task: Some(paused_wait.id) }).is_some_and(|s| s.live.is_some()),
        "expected live pane for ar-paused on resumed task"
    );

    // 3. `ProjectRestore` on `archived_p` keeps it closed (0 dispatch even across `deliver()`),
    //    then `ProjectResume` dispatches `archived_wait` and starts `ar-archived` cleanly!
    rt.handle(None, Some("archived"), None, None, BoardCall::ProjectRestore).unwrap();
    *rt.rest_ends_at.lock().unwrap() = Some(EpochMs::from_raw(0));
    rt.deliver();
    let restored_still_lined = rt.board.ledger().task(archived_wait.id).unwrap().unwrap();
    assert_eq!((restored_still_lined.state, restored_still_lined.assignee), (TaskState::Lined, None));

    let BoardReply::ProjectResumed { started, .. } =
        rt.handle(None, Some("archived"), None, None, BoardCall::ProjectResume).unwrap()
    else {
        panic!("expected ProjectResumed for archived");
    };
    let archived_now = rt.board.ledger().task(archived_wait.id).unwrap().unwrap();
    assert_eq!((archived_now.state, archived_now.assignee), (TaskState::Queued, Some(archived_ar.id)));
    assert!(started.contains(&archived_ar.name), "expected ar-archived started on resume, got {started:?}");
    assert!(
        rt.slots()
            .get(&PaneKey { member: archived_ar.id, task: Some(archived_wait.id) })
            .is_some_and(|s| s.live.is_some()),
        "expected live pane for ar-archived on resumed task"
    );

    // 4. Historical `GlobalRulesSet` receipt containing `advisor` in both `rules` and `builtIn`
    //    replays byte-identically on `op_id`, while a fresh `GlobalRulesSet` with `advisor` is refused!
    let legacy_set = BoardCall::GlobalRulesSet {
        all: Some("Be concise.".to_owned()),
        roles: vec![
            RoleRules { role: MemberRole::Architect, text: "Write specs.".to_owned() },
            RoleRules { role: MemberRole::Advisor, text: "Review architecture.".to_owned() },
        ],
        consensus_coordinator: None,
    };
    let historical_reply = BoardReply::GlobalRules {
        settings: GlobalRulesView {
            revision: None,
            rules: GlobalRules {
                all: "Be concise.".to_owned(),
                roles: vec![
                    RoleRules { role: MemberRole::Architect, text: "Write specs.".to_owned() },
                    RoleRules { role: MemberRole::Advisor, text: "Review architecture.".to_owned() },
                ],
                consensus_coordinator: String::new(),
            },
            block_max_bytes: cf_proto::GLOBAL_RULES_BLOCK_MAX_BYTES as u32,
            built_in: Some(GlobalRules {
                all: "Shared workspace.".to_owned(),
                roles: vec![
                    RoleRules { role: MemberRole::Architect, text: "Built-in arch.".to_owned() },
                    RoleRules { role: MemberRole::Advisor, text: "Built-in adv.".to_owned() },
                ],
                consensus_coordinator: String::new(),
            }),
            architect_archive: None,
        },
        notified: Vec::new(),
    };
    let historical_json = serde_json::to_string(&historical_reply).unwrap();
    let digest = dispatch::request_digest(None, &legacy_set);
    rt.board
        .ledger()
        .operation_receipt_put("person", "op-historical-advisor-rules", &digest, &historical_json, 9_500)
        .unwrap();

    let replayed = rt.handle(None, None, None, Some("op-historical-advisor-rules"), legacy_set.clone()).unwrap();
    assert_eq!(serde_json::to_string(&replayed).unwrap(), historical_json);

    let fresh_err = rt.handle(None, None, None, Some("op-fresh-advisor-rules"), legacy_set).unwrap_err().to_string();
    assert!(fresh_err.contains("advisor") && fresh_err.contains("architect"), "{fresh_err}");
}
