//! `BCC-05` / `BCC-A6`: a Chief or a Counsel sees the team it may see before it acts on
//! its next turn: told by the turn's own hook (`TeamNews`, `cf4 session-role --turn`) whether the
//! person typed or the board did, or with its next read; once, in whichever order; the whole team
//! in a conversation told none yet, and what changed since in one it was. An idle seat is never
//! woken or typed to for it, and what waits for it is left as it was.

use super::*;

/// The project `p` with a Chief at `rg-chief` in a live terminal of its own that has read once,
/// told the team as it stands (`w1`, a worker, and itself).
fn told_chief(rt: &Arc<BoardRuntime>, tmp: &Path) -> (cf_ledger::Project, cf_ledger::Member, PaneKey) {
    let p = project_of(rt, tmp, "p");
    let chief = member_on(rt, &p, "chief", MemberRole::Chief, "mock", None);
    member_on(rt, &p, "w1", MemberRole::Worker, "mock", None);
    (p.clone(), chief.clone(), standing_seat(rt, &p, &chief, "rg-chief", true))
}

/// `member`'s own live terminal at `grant`, briefed as the board stands, that has read once and
/// been told the team as it stands where `told`; told none yet otherwise.
fn standing_seat(
    rt: &BoardRuntime,
    p: &cf_ledger::Project,
    member: &cf_ledger::Member,
    grant: &str,
    told: bool,
) -> PaneKey {
    rt.board.ledger().run_grant_issue(grant, member.id, None, 1, 10_000).unwrap();
    let brief = rt.role_brief_for(member, member.role, text::Channel::Cli);
    let mut live = dummy_live_pane(grant, grant, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
    live.has_read = true;
    live.brief_revision = fnv1a_64(brief.as_bytes());
    live.launch_revision = live.brief_revision;
    live.team_told = told.then(|| rt.roster_of(p.id, member));
    let key = PaneKey::own(member.id);
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    key
}

/// What the turn's hook is told by `grant`'s terminal's host: its news and the revision to say
/// it was handed on by.
fn asked(rt: &Arc<BoardRuntime>, grant: &str) -> (Option<String>, Option<String>) {
    match rt
        .handle(
            Some(grant),
            Some("p"),
            None,
            None,
            BoardCall::TeamNews { told: None, compacted: false, role_given: false },
        )
        .unwrap()
    {
        BoardReply::TeamNews { news, revision } => (news, revision),
        other => panic!("expected TeamNews, got {other:?}"),
    }
}

/// The turn's hook saying it handed on the news of `revision`: nothing is answered.
fn handed_on(rt: &Arc<BoardRuntime>, grant: &str, revision: &str) {
    let told = BoardCall::TeamNews { told: Some(revision.to_owned()), compacted: false, role_given: false };
    let reply = rt.handle(Some(grant), Some("p"), None, None, told).unwrap();
    assert_eq!(reply, BoardReply::TeamNews { news: None, revision: None });
}

/// The turn's hook, as it runs: asked, then handed on. The news it handed on.
pub(super) fn turn_starts(rt: &Arc<BoardRuntime>, grant: &str) -> Option<String> {
    let (news, revision) = asked(rt, grant);
    assert_eq!(news.is_some(), revision.is_some());
    if let Some(revision) = revision {
        handed_on(rt, grant, &revision);
    }
    news
}

/// What `member`'s read carries beside its messages, `(standing, messages brought)`, its turn
/// ended after.
fn read(rt: &Arc<BoardRuntime>, key: PaneKey, grant: &str) -> (Option<String>, Vec<String>) {
    let reply = rt.handle(Some(grant), Some("p"), None, None, BoardCall::Inbox).unwrap();
    live_of(rt, key, |live| live.read_this_turn = None);
    match reply {
        BoardReply::Inbox { standing, messages, .. } => (standing, messages.into_iter().map(|m| m.id).collect()),
        other => panic!("expected Inbox, got {other:?}"),
    }
}

fn live_of<T>(rt: &BoardRuntime, key: PaneKey, f: impl FnOnce(&mut LivePane) -> T) -> T {
    f(rt.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()).expect("a live pane"))
}

/// Started on its conversation by name (`Named::AsAsked`), each launch's `pre_turn` noted; its
/// sessions found on disk as Codex's are, and its record a file named so in the project.
pub(super) struct KeptHarness(pub(super) Arc<std::sync::Mutex<Vec<bool>>>);

impl Harness for KeptHarness {
    fn id(&self) -> &'static str {
        "kept"
    }
    fn flags(&self) -> &'static [Flag] {
        &[]
    }
    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        self.0.lock().unwrap().push(member.pre_turn);
        LaunchSpec { conversation: Named::AsAsked, ..MockHarness("kept").launch(member) }
    }
    fn session_scan(&self) -> Option<cf_harness::scan::SessionScan> {
        cf_harness::Codex.session_scan()
    }
    fn record_at(
        &self,
        place: &cf_harness::record::RecordPlace<'_>,
        name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        Ok(cf_harness::record::RecordAt::File(place.cwd.join(name)))
    }
}

/// A runtime with [`KeptHarness`] and the mock harness.
fn kept_runtime(tmp: &Path) -> Arc<BoardRuntime> {
    let kept = Arc::new(KeptHarness(Arc::default()));
    make_runtime_with(tmp, Arc::new(ManualClock::at(10_000)), vec![kept, Arc::new(MockHarness("mock"))])
}

/// `key`'s terminal ended, its slot as a stop leaves it: what this host last told the
/// conversation it was in is kept there.
fn ended(rt: &BoardRuntime, key: PaneKey) {
    rt.slots().get_mut(&key).unwrap().live = None;
}

/// `name`'s terminal, `key`, started again by this host, taking up the conversation written down
/// for it (its record on disk): the grant of its new terminal.
pub(super) fn started_again(rt: &Arc<BoardRuntime>, key: PaneKey, name: &str) -> String {
    rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: name.into() }).unwrap();
    live_of(rt, key, |live| {
        assert!(live.took_up.is_some(), "{name} took its conversation up");
        live.grant.clone()
    })
}

