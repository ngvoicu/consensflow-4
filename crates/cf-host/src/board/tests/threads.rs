//! Threads of a project: started or forked from another, and renamed together.

use std::io::Write as _;

use cf_ledger::{EarlierConversation, SaidConversation, SaidCopy, SaidLine, Sayer};
use cf_proto::WorkspaceRef;

use super::external_sessions::{pi_record, runtime};
use super::own_args::seen_runtime;
use super::projects::{calls_from, listed_of};
use super::sessions::{chief_in_a_kept_session, live_mut};
use super::*;

pub(super) fn thread_call(name: &str, fork: bool) -> BoardCall {
    BoardCall::ProjectThreadStart { name: name.to_owned(), description: None, fork, rules: None }
}

fn workspace_rename(name: &str) -> BoardCall {
    BoardCall::ProjectRename { name: name.to_owned(), workspace: true }
}

/// A project with a Chief, a Counsel, a Consensus Coordinator and a worker on `harness`, none started.
fn source_on(rt: &BoardRuntime, tmp: &Path, harness: &str) -> cf_ledger::Project {
    let source = project_of(rt, tmp, "site");
    for (name, role) in [
        ("chief", MemberRole::Chief),
        ("c1", MemberRole::Counsel),
        ("cc", MemberRole::Counsel),
        ("w1", MemberRole::Worker),
    ] {
        let member = member_on(rt, &source, name, role, harness, None);
        if name == "cc" {
            rt.board.ledger().member_set_consensus(member.id, true, false).unwrap();
        }
    }
    source
}

fn named(rt: &BoardRuntime, project: &cf_ledger::Project, name: &str) -> cf_ledger::Member {
    rt.board.ledger().member_by_name(project.id, name).unwrap().unwrap()
}

/// A fork of `source` on the board alone: no terminal of it runs, and nothing of its source's is copied first.
pub(super) fn forked(rt: &BoardRuntime, source: &cf_ledger::Project, name: &str) -> cf_ledger::Project {
    let team = rt.board.ledger().members(source.id).unwrap();
    let passes: Vec<String> = team.iter().map(|member| format!("p-{name}-{}", member.name)).collect();
    let asked = cf_engine::ThreadStart {
        name,
        description: None,
        fork: true,
        passes: &passes,
        args_of: &|member| member.args.clone(),
        active_specs: None,
        rules: None,
    };
    rt.board.project_thread_start(&Caller::Person, source, &asked).unwrap().0
}

/// What the board has copied of a conversation of `member` on `harness`, which lines it says at `at_ms`.
pub(super) fn copied_said(
    rt: &BoardRuntime,
    member: &Member,
    (harness, conversation): (&str, &str),
    lines: &[(Sayer, &str)],
    at_ms: u64,
    missing: Option<&str>,
) {
    let lines: Vec<SaidLine> =
        lines.iter().map(|&(who, text)| SaidLine { id: 0, who, text: text.into(), at_ms: Some(at_ms) }).collect();
    let copy = SaidCopy { member_id: member.id, harness, conversation, lines: Some(&lines), from_start: true, missing };
    rt.board.ledger().said_copy(&copy, at_ms).unwrap();
}

/// The conversations a member of a fork keeps of the threads before its own.
pub(super) fn frozen_of(rt: &BoardRuntime, member: &Member) -> Vec<SaidConversation> {
    rt.board.ledger().said_of(member.id).unwrap().into_iter().filter(|copy| copy.frozen).collect()
}

/// The thread a call started, and what the reply says did not start.
fn started(rt: &BoardRuntime, reply: BoardReply) -> (cf_ledger::Project, Option<String>, Vec<(String, String)>) {
    let BoardReply::ProjectStarted { project, chief_failed, not_started } = reply else { panic!("{reply:?}") };
    let thread = rt.board.ledger().project_by_slug(&project.slug).unwrap().unwrap();
    (thread, chief_failed, not_started.into_iter().map(|one| (one.member, one.why)).collect())
}

fn listed(rt: &Arc<BoardRuntime>, pass: Option<&str>) -> Vec<cf_proto::ProjectView> {
    match rt.handle(pass, None, None, None, BoardCall::ProjectList).unwrap() {
        BoardReply::Projects { projects } => projects,
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn a_thread_asked_for_twice_with_one_op_id_is_made_once_and_its_standing_members_run() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let source = source_on(&rt, tmp.path(), "mock");
    let mut announced = rt.subscribe();
    let ask = || rt.handle(None, Some("site"), None, Some("op-1"), thread_call("Billing", false)).unwrap();
    let first = ask();
    assert_eq!(ask(), first);
    assert_eq!(rt.board.ledger().projects().unwrap().len(), 2);

    let (thread, chief_failed, not_started) = started(&rt, first);
    assert_eq!((thread.slug.as_str(), thread.dir.as_str()), ("site-billing", source.dir.as_str()));
    assert_eq!((chief_failed, not_started), (None, Vec::new()));
    let slots = rt.slots();
    for (name, runs) in [("chief", true), ("c1", true), ("cc", true), ("w1", false)] {
        let live = slots.get(&PaneKey::own(named(&rt, &thread, name).id)).is_some_and(|slot| slot.live.is_some());
        assert_eq!(live, runs, "{name}");
        // The source is left as it was.
        assert!(!slots.contains_key(&PaneKey::own(named(&rt, &source, name).id)), "{name}");
    }
    drop(slots);
    assert!(listed_of(&mut announced, &thread.slug).contains(&true));

    // The receipt is the source's: it goes as that one is removed.
    let scope = cf_ledger::project_incarnation_receipt_scope(&source, "person");
    assert!(rt.board.ledger().operation_receipt_get(&scope, "op-1").unwrap().is_some());
}

#[tokio::test]
async fn a_thread_refused_leaves_nothing_behind_and_may_be_asked_for_again() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let source = source_on(&rt, tmp.path(), "mock");
    let refused = |fork: bool, says: &str| {
        let why = rt.handle(None, Some("site"), None, Some("op-1"), thread_call("Billing", fork)).unwrap_err();
        assert!(why.to_string().contains(says), "{why}");
        let ledger = rt.board.ledger();
        assert_eq!(ledger.projects().unwrap().len(), 1);
        let scope = cf_ledger::project_incarnation_receipt_scope(&source, "person");
        assert!(ledger.operation_receipt_get(&scope, "op-1").unwrap().is_none());
        assert!(rt.slots().values().all(|slot| slot.live.is_none()));
    };
    std::fs::remove_dir(&source.dir).unwrap();
    refused(true, "is not a folder");
    std::fs::create_dir(&source.dir).unwrap();

    rt.handle(None, Some("site"), None, None, BoardCall::ProjectClose).unwrap();
    rt.handle(None, Some("site"), None, None, BoardCall::ProjectArchive).unwrap();
    refused(true, "site is archived; restore it first before starting a thread from it");
    rt.handle(None, Some("site"), None, None, BoardCall::ProjectRestore).unwrap();

    // From a closed one, which stays closed.
    let reply = rt.handle(None, Some("site"), None, Some("op-1"), thread_call("Billing", true)).unwrap();
    let (thread, chief_failed, _) = started(&rt, reply);
    assert_eq!((chief_failed, rt.is_paused(thread.id), rt.is_paused(source.id)), (None, false, true));
}

#[tokio::test]
async fn a_terminal_that_did_not_start_is_told_in_the_reply_and_again_from_its_receipt() {
    struct Missing;
    impl Harness for Missing {
        fn id(&self) -> &'static str {
            "missing"
        }
        fn flags(&self) -> &'static [Flag] {
            &[]
        }
        fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
            LaunchSpec { program: "cf4-test-missing-program".into(), ..MockHarness("missing").launch(member) }
        }
    }
    let tmp = tempfile::tempdir().unwrap();
    let harnesses: Vec<Arc<dyn Harness>> = vec![Arc::new(Missing), Arc::new(MockHarness("mock"))];
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(NOW)), harnesses);
    let source = project_of(&rt, tmp.path(), "site");
    for (name, role, harness) in [
        ("chief", MemberRole::Chief, "missing"),
        ("c1", MemberRole::Counsel, "mock"),
        ("c2", MemberRole::Counsel, "missing"),
    ] {
        member_on(&rt, &source, name, role, harness, None);
    }
    let ask = || rt.handle(None, Some("site"), None, Some("op-1"), thread_call("Billing", false)).unwrap();
    let first = ask();
    assert_eq!(ask(), first, "a retry is told the same");
    let (thread, chief_failed, not_started) = started(&rt, first);
    assert!(chief_failed.as_deref().is_some_and(|why| why.contains("not installed")), "{chief_failed:?}");
    assert!(matches!(&not_started[..], [(member, why)] if member == "c2" && why.contains("not installed")));
    // The thread is there all the same, with the one that did start.
    assert_eq!(rt.board.ledger().members(thread.id).unwrap().len(), 3);
    assert!(rt.slots()[&PaneKey::own(named(&rt, &thread, "c1").id)].live.is_some());
}