fn add(name: &str, role: MemberRole) -> BoardCall {
    BoardCall::MemberAdd {
        session_id: None,
        name: name.into(),
        role,
        tier: role.takes_tasks().then_some(Tier::Standard),
        harness: "mock".into(),
        model: None,
        effort: None,
        read: None,
        args: Vec::new(),
        is_consensus_coordinator: false,
        in_consensus: false,
    }
}

/// What of a seat's terminal a team change or its news may never touch: how it is told what
/// waits (and whether a line is typed to it), whether it was told so, and what waits, in order.
fn untouched(rt: &BoardRuntime, key: PaneKey) -> (Telling, bool, bool, Vec<i64>) {
    let slots = rt.slots();
    let slot = &slots[&key];
    let live = slot.live.as_ref().unwrap();
    let telling = (live.telling.clone(), slot.told_unread, live.has_read);
    drop(slots);
    let unread = rt.board.ledger().unread_for_member(key.member).unwrap().into_iter().map(|m| m.id).collect();
    (telling.0, telling.1, telling.2, unread)
}

/// Two Designers hired while the Chief sits idle: no message is written, nothing is typed and no
/// turn is started for it. Its next turn's hook is handed both, in one news, once.
#[tokio::test]
async fn two_designers_hired_on_an_idle_chief_are_its_next_turns_news_and_wake_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let (p, chief, key) = told_chief(&rt, tmp.path());
    rt.reported(key, "rg-chief", Some((ProgramState::Idle, None)));
    let before = untouched(&rt, key);
    let messages = rt.board.ledger().messages_of(p.id).unwrap().len();

    rt.handle(None, Some("p"), None, None, add("d1", MemberRole::Designer)).unwrap();
    rt.handle(None, Some("p"), None, None, add("d2", MemberRole::Designer)).unwrap();
    rt.step(key);
    assert_eq!(untouched(&rt, key), before, "an idle Chief is neither woken nor typed to");
    assert_eq!(rt.board.ledger().messages_of(p.id).unwrap().len(), messages, "no message written");
    assert_eq!(rt.board.ledger().turn_under_way(chief.id).unwrap(), None);

    let news = turn_starts(&rt, "rg-chief").expect("both Designers, told as the turn starts");
    assert!(news.starts_with("The team changed since you last saw it:\n"), "{news}");
    assert!(news.contains("\n+ @d1: designer (standard)") && news.contains("\n+ @d2: designer (standard)"), "{news}");
    assert!(news.ends_with("\nStaffed delegatable roles now: designer, worker."), "{news}");
    // Once: not by the next turn's hook, nor with its next read, nor its brief again.
    assert_eq!(asked(&rt, "rg-chief"), (None, None));
    let BoardReply::Inbox { brief, standing, .. } =
        rt.handle(Some("rg-chief"), Some("p"), None, None, BoardCall::Inbox).unwrap()
    else {
        panic!("expected Inbox");
    };
    assert_eq!((brief, standing), (None, None));
    assert_eq!(untouched(&rt, key).3, before.3);
}

/// A project begun with its Chief alone: the Chief, and a Counsel hired later, are each told in the
/// terminals they run in of every change after it, with the roles staffed then: the Counsel, the
/// first worker from none, that worker gone, and the Counsel gone.
#[tokio::test]
async fn a_chief_alone_and_a_counsel_hired_later_are_told_of_every_change_in_the_terminals_they_run_in() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_with_chief(&rt, tmp.path(), "p");
    let chief = rt.board.ledger().chief(p.id).unwrap().unwrap();
    let chief_key = standing_seat(&rt, &p, &chief, "rg-chief", true);
    let change = |call: BoardCall| rt.handle(None, Some("p"), None, None, call).unwrap();
    let remove = |name: &str| BoardCall::MemberRemove { name: name.into() };
    let news = |line: &str, staffed: &str| Some(format!("The team changed since you last saw it:\n{line}\n{staffed}"));

    change(add("counsel1", MemberRole::Counsel));
    assert_eq!(
        turn_starts(&rt, "rg-chief"),
        Some("The team changed since you last saw it:\n+ @counsel1: counsel".into())
    );
    let counsel = rt.board.ledger().member_by_name(p.id, "counsel1").unwrap().unwrap();
    let counsel_key = standing_seat(&rt, &p, &counsel, "rg-counsel", true);

    change(add("w1", MemberRole::Worker));
    for grant in ["rg-chief", "rg-counsel"] {
        let added = if grant == "rg-chief" {
            news("+ @w1: worker (standard)", "Staffed delegatable roles now: worker.")
        } else {
            Some("The team changed since you last saw it:\n+ @w1: worker (standard)".into())
        };
        assert_eq!(turn_starts(&rt, grant), added, "{grant}");
    }
    change(remove("w1"));
    for grant in ["rg-chief", "rg-counsel"] {
        let removed = if grant == "rg-chief" {
            news("- @w1: worker (standard)", "No delegatable roles are staffed right now — handle work directly.")
        } else {
            Some("The team changed since you last saw it:\n- @w1: worker (standard)".into())
        };
        assert_eq!(turn_starts(&rt, grant), removed, "{grant}");
        assert_eq!(asked(&rt, grant), (None, None), "{grant}: told once");
    }
    for (key, pane) in [(chief_key, "rg-chief"), (counsel_key, "rg-counsel")] {
        assert_eq!(live_of(&rt, key, |live| live.pane_id.clone()), pane, "the terminal it began in");
    }
    change(remove("counsel1"));
    assert_eq!(
        turn_starts(&rt, "rg-chief"),
        Some("The team changed since you last saw it:\n- @counsel1: counsel".into())
    );
}