#[tokio::test]
async fn every_member_of_a_thread_begins_a_conversation_of_its_own() {
    let tmp = tempfile::tempdir().unwrap();
    let (rt, launched) = seen_runtime(tmp.path(), &["claude"]);
    let source = source_on(&rt, tmp.path(), "claude");
    let words = |line: &str| line.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
    let ledger = rt.board.ledger();
    for (name, args) in [("chief", "--resume the-chiefs-own --verbose"), ("c1", "--verbose"), ("w1", "--continue")] {
        let member = named(&rt, &source, name);
        ledger.member_change(member.id, "claude", None, None, None, &words(args)).unwrap();
        ledger.conversation_set(member.id, None, "claude", &format!("said-by-{name}"), NOW).unwrap();
    }
    for (name, fork) in [("Billing", false), ("Search", true)] {
        launched.lock().unwrap().clear();
        let reply = rt.handle(None, Some("site"), None, None, thread_call(name, fork)).unwrap();
        let (thread, chief_failed, not_started) = started(&rt, reply);
        assert_eq!((chief_failed, not_started), (None, Vec::new()));
        // Only what names a conversation is left out, with its value.
        let args = ["chief", "c1", "w1"].map(|member| named(&rt, &thread, member).args);
        assert_eq!(args, [words("--verbose"), words("--verbose"), Vec::new()], "{name}");
        let launched = launched.lock().unwrap();
        assert_eq!(launched.len(), 3, "the Chief, the Counsel and the Coordinator");
        for (args, _) in launched.iter() {
            assert!(!args.iter().any(|arg| arg == "--resume" || arg == "--continue"), "{args:?}");
            assert!(!args.iter().any(|arg| arg.contains("said-by-") || arg == "the-chiefs-own"), "{args:?}");
        }
        let verbose = launched.iter().filter(|(args, _)| args.iter().any(|arg| arg == "--verbose")).count();
        assert_eq!(verbose, 2, "the Chief and the Counsel");
    }
}

/// The threads of a project are the person's to start, rename and be shown: to a member, its own board is
/// all there is.
#[tokio::test]
async fn a_member_starts_no_thread_and_is_told_of_none() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    let source = source_on(&rt, tmp.path(), "mock");
    let reply = rt.handle(None, Some("site"), None, None, thread_call("Billing", true)).unwrap();
    let (thread, ..) = started(&rt, reply);
    let chief = named(&rt, &thread, "chief");
    rt.board.ledger().run_grant_issue("rg-chief", chief.id, None, 2, NOW).unwrap();
    calls_from(&rt, PaneKey::own(chief.id), "rg-chief");

    for (call, says) in [
        (thread_call("Search", true), "only the person may start a thread"),
        (workspace_rename("Shop"), "rename a project"),
    ] {
        let why = rt.handle(Some("rg-chief"), None, None, Some("op-1"), call).unwrap_err();
        assert!(matches!(&why, BoardError::NotAllowed(said) if said.contains(says)), "{why:?}");
    }
    assert_eq!(rt.board.ledger().projects().unwrap().len(), 2);

    let own = listed(&rt, Some("rg-chief"));
    assert_eq!(own.iter().map(|one| one.slug.as_str()).collect::<Vec<_>>(), ["site-billing"]);
    assert_eq!((&own[0].workspace, &own[0].forked_from), (&None, &None));
    let workspace = Some(WorkspaceRef { id: source.workspace_id, name: "site".to_owned() });
    assert_eq!(
        listed(&rt, None).into_iter().map(|one| (one.slug, one.workspace, one.forked_from)).collect::<Vec<_>>(),
        [("site".to_owned(), workspace.clone(), None), ("site-billing".to_owned(), workspace, Some("site".to_owned()))]
    );
}

#[tokio::test]
async fn a_project_renamed_over_its_threads_is_announced_for_each_of_them() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(NOW)));
    source_on(&rt, tmp.path(), "mock");
    project_with_chief(&rt, tmp.path(), "other");
    for name in ["Billing", "Search"] {
        rt.handle(None, Some("site"), None, None, thread_call(name, false)).unwrap();
    }
    let slugs = ["site", "site-billing", "site-search", "other"];
    let renamed = |on: &str, call: BoardCall| {
        let mut events = rt.subscribe();
        let reply = rt.handle(None, Some(on), None, None, call).unwrap();
        let BoardReply::ProjectRenamed { project, was } = reply else { panic!("{reply:?}") };
        let told: Vec<(String, bool)> =
            std::iter::from_fn(|| events.try_recv().ok()).map(|(slug, _, in_the_list)| (slug, in_the_list)).collect();
        let told = slugs.map(|slug| told.contains(&(slug.to_owned(), true)));
        (was, project.name, project.workspace.unwrap().name, told)
    };
    let shown = |was: &str, name: &str, workspace: &str| (was.to_owned(), name.to_owned(), workspace.to_owned());

    // Named by any one of its threads. The one still of the project's name takes the new one.
    let (was, name, workspace, told) = renamed("site-billing", workspace_rename("Shop"));
    assert_eq!((was, name, workspace), shown("site", "Billing", "Shop"));
    assert_eq!(told, [true, true, true, false]);
    let names: Vec<_> = listed(&rt, None).into_iter().map(|one| one.name).collect();
    assert_eq!(names, ["Shop", "other", "Billing", "Search"]);

    // A thread's own name is told of that thread alone.
    let own = BoardCall::ProjectRename { name: "Invoices".to_owned(), workspace: false };
    let (was, name, workspace, told) = renamed("site-billing", own);
    assert_eq!((was, name, workspace), shown("Billing", "Invoices", "Shop"));
    assert_eq!(told, [false, true, false, false]);

    // A refusal names both.
    let why = rt.handle(None, Some("site-billing"), None, None, BoardCall::ProjectArchive).unwrap_err();
    assert!(why.to_string().contains("Shop / Invoices is active; close it first"), "{why}");
}

/// What a harness has written of the source's Chief, Counsel and Coordinator, and the board had not copied
/// yet, is in the hand-overs of the fork, and in what its Chief and Coordinator keep. It is read before the
/// board's turn is taken.
#[tokio::test]
async fn a_fork_holds_what_was_just_said_in_the_terminals_of_its_source() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let source = source_on(&rt, &home, "pi");
    let ledger = rt.board.ledger();
    let standing = ["chief", "c1", "cc"];
    for name in standing {
        let record = pi_record(&home, Path::new(&source.dir), &format!("of-{name}"));
        let said = serde_json::json!({"type": "message", "id": "b", "parentId": "a", "message":
            {"role": "user", "content": [{"type": "text", "text": format!("just told to {name}")}]}});
        writeln!(std::fs::OpenOptions::new().append(true).open(record).unwrap(), "{said}").unwrap();
        ledger.conversation_set(named(&rt, &source, name).id, None, "pi", &format!("of-{name}"), 103).unwrap();
    }
    let copied = || standing.map(|name| !ledger.said_of(named(&rt, &source, name).id).unwrap().is_empty());

    // One with nothing of the source's in it needs no copy.
    rt.handle(None, Some("site"), None, None, thread_call("Billing", false)).unwrap();
    assert_eq!(copied(), [false; 3]);

    let turn = rt.turn.lock().unwrap();
    let reply = std::thread::scope(|scope| {
        let fork = scope.spawn(|| rt.handle(None, Some("site"), None, None, thread_call("Search", true)).unwrap());
        let until = Instant::now() + Duration::from_secs(10);
        while copied() != [true; 3] && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!((copied(), ledger.projects().unwrap().len()), ([true; 3], 2));
        drop(turn);
        fork.join().unwrap()
    });
    let (thread, ..) = started(&rt, reply);
    let messages = ledger.messages_of(thread.id).unwrap();
    for name in standing {
        let to = Party::Member(named(&rt, &thread, name).id);
        let handed: Vec<_> = messages.iter().filter(|message| message.to == to).collect();
        let words = format!("just told to {name}");
        assert!(matches!(&handed[..], [one] if one.body.contains(&words)), "{name}: {handed:?}");
        let kept = frozen_of(&rt, &named(&rt, &thread, name));
        let last = kept.iter().flat_map(|copy| &copy.lines).last().map(|line| line.text.as_str());
        assert_eq!((kept.len(), last), if name == "c1" { (0, None) } else { (1, Some(words.as_str())) }, "{name}");
    }
}