/// Asking and handing on the team news leaves what waits for the seat as it was: its unread
/// messages in their order and unread, how it is told of them, and anything typed in its
/// terminal (the host types nothing for it). Its next read brings the first that waits.
#[tokio::test]
async fn the_turns_news_leaves_the_draft_the_order_and_what_is_unread_as_they_were() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let (p, chief, key) = told_chief(&rt, tmp.path());
    rt.board.say(&Caller::Person, &p, "chief", "First.").unwrap();
    rt.board.say(&Caller::Person, &p, "chief", "Second.").unwrap();
    live_of(&rt, key, |live| live.had_person_input = true);
    let before = untouched(&rt, key);
    assert_eq!(before.3.len(), 2);

    rt.handle(None, Some("p"), None, None, add("w2", MemberRole::Worker)).unwrap();
    let news = turn_starts(&rt, "rg-chief").unwrap();
    assert!(news.contains("+ @w2: worker (standard)"), "{news}");
    assert_eq!(untouched(&rt, key), before);
    assert!(live_of(&rt, key, |live| live.had_person_input && live.read_this_turn.is_none()));

    let (standing, brought) = read(&rt, key, "rg-chief");
    assert_eq!(standing, None, "handed on already");
    assert_eq!(brought, [cf_proto::board::message_label(before.3[0])]);
    assert_eq!(rt.board.ledger().unread_for_member(chief.id).unwrap().len(), 1);
}

/// Told once whichever comes first: the turn's hook, then the read; the read, then the hook. News
/// asked and never said to be handed on is the read's; a late word of it changes nothing.
#[tokio::test]
async fn the_team_is_told_once_whether_the_hook_or_the_read_comes_first() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let (_p, _chief, key) = told_chief(&rt, tmp.path());
    let hire = |name: &str| {
        rt.handle(None, Some("p"), None, None, add(name, MemberRole::Worker)).unwrap();
        format!("+ @{name}: worker (standard)")
    };

    // The hook, then the read.
    let w2 = hire("w2");
    assert!(turn_starts(&rt, "rg-chief").unwrap().contains(&w2));
    assert_eq!(read(&rt, key, "rg-chief").0, None);

    // The read, then the hook.
    let w3 = hire("w3");
    assert!(read(&rt, key, "rg-chief").0.unwrap().contains(&w3));
    assert_eq!(asked(&rt, "rg-chief"), (None, None));

    // Asked, the hook never saying it handed it on (its harness dropped it): the read tells it.
    let w4 = hire("w4");
    let (news, late) = asked(&rt, "rg-chief");
    let news = news.unwrap();
    assert!(news.contains(&w4));
    // Asked again before either: the same news, under the same revision.
    assert_eq!(asked(&rt, "rg-chief"), (Some(news.clone()), late.clone()));
    assert_eq!(read(&rt, key, "rg-chief").0, Some(news));
    assert!(live_of(&rt, key, |live| live.team_offered.is_none()));
    // Said late, after another change was asked for: the other is still to be handed on.
    let w5 = hire("w5");
    let (next, revision) = asked(&rt, "rg-chief");
    let next = next.unwrap();
    assert!(next.contains(&w5) && !next.contains(&w4), "{next}");
    assert_ne!(revision, late);
    handed_on(&rt, "rg-chief", &late.unwrap());
    assert_eq!(asked(&rt, "rg-chief"), (Some(next.clone()), revision.clone()));
    // A word of a revision never given: nothing.
    handed_on(&rt, "rg-chief", "0000000000000000");
    handed_on(&rt, "rg-chief", &revision.unwrap());
    assert_eq!(asked(&rt, "rg-chief"), (None, None));
    assert_eq!(read(&rt, key, "rg-chief").0, None);
}

/// A conversation told nothing of the team yet is told it whole, by the turn's hook or with its
/// first read (after what it was given of where it left off); a `/clear` begins one such; a
/// terminal started again on the conversation it was told in is told what changed since only.
#[tokio::test]
async fn a_conversation_told_no_team_yet_is_told_it_whole_once() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let whole = "Your team as it stands:\n@chief: chief\n@w1: worker (standard)\n\
                 Staffed delegatable roles now: worker.";

    // The first read after launch: after where it left off, the team whole.
    let key = standing_seat(&rt, &p, &chief, "rg-chief", false);
    live_of(&rt, key, |live| {
        live.has_read = false;
        live.cut_turn_at_start = Some("previous interruption".to_owned());
    });
    assert_eq!(read(&rt, key, "rg-chief").0.as_deref(), Some(format!("previous interruption\n\n{whole}").as_str()));
    assert_eq!(read(&rt, key, "rg-chief").0, None);
    assert_eq!(asked(&rt, "rg-chief"), (None, None));

    // The person types first in a new terminal: the turn's hook hands it the team whole, and the
    // first read gives no team again.
    let key = standing_seat(&rt, &p, &chief, "rg-chief-2", false);
    live_of(&rt, key, |live| live.has_read = false);
    assert_eq!(turn_starts(&rt, "rg-chief-2").as_deref(), Some(whole));
    assert_eq!(read(&rt, key, "rg-chief-2").0, None);

    // A `/clear` in it (its session switched): the next turn is told the team whole again.
    rt.on_session_switched(key, "s-2");
    assert!(live_of(&rt, key, |live| live.team_told.is_none() && live.team_offered.is_none()));
    assert_eq!(turn_starts(&rt, "rg-chief-2").as_deref(), Some(whole));
}

/// Where the conversation a terminal is in is known, the team it was told is kept with its name:
/// started on it as named, its harness naming it to the board, or its record naming it once its
/// turn ends. A conversation not kept is kept with nothing; a switch forgets it.
#[tokio::test]
async fn the_team_a_conversation_was_told_is_kept_with_its_name() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    let key = standing_seat(&rt, &p, &chief, "rg-chief", false);
    let roster = rt.roster_of(p.id, &chief);
    let kept = || rt.slots()[&key].last_team_told.clone();
    let told_anew = || {
        live_of(&rt, key, |live| live.team_told = None);
        turn_starts(&rt, "rg-chief").unwrap();
    };

    // Not kept: nothing.
    told_anew();
    assert_eq!(kept(), None);
    // Started on a new conversation by name (`Named::AsAsked`): kept with it from the first
    // read, before that name is written down.
    live_of(&rt, key, |live| live.to_keep = Some((None, "mock".to_owned(), "sess-new".to_owned())));
    live_of(&rt, key, |live| live.team_told = None);
    assert!(read(&rt, key, "rg-chief").0.is_some());
    assert_eq!(kept(), Some(("sess-new".to_owned(), roster.clone())));
    live_of(&rt, key, |live| live.to_keep = None);
    // Named by its harness to the board, and written down.
    rt.board.ledger().conversation_set(chief.id, None, "mock", "c-9", 1_000).unwrap();
    told_anew();
    assert_eq!(kept(), Some(("c-9".to_owned(), roster.clone())));
    // Named by its record as the turn ends, after it was told.
    rt.board.ledger().conversation_set(chief.id, None, "mock", "d-1", 1_000).unwrap();
    rt.team_told_kept(key);
    assert_eq!(kept(), Some(("d-1".to_owned(), roster)));
    // Switched: forgotten.
    rt.on_session_switched(key, "s-2");
    assert_eq!(kept(), None);
}

/// The person types in a new terminal before its first read, the team having changed since its
/// launch: the turn's hook hands it the team whole, and says its brief is to be read again only
/// where that changed; its first read then gives neither again. A terminal launched with no brief is
/// told by the hook to read it first, before the team: its first read brings it all the same.
#[tokio::test]
async fn a_turn_before_the_first_read_is_told_the_team_whole_and_whether_its_brief_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let key = PaneKey::own(chief.id);
    let launched = |grant: &str, briefed: bool, brief_revision: Option<u64>| {
        standing_seat(&rt, &p, &chief, grant, false);
        live_of(&rt, key, |live| {
            live.has_read = false;
            live.briefed = briefed;
            live.role_in_harness = briefed;
            live.brief_revision = brief_revision.unwrap_or(live.brief_revision);
        });
    };
    let first_read = |key, grant: &str| {
        let BoardReply::Inbox { brief, standing, .. } =
            rt.handle(Some(grant), Some("p"), None, None, BoardCall::Inbox).unwrap()
        else {
            panic!("expected Inbox");
        };
        live_of(&rt, key, |live| live.read_this_turn = None);
        (brief.is_some(), standing)
    };
    launched("rg-chief", true, None);
    rt.handle(None, Some("p"), None, None, add("t1", MemberRole::Tester)).unwrap();
    let whole = "Your team as it stands:\n@chief: chief\n@t1: tester (standard)\n\
                 @w1: worker (standard)\nStaffed delegatable roles now: tester, worker.";
    assert_eq!(turn_starts(&rt, "rg-chief").as_deref(), Some(whole));
    assert_eq!(first_read(key, "rg-chief"), (false, None));

    // Launched with a brief that is not the one it has now.
    launched("rg-chief-1", true, Some(1));
    assert_eq!(turn_starts(&rt, "rg-chief-1"), Some(format!("{whole}\nYour role brief changed: read it again.")));
    assert_eq!(first_read(key, "rg-chief-1"), (false, None));

    // Launched with no brief.
    launched("rg-chief-2", false, None);
    let read_first = text::read_role_brief_first(text::Channel::Cli);
    assert_eq!(turn_starts(&rt, "rg-chief-2"), Some(format!("{read_first}\n\n{whole}")));
    assert_eq!(first_read(key, "rg-chief-2"), (true, None));
}

/// The turn's hook names the session it runs in, as the quiet hook did before it (agy's
/// `PreInvocation` runs `--turn` alone): the name is written down as it is heard, and a session
/// begun anew in the terminal (a `/clear`) is told the team whole, kept under its own name.
#[tokio::test]
async fn the_turns_hook_names_its_session_and_one_begun_anew_is_told_the_team_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let (p, chief, key) = told_chief(&rt, tmp.path());
    live_of(&rt, key, |live| live.session_slot = Some((None, "mock".to_owned())));
    let in_session = |session: &str, told: Option<String>| match rt
        .handle(
            Some("rg-chief"),
            Some("p"),
            Some(session),
            None,
            BoardCall::TeamNews { told, compacted: false, role_given: false },
        )
        .unwrap()
    {
        BoardReply::TeamNews { news, revision } => (news, revision),
        other => panic!("expected TeamNews, got {other:?}"),
    };
    let written = || rt.board.ledger().conversation_of(chief.id, None).unwrap().map(|(_, name)| name);

    assert_eq!(in_session("s-1", None), (None, None));
    assert_eq!(written().as_deref(), Some("s-1"));
    rt.handle(None, Some("p"), None, None, add("w2", MemberRole::Worker)).unwrap();
    let (news, revision) = in_session("s-1", None);
    assert_eq!(news.as_deref(), Some("The team changed since you last saw it:\n+ @w2: worker (standard)"));
    in_session("s-1", revision);
    let roster = rt.roster_of(p.id, &chief);
    assert_eq!(rt.slots()[&key].last_team_told, Some(("s-1".to_owned(), roster.clone())));

    // A `/clear`: the hook names the new session.
    let (news, revision) = in_session("s-2", None);
    assert_eq!(written().as_deref(), Some("s-2"));
    assert_eq!(
        news.as_deref(),
        Some(
            "Your team as it stands:\n@chief: chief\n@w1: worker (standard)\n@w2: worker (standard)\n\
             Staffed delegatable roles now: worker."
        )
    );
    in_session("s-2", revision);
    assert_eq!(rt.slots()[&key].last_team_told, Some(("s-2".to_owned(), roster)));
    assert_eq!(in_session("s-2", None), (None, None));
}