/// A terminal nothing was said in yet has no record: a fork made then says of none that it could not be copied. Of
/// one that was used, it does.
#[tokio::test]
async fn a_fork_misses_nothing_of_a_terminal_that_was_not_used() {
    for used in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
        let telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        let chief = chief_in_a_kept_session(&rt, tmp.path(), "claude", Some("sess-a"), telling);
        live_mut(&rt, PaneKey::own(chief.id), |live| live.session_used = used);
        let reply = rt.handle(None, Some("p"), None, None, thread_call("Billing", true)).unwrap();
        let (fork, ..) = started(&rt, reply);
        let keeper = named(&rt, &fork, "chief");
        assert_eq!(frozen_of(&rt, &keeper).len(), usize::from(used));
        let handed = rt.board.ledger().messages_of(fork.id).unwrap().remove(0);
        assert_eq!(handed.body.contains("Nothing the user and you said there is recorded."), !used, "{}", handed.body);
        assert_eq!(handed.body.contains("it could not be copied."), used, "{}", handed.body);
    }
}

/// What a fork keeps is whole as it is: no harness has a record of it to look for, as the host starts or as its
/// history is read, and why one of them is not whole is never written over.
#[tokio::test]
async fn what_a_fork_keeps_is_never_copied_again() {
    let tmp = tempfile::tempdir().unwrap();
    let home = cf_base::paths::canonical(tmp.path()).unwrap();
    let rt = runtime(&home);
    let source = source_on(&rt, &home, "pi");
    let chief = named(&rt, &source, "chief");
    let earlier = EarlierConversation {
        harness: "pi".into(),
        name: Some("left".into()),
        model: None,
        effort: None,
        began_at_ms: Some(100),
        ended_at_ms: 200,
        cut: false,
        task_id: None,
        origin_thread: None,
    };
    rt.board.ledger().earlier_conversation_add(chief.id, &earlier).unwrap();
    copied_said(&rt, &chief, ("pi", "left"), &[(Sayer::Person, "Said there.")], 150, Some("its end was not read"));
    let fork = forked(&rt, &source, "Billing");
    let keeper = named(&rt, &fork, "chief");
    let kept = frozen_of(&rt, &keeper);
    assert!(matches!(&kept[..], [one] if one.missing.as_deref() == Some("its end was not read")), "{kept:?}");
    drop(rt);

    let rt = runtime(&home);
    for _ in 0..2 {
        // What the host copies as it starts, and before it tells a history.
        let copies = rt.said_conversations(keeper.id);
        assert!(copies.iter().all(|copy| !copy.of.name.starts_with("fork:")), "a copy of what the fork keeps");
        rt.copy_said(&copies);
        let call = BoardCall::History {
            message_id: None,
            of: Some("chief".into()),
            page: None,
            find: None,
            tools: false,
            before: None,
            limit: None,
            participant: None,
            dialogue: false,
        };
        let BoardReply::History { text, .. } = rt.handle(None, Some(&fork.slug), None, None, call).unwrap() else {
            panic!("expected History");
        };
        assert!(text.contains("Said there.") && text.contains("its end was not read"), "{text}");
        assert_eq!(frozen_of(&rt, &keeper), kept);
    }
}