/// A Chief's terminal started again on the conversation it was told the team in is told what
/// changed since alone; on another conversation, or a new one, the team whole. The launch asks
/// for the turn's hook for a standing seat's own terminal alone (`MemberLaunch::pre_turn`).
#[tokio::test]
async fn a_terminal_started_again_on_its_conversation_keeps_the_team_it_was_told() {
    // `told_in`: the conversation the team was last told in here; `written`: the one the Chief
    // is in, its record on disk. What its new terminal was told, and whether it took it up.
    let start = |told_in: Option<&str>, written: Option<&str>| {
        let tmp = tempfile::tempdir().unwrap();
        let pre_turn = Arc::new(std::sync::Mutex::new(Vec::new()));
        let harness = Arc::new(KeptHarness(pre_turn.clone()));
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![harness]);
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "kept", None);
        let key = PaneKey::own(chief.id);
        if let Some(name) = written {
            rt.board.ledger().conversation_set(chief.id, None, "kept", name, 100).unwrap();
            std::fs::write(Path::new(&p.dir).join(name), "said").unwrap();
        }
        let roster = rt.roster_of(p.id, &chief);
        let told = told_in.map(|name| (name.to_owned(), roster.clone()));
        rt.slots().insert(key, TerminalSlot { last_team_told: told, ..Default::default() });
        rt.handle(None, Some("p"), None, None, BoardCall::MemberStart { name: "chief".into() }).unwrap();
        let (team_told, took_up) = live_of(&rt, key, |live| (live.team_told.clone(), live.took_up.is_some()));
        assert_eq!(*pre_turn.lock().unwrap(), [true]);
        (team_told.map(|told| told == roster), took_up)
    };
    assert_eq!(start(Some("old"), Some("old")), (Some(true), true), "the same conversation");
    assert_eq!(start(Some("other"), Some("old")), (None, true), "another conversation");
    assert_eq!(start(Some("old"), None), (None, false), "a new conversation");
    assert_eq!(start(None, Some("old")), (None, true), "never told here");
}

/// Members removed and changes undone before the seat was told are told as what changed between
/// what it was told and what is now: one news, a line a member; a change undone is no line.
#[tokio::test]
async fn removals_and_changes_made_together_are_told_as_one_news_of_what_differs() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    member_on(&rt, &p, "w2", MemberRole::Worker, "mock", None);
    standing_seat(&rt, &p, &chief, "rg-chief", true);
    let tier = |name: &str, tier| {
        rt.handle(None, Some("p"), None, None, BoardCall::MemberTier { name: name.into(), tier }).unwrap();
    };

    tier("w1", Tier::Complex);
    tier("w1", Tier::Standard);
    tier("w2", Tier::Light);
    tier("w2", Tier::Complex);
    rt.handle(None, Some("p"), None, None, BoardCall::MemberRemove { name: "w1".into() }).unwrap();
    rt.handle(None, Some("p"), None, None, add("w3", MemberRole::Worker)).unwrap();
    assert_eq!(
        turn_starts(&rt, "rg-chief").as_deref(),
        Some(
            "The team changed since you last saw it:\n\
             ~ @w2: worker (standard) → worker (complex)\n\
             + @w3: worker (standard)\n\
             - @w1: worker (standard)"
        )
    );
    assert_eq!(asked(&rt, "rg-chief"), (None, None));
}

/// A Counsel is handed nothing of a sibling Counsel, as the board hides it from it, by the
/// turn's hook as with its read; the team it is told whole leaves it out. The Chief is told it.
/// The person, and a member that is no standing seat, are handed no news.
#[tokio::test]
async fn a_counsels_turn_is_handed_nothing_of_a_sibling_counsel() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let (p, _chief, _) = told_chief(&rt, tmp.path());
    let counsel1 = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    standing_seat(&rt, &p, &counsel1, "rg-counsel1", false);
    member_on(&rt, &p, "counsel2", MemberRole::Counsel, "mock", None);

    let whole = turn_starts(&rt, "rg-counsel1").unwrap();
    assert_eq!(whole, "Your team as it stands:\n@chief: chief\n@counsel1: counsel\n@w1: worker (standard)");
    let chief_told = turn_starts(&rt, "rg-chief").unwrap();
    assert!(chief_told.contains("+ @counsel1: counsel\n+ @counsel2: counsel"), "{chief_told}");
    // A sibling removed, another hired: nothing to the Counsel, each to the Chief.
    rt.handle(None, Some("p"), None, None, BoardCall::MemberRemove { name: "counsel2".into() }).unwrap();
    assert_eq!(asked(&rt, "rg-counsel1"), (None, None));
    assert!(turn_starts(&rt, "rg-chief").unwrap().ends_with("\n- @counsel2: counsel"));
    rt.handle(None, Some("p"), None, None, add("counsel3", MemberRole::Counsel)).unwrap();
    assert_eq!(asked(&rt, "rg-counsel1"), (None, None));
    assert!(turn_starts(&rt, "rg-chief").unwrap().contains("\n+ @counsel3: counsel"));
    rt.handle(None, Some("p"), None, None, add("w2", MemberRole::Worker)).unwrap();
    let told = turn_starts(&rt, "rg-counsel1").unwrap();
    assert!(told.contains("+ @w2: worker (standard)") && !told.contains("counsel"), "{told}");

    // The person: not for it. A worker, and a seat with no terminal: no news.
    let person =
        rt.handle(None, Some("p"), None, None, BoardCall::TeamNews { told: None, compacted: false, role_given: false });
    assert!(matches!(person, Err(BoardError::NotAllowed(_))), "{person:?}");
    let w1 = rt.board.ledger().member_by_name(p.id, "w1").unwrap().unwrap();
    standing_seat(&rt, &p, &w1, "rg-w1", false);
    assert_eq!(asked(&rt, "rg-w1"), (None, None));
    let counsel3 = rt.board.ledger().member_by_name(p.id, "counsel3").unwrap().unwrap();
    rt.slots().remove(&PaneKey::own(counsel3.id));
    rt.board.ledger().run_grant_issue("rg-counsel3", counsel3.id, None, 1, 10_000).unwrap();
    assert_eq!(asked(&rt, "rg-counsel3"), (None, None));
}

/// The turn's hook of a terminal whose working folder is no project (agy runs its hooks in the
/// launch's own folder) is handed its own project's news: a member's project is its own.
#[tokio::test]
async fn the_turns_news_is_of_the_members_own_project_wherever_its_hook_runs() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let (_p, _chief, _) = told_chief(&rt, tmp.path());
    rt.handle(None, Some("p"), None, None, add("w2", MemberRole::Worker)).unwrap();
    let launch_folder = tmp.path().join("launches/chief/role");
    let call = BoardCall::TeamNews { told: None, compacted: false, role_given: false };
    let reply = rt.handle(Some("rg-chief"), Some(&launch_folder.to_string_lossy()), Some("c-1"), None, call).unwrap();
    let BoardReply::TeamNews { news: Some(news), revision: Some(_) } = reply else {
        panic!("expected news, got {reply:?}");
    };
    assert!(news.contains("+ @w2: worker (standard)"), "{news}");
}

/// Editing the model of one Counsel and adding another tells the idle Chief only about the new member.
/// Model and harness changes stay private, even across a restart.
/// Started again by this host on its conversation, it is told nothing it was told, and what changed
/// while it was stopped alone.
#[tokio::test]
async fn two_counsel_same_role_edit_and_addition_on_idle_chief_without_inbox_read() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = kept_runtime(tmp.path());
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "kept", None);
    member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    // The conversation it is in, written down, its record on disk: what a start again takes up.
    rt.board.ledger().conversation_set(chief.id, None, "kept", "c-1", 100).unwrap();
    std::fs::write(Path::new(&p.dir).join("c-1"), "said").unwrap();
    let key = standing_seat(&rt, &p, &chief, "rg-chief", false);
    let knows = turn_starts(&rt, "rg-chief").unwrap();
    assert!(knows.starts_with("Your team as it stands:\n") && knows.contains("\n@counsel1: counsel"), "{knows}");
    rt.reported(key, "rg-chief", Some((ProgramState::Idle, None)));
    live_of(&rt, key, |live| live.had_person_input = true);

    let brief_now = || {
        let brief = rt.role_brief_for(&chief, chief.role, text::Channel::Cli);
        fnv1a_64(brief.as_bytes())
    };
    let brief = brief_now();
    let messages = || {
        let all = rt.board.ledger().messages_of(p.id).unwrap();
        all.iter().filter(|m| m.to == cf_ledger::Party::Member(chief.id)).count()
    };
    // A change made while the Chief sits idle: it is neither woken nor typed to, and nothing is
    // written to it or left unread; what is typed in its terminal stays.
    let while_idle = |change: BoardCall| {
        let before = (untouched(&rt, key), messages());
        rt.handle(None, Some("p"), None, None, change).unwrap();
        rt.step(key);
        assert_eq!((untouched(&rt, key), messages()), before, "an idle Chief is neither woken nor typed to");
        assert!(before.0 .3.is_empty(), "nothing unread");
        assert_eq!(rt.board.ledger().turn_under_way(chief.id).unwrap(), None);
        assert!(live_of(&rt, key, |live| live.had_person_input && live.read_this_turn.is_none()));
    };
    let counsel1_on = |harness: &str, model: Option<&str>| BoardCall::MemberChange {
        name: "counsel1".into(),
        new_name: None,
        harness: harness.into(),
        model: model.map(str::to_owned),
        effort: None,
        read: None,
        args: Vec::new(),
    };

    let was = rt.roster_of(p.id, &chief);
    while_idle(counsel1_on("mock", Some("m2")));
    while_idle(add("counsel2", MemberRole::Counsel));
    assert_eq!(brief_now(), brief, "its brief is as it was");
    let now = rt.roster_of(p.id, &chief);
    assert_eq!(was["counsel1"], now["counsel1"]);
    let news = turn_starts(&rt, "rg-chief").expect("@counsel2, told as the turn starts");
    assert_eq!(news, "The team changed since you last saw it:\n+ @counsel2: counsel");
    assert_eq!(asked(&rt, "rg-chief"), (None, None));
    assert_eq!(read(&rt, key, "rg-chief"), (None, Vec::new()));

    // @counsel1 switched to another harness while it sits idle (its work handed over to it there):
    // no team news.
    let switch = BoardCall::MemberSwitch {
        name: "counsel1".into(),
        harness: "kept".into(),
        model: None,
        effort: None,
        read: None,
        now: false,
        skip_history: false,
    };
    while_idle(switch);
    assert_eq!(brief_now(), brief);
    assert_eq!(now, rt.roster_of(p.id, &chief));
    assert_eq!(turn_starts(&rt, "rg-chief"), None);
    assert_eq!(asked(&rt, "rg-chief"), (None, None));

    // @counsel2 removed while it sits idle: its next turn's news, once.
    while_idle(BoardCall::MemberRemove { name: "counsel2".into() });
    assert_eq!(
        turn_starts(&rt, "rg-chief"),
        Some(format!("The team changed since you last saw it:\n- @counsel2: {}", now["counsel2"]))
    );
    assert_eq!(asked(&rt, "rg-chief"), (None, None));
    assert_eq!(read(&rt, key, "rg-chief"), (None, Vec::new()));

    // Started again on its conversation, nothing changed: told nothing.
    assert_eq!(rt.slots()[&key].last_team_told, Some(("c-1".to_owned(), rt.roster_of(p.id, &chief))));
    ended(&rt, key);
    let grant = started_again(&rt, key, "chief");
    assert_eq!(asked(&rt, &grant), (None, None));
    // @counsel1 changed model while it was stopped: no news.
    ended(&rt, key);
    rt.handle(None, Some("p"), None, None, counsel1_on("kept", Some("m3"))).unwrap();
    let grant = started_again(&rt, key, "chief");
    assert_eq!(turn_starts(&rt, &grant), None);
    assert_eq!(asked(&rt, &grant), (None, None));
}

/// `r2`'s first finding: a conversation written down only after its pane was told the team, as by
/// a harness that names its own (Codex, its agent's first call naming no session; one whose session
/// is found on disk), keeps that team with its name. Started again on it by this host, it is told
/// nothing it was told.
#[tokio::test]
async fn a_conversation_named_after_its_team_was_told_keeps_that_team_for_a_start_on_it() {
    let launched = EpochMs::from_raw(cf_base::time::Clock::now_ms(&cf_base::time::SystemClock));
    // Told by its read, then named by its agent's call; told by its turn's hook, then found.
    for found in [false, true] {
        let tmp = tempfile::tempdir().unwrap();
        let rt = kept_runtime(tmp.path());
        let p = project_of(&rt, tmp.path(), "p");
        let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "kept", None);
        member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
        let key = standing_seat(&rt, &p, &chief, "rg-chief", false);
        live_of(&rt, key, |live| {
            live.session_slot = Some((None, "kept".to_owned()));
            live.named_by_the_agent = Some((None, "kept".to_owned()));
            live.launched_at_ms = launched;
        });
        let told = if found { turn_starts(&rt, "rg-chief") } else { read(&rt, key, "rg-chief").0 };
        assert!(told.is_some_and(|told| told.starts_with("Your team as it stands:\n")), "{found}");
        assert_eq!(rt.slots()[&key].last_team_told, None, "no conversation is known yet");

        let name = if found {
            let (year, month, day) = cf_engine::history::utc_ymd(launched.as_u64());
            let day = tmp.path().join(".codex/sessions").join(format!("{year:04}/{month:02}/{day:02}"));
            std::fs::create_dir_all(&day).unwrap();
            let cwd = cf_base::paths::canonical(Path::new(&p.dir)).unwrap();
            let meta = serde_json::json!({
                "timestamp": "2099-01-01T00:00:00Z",
                "type": "session_meta",
                "payload": { "id": "t-found", "cwd": cwd.to_string_lossy() },
            });
            std::fs::write(day.join("rollout-2026-12-14T12-00-00-t-found.jsonl"), format!("{meta}\n")).unwrap();
            assert!(rt.discover_session(key, None, "kept", launched, &(None, None)));
            "t-found"
        } else {
            rt.handle(Some("rg-chief"), Some("p"), Some("c-1"), None, BoardCall::Started).unwrap();
            "c-1"
        };
        let written = rt.board.ledger().conversation_of(chief.id, None).unwrap();
        assert_eq!(written, Some(("kept".to_owned(), name.to_owned())));
        let roster = rt.roster_of(p.id, &chief);
        assert_eq!(rt.slots()[&key].last_team_told, Some((name.to_owned(), roster)), "{found}");

        std::fs::write(Path::new(&p.dir).join(name), "said").unwrap();
        ended(&rt, key);
        let grant = started_again(&rt, key, "chief");
        assert_eq!(asked(&rt, &grant), (None, None), "{found}: no team told again");
    }
}

/// `r2`'s first finding: a `/clear` typed before the first idle of a terminal started on a new
/// conversation leaves that one unwritten; the session it begins was told nothing of the team,
/// and is told it whole, kept with its own name.
#[tokio::test]
async fn a_session_begun_anew_before_the_first_idle_is_told_the_team_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "mock", None);
    member_on(&rt, &p, "w1", MemberRole::Worker, "mock", None);
    let key = standing_seat(&rt, &p, &chief, "rg-chief", false);
    live_of(&rt, key, |live| {
        live.session_slot = Some((None, "mock".to_owned()));
        live.to_keep = Some((None, "mock".to_owned(), "uuid-1".to_owned()));
    });
    let in_session = |session: &str, told: Option<String>| match rt
        .handle(
            Some("rg-chief"),
            Some("p"),
            Some(session),
            None,
            BoardCall::TeamNews { told, compacted: false, role_given: false },
        )
        .unwrap()
    {
        BoardReply::TeamNews { news, revision } => (news, revision),
        other => panic!("expected TeamNews, got {other:?}"),
    };
    let whole = "Your team as it stands:\n@chief: chief\n@w1: worker (standard)\n\
                 Staffed delegatable roles now: worker.";
    let roster = rt.roster_of(p.id, &chief);
    let written = || rt.board.ledger().conversation_of(chief.id, None).unwrap().map(|(_, name)| name);

    let (news, revision) = in_session("uuid-1", None);
    assert_eq!(news.as_deref(), Some(whole));
    in_session("uuid-1", revision);
    assert_eq!(rt.slots()[&key].last_team_told, Some(("uuid-1".to_owned(), roster.clone())));
    assert_eq!(written(), None, "written down once its harness got as far as idle");

    // A `/clear` before its first idle: the hook names the new session.
    let (news, revision) = in_session("uuid-2", None);
    assert_eq!(written().as_deref(), Some("uuid-2"));
    assert_eq!(news.as_deref(), Some(whole));
    in_session("uuid-2", revision);
    assert_eq!(rt.slots()[&key].last_team_told, Some(("uuid-2".to_owned(), roster)));
    assert_eq!(in_session("uuid-2", None), (None, None));
}

/// `r2`'s second finding: news its hook was offered and never said it handed on is old once the
/// team is back to what the terminal was told, whether its next turn or its next read finds
/// nothing to tell: a late word of it changes nothing. Another terminal's grant of the member's
/// (an old one, its hook still running) is handed nothing, and its word is nothing.
#[tokio::test]
async fn an_offer_never_handed_on_is_old_once_the_team_is_back_to_what_was_told() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let (p, chief, key) = told_chief(&rt, tmp.path());
    let told = rt.roster_of(p.id, &chief);
    let offered = || live_of(&rt, key, |live| live.team_offered.as_ref().map(|offer| offer.revision.clone()));
    let remove = |name: &str| {
        rt.handle(None, Some("p"), None, None, BoardCall::MemberRemove { name: name.into() }).unwrap();
    };

    // Its next turn finds nothing to tell.
    rt.handle(None, Some("p"), None, None, add("w2", MemberRole::Worker)).unwrap();
    let (news, late) = asked(&rt, "rg-chief");
    assert!(news.is_some_and(|news| news.contains("+ @w2")));
    remove("w2");
    assert_eq!(asked(&rt, "rg-chief"), (None, None));
    assert_eq!(offered(), None);
    handed_on(&rt, "rg-chief", &late.unwrap());
    assert_eq!(live_of(&rt, key, |live| live.team_told.clone()), Some(told.clone()));
    assert_eq!(asked(&rt, "rg-chief"), (None, None));

    // Its next read finds nothing to tell.
    rt.handle(None, Some("p"), None, None, add("w3", MemberRole::Worker)).unwrap();
    let (news, late) = asked(&rt, "rg-chief");
    assert!(news.is_some_and(|news| news.contains("+ @w3")));
    remove("w3");
    assert_eq!(read(&rt, key, "rg-chief").0, None);
    assert_eq!(offered(), None);
    handed_on(&rt, "rg-chief", &late.unwrap());
    assert_eq!(live_of(&rt, key, |live| live.team_told.clone()), Some(told));
    assert_eq!(asked(&rt, "rg-chief"), (None, None));

    // An old terminal's grant of the Chief's: handed nothing, its word is nothing.
    rt.board.ledger().run_grant_issue("rg-chief-old", chief.id, None, 1, 10_000).unwrap();
    rt.handle(None, Some("p"), None, None, add("w4", MemberRole::Worker)).unwrap();
    assert_eq!(asked(&rt, "rg-chief-old"), (None, None));
    assert_eq!(offered(), None);
    let (news, revision) = asked(&rt, "rg-chief");
    assert!(news.is_some_and(|news| news.contains("+ @w4")));
    let revision = revision.unwrap();
    handed_on(&rt, "rg-chief-old", &revision);
    assert_eq!(offered(), Some(revision.clone()), "still the Chief's own terminal's to hand on");
    handed_on(&rt, "rg-chief", &revision);
    assert_eq!(asked(&rt, "rg-chief"), (None, None));
}

/// A session just compacted has lost what it was told of its team: it is told it whole again,
/// though nothing changed, once handed on and not before. What was kept with its conversation goes
/// too, for a start on it. Not for an ended terminal's hook, nor for a member that is no standing
/// seat; and a Counsel is not told what it may delegate to.
#[tokio::test]
async fn a_compacted_session_is_told_the_team_whole_again_though_nothing_changed() {
    let tmp = tempfile::tempdir().unwrap();
    let rt = make_runtime(tmp.path(), Arc::new(ManualClock::at(10_000)));
    let (p, chief, key) = told_chief(&rt, tmp.path());
    rt.board.ledger().conversation_set(chief.id, None, "mock", "c-1", 1_000).unwrap();
    rt.team_told_kept(key);
    let compacted = |grant: &str| {
        let call = BoardCall::TeamNews { told: None, compacted: true, role_given: false };
        match rt.handle(Some(grant), Some("p"), None, None, call).unwrap() {
            BoardReply::TeamNews { news, revision } => (news, revision),
            other => panic!("expected TeamNews, got {other:?}"),
        }
    };
    let whole = "Your team as it stands:\n@chief: chief\n@w1: worker (standard)\n\
                 Staffed delegatable roles now: worker.";
    assert_eq!(asked(&rt, "rg-chief"), (None, None), "told before, and nothing changed");

    // An ended terminal's hook takes nothing from the one running now.
    rt.board.ledger().run_grant_issue("rg-chief-old", chief.id, None, 1, 10_000).unwrap();
    assert_eq!(compacted("rg-chief-old"), (None, None));
    assert_eq!(asked(&rt, "rg-chief"), (None, None));

    let (news, revision) = compacted("rg-chief");
    assert_eq!(news.as_deref(), Some(whole));
    assert_eq!(rt.slots()[&key].last_team_told, None);
    // Not said to be handed on: the next turn's hook is given it too.
    assert_eq!(asked(&rt, "rg-chief"), (Some(whole.to_owned()), revision.clone()));
    handed_on(&rt, "rg-chief", &revision.unwrap());
    assert_eq!(asked(&rt, "rg-chief"), (None, None));
    assert_eq!(rt.slots()[&key].last_team_told, Some(("c-1".to_owned(), rt.roster_of(p.id, &chief))));
    // Its read tells it where its hook did not.
    assert!(compacted("rg-chief").0.is_some());
    assert_eq!(read(&rt, key, "rg-chief").0.as_deref(), Some(whole));
    assert_eq!(asked(&rt, "rg-chief"), (None, None));

    let counsel = member_on(&rt, &p, "counsel1", MemberRole::Counsel, "mock", None);
    standing_seat(&rt, &p, &counsel, "rg-counsel", true);
    assert_eq!(
        compacted("rg-counsel").0.as_deref(),
        Some("Your team as it stands:\n@chief: chief\n@counsel1: counsel\n@w1: worker (standard)")
    );
    let w1 = rt.board.ledger().member_by_name(p.id, "w1").unwrap().unwrap();
    standing_seat(&rt, &p, &w1, "rg-w1", false);
    assert_eq!(compacted("rg-w1"), (None, None));
}

/// Devin loses the role with the team as it compacts, and its hook can hand its model neither: its
/// next turn is told to read the role first, with the team whole, until it has read it.
#[tokio::test]
async fn a_compacted_devin_session_is_told_to_read_its_role_with_the_team_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let harness: Arc<dyn Harness> = Arc::new(cf_harness::Devin);
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![harness]);
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "devin", None);
    let key = PaneKey::own(chief.id);
    standing_seat(&rt, &p, &chief, "rg-chief", true);
    live_of(&rt, key, |live| {
        live.started_on.0 = "devin".to_owned();
        live.role_in_harness = true;
    });
    assert_eq!(asked(&rt, "rg-chief"), (None, None));

    // Its hook prints nothing of the answer, and so says nothing was handed on.
    let compacted = BoardCall::TeamNews { told: None, compacted: true, role_given: false };
    rt.handle(Some("rg-chief"), Some("p"), None, None, compacted).unwrap();
    let read_first = text::read_role_brief_first(text::Channel::Cli);
    let team = "Your team as it stands:\n@chief: chief\n\
                No delegatable roles are staffed right now — handle work directly.";
    assert_eq!(turn_starts(&rt, "rg-chief"), Some(format!("{read_first}\n\n{team}")));
    assert_eq!(turn_starts(&rt, "rg-chief").as_deref(), Some(read_first), "the team told, its role not read yet");
    rt.handle(Some("rg-chief"), None, None, None, BoardCall::RoleBrief).unwrap();
    assert_eq!(turn_starts(&rt, "rg-chief"), None);
}
