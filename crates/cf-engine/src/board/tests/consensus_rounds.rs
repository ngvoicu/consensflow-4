//! The Counsel Consensus Group's rounds (acceptance probes 1 to 3 of its spec).

use cf_proto::{
    ConsensusCallKind as Kind, ConsensusEntryKind, ConsensusParticipantStatus as Status, ConsensusRoundState as State,
    ConsensusRoundView,
};

use super::*;

mod routines;

const YOU: Caller = Caller::Person;

/// A project with the Coordinator `lead`, on a store that can be opened again.
struct Group {
    board: Board,
    project: Project,
    clock: Arc<ManualClock>,
    folder: tempfile::TempDir,
}

impl Group {
    /// `taking_part` are in the Consensus Group; `apart` are Counsels that are not.
    fn new(taking_part: &[&str], apart: &[&str]) -> Self {
        let folder = tempfile::tempdir().unwrap();
        let clock = Arc::new(ManualClock::at(1_000));
        let board = Board::new(Ledger::open(&folder.path().join("board.db")).unwrap(), clock.clone());
        let project = started(&board, "/work/demo", None, "p-chief");
        let group = Self { board, project, clock, folder };
        group.hire(&MemberSpec { is_consensus_coordinator: true, ..spec("lead", MemberRole::Counsel) });
        for name in taking_part {
            group.hire(&MemberSpec { in_consensus: true, ..spec(name, MemberRole::Counsel) });
        }
        for name in apart {
            group.hire(&spec(name, MemberRole::Counsel));
        }
        group
    }

    fn hire(&self, spec: &MemberSpec) {
        self.board.member_hire(&YOU, &self.project, spec, None, &format!("p-{}", spec.name), None).unwrap();
    }

    /// The host is closed and opened again on the same store.
    fn restarted(self) -> Self {
        let Self { board, project, clock, folder } = self;
        drop(board);
        let board = Board::new(Ledger::open(&folder.path().join("board.db")).unwrap(), clock.clone());
        Self { board, project, clock, folder }
    }

    fn who(&self, name: &str) -> Caller {
        self.board.caller(Some(&format!("p-{name}"))).unwrap()
    }

    fn id(&self, name: &str) -> i64 {
        member_of(&self.who(name)).id
    }

    fn ask(&self, ask: ConsensusAsk) -> Result<ConsensusRoundView, BoardError> {
        self.clock.advance(10);
        self.board.consensus_ask(&self.who("lead"), &self.project, &ask)
    }

    /// A first ask of the whole group.
    fn asks(&self, question: &str) -> ConsensusRoundView {
        self.ask(ConsensusAsk { question: Some(question.to_owned()), ..Default::default() }).unwrap()
    }

    fn asks_again(&self, kind: Kind, question: &str, to: &[&str]) -> Result<ConsensusRoundView, BoardError> {
        let to = to.iter().map(|&name| name.to_owned()).collect();
        self.ask(ConsensusAsk { kind, question: Some(question.to_owned()), to, ..Default::default() })
    }

    fn amends(&self, body: &str) -> ConsensusRoundView {
        self.clock.advance(10);
        self.board.consensus_amend(&self.who("lead"), &self.project, None, body).unwrap()
    }

    fn notes(&self, title: &str, question: &str) -> ConsensusRoundView {
        self.board.consensus_note(&self.who("lead"), &self.project, title, question, None).unwrap()
    }

    fn closes(&self, synthesis: &str) -> ConsensusRoundView {
        self.board.consensus_close(&self.who("lead"), &self.project, None, Some(synthesis)).unwrap()
    }

    fn replies(&self, name: &str, round: Option<u32>, body: &str) -> Result<(ConsensusRoundView, bool), BoardError> {
        self.clock.advance(10);
        self.board.consensus_reply(&self.who(name), &self.project, round, body)
    }

    /// The text of all `name` is brought in one read; empty where nothing waits.
    fn reads(&self, name: &str) -> String {
        self.clock.advance(10);
        let read = self.board.inbox(&self.who(name), &self.project).unwrap();
        assert!(read.iter().all(|message| message.from == Party::Board), "{read:?}");
        assert!(read.len() <= 1, "each comes alone: {read:?}");
        read.into_iter().map(|message| message.body).collect()
    }

    /// How many messages wait for `name`.
    fn waiting(&self, name: &str) -> usize {
        self.board.unread_queue_summary(self.id(name), None).unwrap().0
    }

    /// Whether the end of `name`'s turn has the board write to it.
    fn turn_ends(&self, name: &str) -> bool {
        self.board.turn_ended(self.id(name), None).unwrap()
    }

    fn shows(&self, name: &str, round: Option<u32>) -> Result<ConsensusRoundView, BoardError> {
        let caller = if name == "you" { YOU } else { self.who(name) };
        self.board.consensus_show(&caller, &self.project, round)
    }

    fn status(&self, round: u32, name: &str) -> Status {
        status_in(&self.shows("you", Some(round)).unwrap(), name)
    }

    /// Everybody reads what they were asked and replies to it as `<name>'s view`.
    fn all_reply(&self, names: &[&str]) {
        for name in names {
            assert!(!self.reads(name).is_empty());
            self.replies(name, None, &format!("{name}'s view")).unwrap();
        }
    }
}

fn status_in(round: &ConsensusRoundView, name: &str) -> Status {
    round.participants.iter().find(|part| part.member == name).unwrap().status
}

fn bodies(round: &ConsensusRoundView) -> Vec<(&str, &str)> {
    round.entries.iter().map(|entry| (entry.member.as_str(), entry.body.as_str())).collect()
}

fn refusal<T: std::fmt::Debug>(tried: Result<T, BoardError>) -> String {
    match tried {
        Err(BoardError::Refused(why)) => why,
        other => panic!("not refused: {other:?}"),
    }
}

fn not_allowed<T: std::fmt::Debug>(tried: Result<T, BoardError>) -> String {
    match tried {
        Err(BoardError::NotAllowed(why)) => why,
        other => panic!("allowed: {other:?}"),
    }
}

/// Positions are nobody's but their writer's and the person's until all are in; then the
/// Coordinator is woken once, with all of them in one message.
#[test]
fn first_positions_stay_sealed_until_all_are_in_and_go_to_the_coordinator_in_one_message() {
    let group = Group::new(&["c1", "c2", "c3"], &[]);
    let round = group.asks("SQLite or files?\nWe ship on Windows.");
    assert_eq!((round.number, round.title.as_str(), round.state), (1, "SQLite or files?", State::Active));
    for name in ["c1", "c2", "c3"] {
        assert_eq!(group.waiting(name), 1);
    }
    group.all_reply(&["c1", "c2"]);

    assert_eq!(group.waiting("lead"), 0);
    assert_eq!(bodies(&group.shows("lead", None).unwrap()), []);
    assert_eq!(bodies(&group.shows("you", None).unwrap()), [("c1", "c1's view"), ("c2", "c2's view")]);
    let own = group.shows("c1", None).unwrap();
    assert_eq!(bodies(&own), [("c1", "c1's view")]);
    assert_eq!(own.participants.len(), 1, "a sealed round names no sibling: {own:?}");
    assert_eq!(bodies(&group.shows("c3", None).unwrap()), []);
    assert_eq!(group.shows("lead", None).unwrap().opened_at_ms, None);

    group.all_reply(&["c3"]);
    assert_eq!(group.waiting("lead"), 1);
    let bundle = group.reads("lead");
    for name in ["c1", "c2", "c3"] {
        assert!(bundle.contains(&format!("@{name} (position):\n{name}'s view")), "{bundle}");
        assert_eq!(group.shows(name, None).unwrap().entries.len(), 3, "open to all who took part");
    }
    assert!(bundle.contains("Replied: 3 of 3."), "{bundle}");
    assert!(group.shows("lead", None).unwrap().opened_at_ms.is_some());
    assert_eq!(group.waiting("lead"), 0);
    assert!(refusal(group.replies("c1", None, "And one more thing")).contains("already replied"));
}

/// The largest group a project may have: sealed until the twelfth reply, then one bundle, one synthesis.
#[test]
fn twelve_counsels_reply_and_the_round_closes_on_one_synthesis() {
    let twelve = ["c1", "c2", "c3", "c4", "c5", "c6", "c7", "c8", "c9", "c10", "c11", "c12"];
    let group = Group::new(&twelve, &[]);
    let round = group.asks("SQLite or files?");
    assert_eq!(round.participants.len(), 12);
    group.all_reply(&twelve[..11]);
    assert_eq!((group.waiting("lead"), group.status(1, "c12")), (0, Status::Pending));
    assert_eq!(bodies(&group.shows("lead", None).unwrap()), []);

    group.all_reply(&twelve[11..]);
    assert_eq!(group.waiting("lead"), 1);
    let bundle = group.reads("lead");
    assert!(bundle.contains("Replied: 12 of 12."), "{bundle}");
    for name in twelve {
        assert!(bundle.contains(&format!("@{name} (position):\n{name}'s view")), "{bundle}");
        assert_eq!(group.shows(name, None).unwrap().entries.len(), 12, "open to all who took part");
    }

    let closed = group.closes("SQLite.");
    assert_eq!((closed.state, closed.synthesis.as_deref()), (State::Closed, Some("SQLite.")));
    assert!(twelve.iter().all(|name| status_in(&closed, name) == Status::Answered), "{closed:?}");
}

/// Better thought of before the round opens, a reply is written again: the last one counts.
#[test]
fn a_position_may_be_written_again_while_it_is_sealed() {
    let group = Group::new(&["c1", "c2"], &[]);
    group.asks("SQLite or files?");
    group.all_reply(&["c1"]);
    group.replies("c1", None, "On second thought: files.").unwrap();
    group.all_reply(&["c2"]);
    let bundle = group.reads("lead");
    assert!(bundle.contains("On second thought: files.") && !bundle.contains("c1's view"), "{bundle}");
}

/// Only some are asked: the others may read the round, and are neither told nor waited for.
#[test]
fn a_counsel_that_is_not_asked_observes() {
    let group = Group::new(&["c1", "c2"], &["apart"]);
    let ask = |to: &str| {
        group.ask(ConsensusAsk { question: Some("Why?".into()), to: vec![to.to_owned()], ..Default::default() })
    };
    assert!(refusal(ask("apart")).contains("it can go to @c1, @c2"));
    ask("@c1").unwrap();
    assert_eq!((group.status(1, "c1"), group.status(1, "c2")), (Status::Pending, Status::Observer));
    assert_eq!((group.waiting("c1"), group.waiting("c2")), (1, 0));
    assert_eq!(group.shows("c2", None).unwrap().question, "Why?");
    assert!(refusal(group.replies("c2", None, "Me too")).contains("asks nothing of you"));
    group.all_reply(&["c1"]);
    assert!(group.reads("lead").contains("Replied: 1 of 1."));
}

/// The calls of each are its own: the Coordinator's, a participant's and the person's.
#[test]
fn each_call_is_refused_to_everybody_else() {
    let group = Group::new(&["c1"], &["apart"]);
    group.asks("SQLite or files?");
    let (board, project) = (&group.board, &group.project);
    let question = ConsensusAsk { question: Some("Mine?".into()), replace: true, ..Default::default() };
    for caller in [YOU, group.who("chief"), group.who("c1"), group.who("apart")] {
        not_allowed(board.consensus_ask(&caller, project, &question));
        not_allowed(board.consensus_amend(&caller, project, None, "More."));
        not_allowed(board.consensus_note(&caller, project, "Later", "What then?", None));
        not_allowed(board.consensus_close(&caller, project, None, None));
    }
    for caller in [YOU, group.who("chief"), group.who("lead"), group.who("apart")] {
        not_allowed(board.consensus_reply(&caller, project, None, "My view"));
        not_allowed(board.consensus_clarify(&caller, project, None, "Which one?"));
    }
    for name in ["chief", "lead", "c1", "apart"] {
        not_allowed(board.consensus_skip(&group.who(name), project, None, "c1"));
        not_allowed(board.consensus_summarize_now(&group.who(name), project, None));
    }
    for name in ["chief", "apart"] {
        not_allowed(board.consensus_list(&group.who(name), project));
        let (there, not_there) = (group.shows(name, Some(1)), group.shows(name, Some(7)));
        assert_eq!(not_allowed(there).replace('1', "7"), not_allowed(not_there), "nor told whether there is one");
    }
}

/// Probe 1a: a topic noted while another is active waits for the Coordinator, across a restart.
#[test]
fn a_noted_topic_waits_beside_the_active_round_across_a_restart() {
    let group = Group::new(&["c1"], &[]);
    group.asks("Topic A?");
    assert_eq!(group.notes("B", "Topic B?").state, State::Noted);
    let group = group.restarted();
    let rounds = group.board.consensus_list(&group.who("lead"), &group.project).unwrap();
    let states: Vec<_> = rounds.iter().map(|round| (round.number, round.state)).collect();
    assert_eq!(states, [(1, State::Active), (2, State::Noted)]);
    assert_eq!(group.waiting("c1"), 1, "B asks nobody");
    assert!(group.reads("c1").contains("Topic A?"));
}

/// Probe 1b: a round left for another keeps its late replies, which reach nobody.
#[test]
fn a_late_reply_to_a_replaced_round_stays_on_it_across_a_restart() {
    let group = Group::new(&["c1", "c2"], &[]);
    group.asks("Topic A?");
    group.reads("c1");
    assert!(refusal(group.ask(ConsensusAsk { question: Some("Topic B?".into()), ..Default::default() }))
        .contains("round 1, \"Topic A?\", is active"));
    group.ask(ConsensusAsk { question: Some("Topic B?".into()), replace: true, ..Default::default() }).unwrap();
    assert_eq!(group.waiting("c2"), 1, "A's unread question is over with it");

    let group = group.restarted();
    let (late, amended) = group.replies("c1", Some(1), "My view of A").unwrap();
    assert_eq!((late.number, late.state, amended), (1, State::Superseded, false));
    group.replies("c1", Some(1), "And more on A").unwrap();
    let first = group.shows("you", Some(1)).unwrap();
    assert_eq!(bodies(&first), [("c1", "My view of A"), ("c1", "And more on A")]);
    let second = group.shows("you", Some(2)).unwrap();
    assert_eq!((second.state, bodies(&second)), (State::Active, vec![]));
    assert_eq!(group.waiting("lead"), 0);

    // With no number it would be a reply to B, which its writer has not seen: B comes back first.
    let (shown, amended) = group.replies("c1", None, "Still about A").unwrap();
    assert_eq!((shown.number, shown.question.as_str(), amended), (2, "Topic B?", true));
    assert_eq!(bodies(&group.shows("you", Some(2)).unwrap()), []);
}

/// Probe 1c: closing a round keeps its synthesis and starts nothing; what is noted is started by
/// the Coordinator, and is not asked twice after a restart.
#[test]
fn a_closed_round_keeps_its_synthesis_and_a_noted_one_starts_only_when_asked() {
    let group = Group::new(&["c1"], &[]);
    group.asks("Topic A?");
    group.notes("B", "Topic B?");
    group.all_reply(&["c1"]);
    group.closes("A it is.");

    let group = group.restarted();
    let first = group.shows("lead", Some(1)).unwrap();
    assert_eq!((first.state, first.synthesis.as_deref()), (State::Closed, Some("A it is.")));
    assert_eq!(group.shows("lead", Some(2)).unwrap().state, State::Noted);
    assert_eq!((group.waiting("c1"), group.waiting("lead")), (0, 0), "nor is what the round said read any more");

    let second = group.ask(ConsensusAsk { round: Some(2), ..Default::default() }).unwrap();
    assert_eq!((second.state, second.title.as_str(), second.context.as_str()), (State::Active, "B", ""));
    let group = group.restarted();
    assert_eq!(group.waiting("c1"), 1);
    assert!(group.reads("c1").contains("Topic B?"));
    assert_eq!(group.waiting("c1"), 0);
    group.replies("c1", None, "B, then").unwrap();
    assert!(group.reads("lead").contains("B, then"));
}

/// A topic taken up again brings what was concluded; one that has nothing to do with it does not.
#[test]
fn only_a_named_parent_brings_its_synthesis() {
    let group = Group::new(&["c1"], &[]);
    group.asks("Topic A?");
    group.closes("A it is.");
    let apart = group.asks("Topic B?");
    assert_eq!((apart.parent, apart.context.as_str()), (None, ""));
    assert!(!group.reads("c1").contains("A it is."));
    let again =
        ConsensusAsk { question: Some("A, again?".into()), parent: Some(1), replace: true, ..Default::default() };
    assert_eq!(group.ask(again).unwrap().parent, Some(1));
    let asked = group.reads("c1");
    assert!(asked.contains("Synthesis saved with round 1, \"Topic A?\":\nA it is."), "{asked}");
    assert!(refusal(group.ask(ConsensusAsk { round: Some(1), replace: true, ..Default::default() }))
        .contains("only a noted topic is started"));
}

/// Probe 2: what an earlier round concluded goes to those who took part in it alone, whatever takes
/// it up again. Whoever joined since is not even told that there was one.
#[test]
fn a_parents_synthesis_is_not_told_to_who_joined_since() {
    let group = Group::new(&["c1"], &["late"]);
    group.asks("Topic A?");
    group.all_reply(&["c1"]);
    group.reads("lead");
    group.closes("A-CONCLUDED");
    group.board.member_consensus_set(&YOU, &group.project, "late", true).unwrap();
    let again = ConsensusAsk { question: Some("Again?".into()), parent: Some(1), ..Default::default() };
    let asked = group.ask(again).unwrap();
    assert!(asked.context.contains("A-CONCLUDED"));

    let told = |name: &str| {
        let shown = group.shows(name, Some(2)).unwrap();
        let caller = if name == "you" { YOU } else { group.who(name) };
        let listed = group.board.consensus_list(&caller, &group.project).unwrap().pop().unwrap();
        assert_eq!((&listed.context, listed.parent), (&shown.context, shown.parent), "{name}");
        (shown.context.contains("A-CONCLUDED"), shown.parent)
    };
    let inbox = [group.reads("c1"), group.reads("late")].map(|body| body.contains("A-CONCLUDED"));
    assert_eq!(inbox, [true, false]);
    for name in ["you", "lead", "c1"] {
        assert_eq!(told(name), (true, Some(1)), "{name}");
    }
    assert_eq!(told("late"), (false, None));

    // Nor by an amendment it has not read, by a further question, or by what comes with one.
    group.amends("Offline too.");
    let behind = |name: &str| group.replies(name, None, "My view").unwrap();
    for (name, reads) in [("c1", true), ("late", false)] {
        let (shown, amended) = behind(name);
        assert_eq!((amended, shown.context.contains("A-CONCLUDED")), (true, reads), "{name}");
        assert!(!behind(name).1);
    }
    group.amends("On Windows too.");
    group.asks_again(Kind::Verify, "It locks.", &[]).unwrap();
    for (name, reads) in [("c1", true), ("late", false)] {
        let (shown, unread) = behind(name);
        assert_eq!((unread, shown.context.contains("A-CONCLUDED")), (true, reads), "{name}");
        let asked = group.reads(name);
        assert!(asked.contains("On Windows too.") && asked.contains("A-CONCLUDED") == reads, "{name}: {asked}");
    }
}

/// Probe 2: who joins the group later reads nothing of the rounds before.
#[test]
fn joining_the_group_later_opens_no_earlier_round() {
    let group = Group::new(&["c1"], &["apart"]);
    group.asks("Before?");
    group.all_reply(&["c1"]);
    group.board.member_consensus_set(&YOU, &group.project, "apart", true).unwrap();
    assert_eq!(group.board.consensus_list(&group.who("apart"), &group.project).unwrap(), []);
    not_allowed(group.shows("apart", Some(1)));
    not_allowed(group.shows("apart", None));
    not_allowed(group.replies("apart", Some(1), "Let me in"));
    assert!(refusal(group.asks_again(Kind::Verify, "Is it?", &["apart"])).contains("it can go to @c1"));
    assert_eq!(group.waiting("apart"), 0);

    group.closes("Done.");
    group.asks("After?");
    let shown = group.board.consensus_list(&group.who("apart"), &group.project).unwrap();
    assert_eq!(shown.iter().map(|round| round.number).collect::<Vec<_>>(), [2]);
}

/// The board holds the last rounds alone, in the order of their numbers, and an old one that is active
/// now with them.
#[test]
fn the_last_rounds_are_given_by_number_with_the_active_one() {
    let group = Group::new(&["c1"], &[]);
    for at in 1..=12 {
        group.notes(&format!("Topic {at}"), "What then?");
    }
    let recent = |caller: &Caller| {
        let (rounds, total) = group.board.consensus_recent(caller, &group.project, 10).unwrap();
        (rounds.iter().map(|round| round.number).collect::<Vec<_>>(), total)
    };
    assert_eq!(recent(&YOU), ((3..=12).collect(), 12));
    group.ask(ConsensusAsk { round: Some(1), ..Default::default() }).unwrap();
    group.all_reply(&["c1"]);
    let shown = (vec![1, 4, 5, 6, 7, 8, 9, 10, 11, 12], 12);
    assert_eq!((recent(&YOU), recent(&group.who("lead"))), (shown.clone(), shown));
    for name in ["c1", "chief"] {
        not_allowed(group.board.consensus_recent(&group.who(name), &group.project, 10));
    }
    let (rounds, _) = group.board.consensus_recent(&YOU, &group.project, 10).unwrap();
    assert_eq!(rounds[0], group.shows("you", Some(1)).unwrap(), "each is given as it is shown");
}

/// A search tells its reader nothing that the round does not: neither by what it finds, nor by how
/// many there are of anything.
#[test]
fn a_search_finds_no_sealed_position_but_ones_own() {
    let group = Group::new(&["c1", "c2"], &["late"]);
    // The numbers of the rounds found, and how many replied of how many asked.
    let find = |name: &str, query: &str| {
        let caller = if name == "you" { YOU } else { group.who(name) };
        let (found, total, more) =
            group.board.consensus_search(&caller, &group.project, Some(query), None, None).unwrap();
        assert_eq!((found.len(), more), (total as usize, false));
        found.iter().map(|one| (one.number, one.answered_count, one.targeted_count)).collect::<Vec<_>>()
    };
    group.notes("Later", "What about SQLite then?");
    group.asks("SQLite or files?");
    group.reads("c1");
    group.reads("c2");
    group.board.consensus_clarify(&group.who("c2"), &group.project, None, "CLARIFIED how?").unwrap();
    group.replies("c1", None, "SECRET-c1 is what I think").unwrap();

    // The question finds it for all who read it, and tells a participant of no other.
    assert_eq!([find("you", "sqlite"), find("lead", "sqlite")], [[(2, 1, 2), (1, 0, 0)]; 2]);
    assert_eq!([find("c1", "sqlite"), find("c2", "sqlite")], [[(2, 1, 1)], [(2, 0, 1)]]);
    assert_eq!([find("c1", ""), find("c2", "1")], [vec![(2, 1, 1)], vec![]], "a noted topic is nobody's yet");
    // What is sealed is its writer's and the person's, with a word that is not as without one.
    for query in ["SECRET-c1", "files secret", "think"] {
        assert_eq!([find("you", query).len(), find("c1", query).len()], [1, 1], "{query}");
        assert_eq!([find("lead", query), find("c2", query)], [[], []], "{query}");
    }
    // A question to the person is the Coordinator's to read at once, and no other participant's.
    assert_eq!(["you", "lead", "c2", "c1"].map(|name| find(name, "clarified").len()), [1, 1, 1, 0]);

    group.replies("c2", None, "SECRET-c2").unwrap();
    for name in ["you", "lead", "c1", "c2"] {
        assert_eq!(find(name, "secret-c1 secret-c2"), [(2, 2, 2)], "{name}: open to all who took part");
    }

    // Who was in no round is told so, as by the list; one that joined since finds none.
    let search = |name: &str| group.board.consensus_search(&group.who(name), &group.project, None, None, None);
    for name in ["late", "chief"] {
        not_allowed(search(name));
    }
    group.board.member_consensus_set(&YOU, &group.project, "late", true).unwrap();
    assert_eq!(search("late").unwrap(), (Vec::new(), 0, false));
    // One that left the group still reads its rounds, and one that is not found is no refusal.
    group.board.member_consensus_set(&YOU, &group.project, "c1", false).unwrap();
    assert_eq!((find("c1", "secret-c2").len(), find("c1", "postgres").len()), (1, 0));
}

/// What an earlier round concluded is found by those who took part in it alone, whatever takes it up
/// again.
#[test]
fn a_search_finds_no_earlier_rounds_synthesis_for_who_joined_since() {
    let group = Group::new(&["c1"], &["late"]);
    group.asks("Topic A?");
    group.all_reply(&["c1"]);
    group.closes("A-CONCLUDED");
    group.board.member_consensus_set(&YOU, &group.project, "late", true).unwrap();
    group.ask(ConsensusAsk { question: Some("Again?".into()), parent: Some(1), ..Default::default() }).unwrap();
    let find = |name: &str| {
        let search = group.board.consensus_search(&group.who(name), &group.project, Some("a-concluded"), None, None);
        search.unwrap().0.iter().map(|one| one.number).collect::<Vec<_>>()
    };
    assert_eq!([find("lead"), find("c1"), find("late")], [vec![1], vec![1], vec![]]);
}

/// Probe 3: a reply to a question that was amended meanwhile records nothing and brings the
/// question as it is now, for the same turn.
#[test]
fn an_unseen_amendment_comes_back_with_the_reply() {
    let group = Group::new(&["c1", "c2"], &[]);
    group.asks("SQLite or files?");
    group.reads("c1");
    group.amends("It must work offline.");
    let (shown, amended) = group.replies("c1", None, "Files").unwrap();
    assert!(amended);
    assert_eq!((shown.version, shown.question.as_str()), (2, "SQLite or files?"));
    assert_eq!(shown.context, "Amendment (version 2):\nIt must work offline.");
    assert_eq!((bodies(&shown), group.status(1, "c1")), (vec![], Status::Pending));
    let (_, amended) = group.replies("c1", None, "Files, offline too").unwrap();
    assert!(!amended);
    assert_eq!(group.waiting("c1"), 0, "it is not woken for the amendment it answered");
    // c2 reads the question and its amendment one after the other, and replies to both.
    assert!(group.reads("c2").contains("SQLite or files?"));
    assert!(group.reads("c2").contains("It must work offline."));
    assert!(!group.replies("c2", None, "SQLite").unwrap().1);
    assert!(!group.reads("lead").contains("before the amendment"));
}

/// Probe 3: an amendment wakes only those whose reply is awaited. A reply given before it counts,
/// marked, and holds nothing back.
#[test]
fn an_amendment_wakes_only_who_has_not_replied() {
    let group = Group::new(&["c1", "c2", "c3"], &[]);
    group.asks("SQLite or files?");
    group.all_reply(&["c1"]);
    group.reads("c3");
    group.board.consensus_clarify(&group.who("c3"), &group.project, None, "How big?").unwrap();
    group.reads("lead");
    group.amends("Up to 2 GB.");
    assert_eq!([1, 2, 3].map(|n| group.waiting(&format!("c{n}"))), [0, 2, 1]);
    assert_eq!((group.status(1, "c1"), group.status(1, "c3")), (Status::Answered, Status::Pending));
    assert!(group.reads("c3").contains("Up to 2 GB."));
    group.replies("c3", None, "c3's view").unwrap();
    group.reads("c2");
    group.all_reply(&["c2"]);
    let bundle = group.reads("lead");
    assert!(bundle.contains("@c1 (position, written at version 1, before the amendment):\nc1's view"), "{bundle}");
    assert!(bundle.contains("@c2 (position):") && bundle.contains("@c3 (position):"), "{bundle}");
    assert!(!bundle.contains("How big?"), "{bundle}");
}

/// Probe 3: a question to the person reaches the Coordinator at once, and unseals nothing.
#[test]
fn a_clarification_reaches_the_coordinator_unsealed() {
    let group = Group::new(&["c1", "c2"], &[]);
    group.asks("SQLite or files?");
    group.all_reply(&["c1"]);
    group.reads("c2");
    group.board.consensus_clarify(&group.who("c2"), &group.project, None, "How big?").unwrap();
    assert_eq!(group.status(1, "c2"), Status::WaitingForOwner);
    let asked = group.reads("lead");
    assert!(asked.contains("@c2 asks the user before it replies:\nHow big?") && !asked.contains("c1's view"));
    let shown = group.shows("lead", None).unwrap();
    assert_eq!((bodies(&shown), shown.opened_at_ms), (vec![("c2", "How big?")], None));
    assert_eq!(bodies(&group.shows("c1", None).unwrap()), [("c1", "c1's view")]);
    assert!(!group.turn_ends("c2"), "it waits for the person");
}

/// Probe 3: going on without one participant opens nothing while another still works.
#[test]
fn skipping_one_keeps_positions_sealed_while_another_works() {
    let group = Group::new(&["c1", "c2", "c3"], &[]);
    group.asks("SQLite or files?");
    group.all_reply(&["c1"]);
    let skip = |name: &str| group.board.consensus_skip(&YOU, &group.project, None, name);
    assert_eq!(skip("c3").unwrap().opened_at_ms, None);
    assert_eq!((group.waiting("lead"), group.waiting("c3")), (0, 0));
    assert_eq!(bodies(&group.shows("lead", None).unwrap()), []);
    assert!(refusal(skip("c1")).contains("awaits no reply of c1's"));
    group.all_reply(&["c2"]);
    let bundle = group.reads("lead");
    assert!(bundle.contains("Replied: 2 of 3. Skipped: @c3."), "{bundle}");
    // The skipped one replies after all: its position goes to the Coordinator by itself.
    group.replies("c3", Some(1), "Late").unwrap_or_else(|why| panic!("{why}"));
    assert_eq!(group.waiting("lead"), 0, "it had not read the question: that comes back first");
    group.replies("c3", Some(1), "Late, but mine").unwrap();
    let late = group.reads("lead");
    assert!(late.contains("@c3 (position):\nLate, but mine") && !late.contains("c1's view"), "{late}");
}

/// Probe 3: the person ends the wait, and the Coordinator has what is in and who was skipped.
#[test]
fn summarize_now_opens_with_what_is_in() {
    let group = Group::new(&["c1", "c2", "c3"], &[]);
    group.asks("SQLite or files?");
    group.all_reply(&["c1"]);
    let now = || group.board.consensus_summarize_now(&YOU, &group.project, None);
    assert!(now().unwrap().opened_at_ms.is_some());
    let bundle = group.reads("lead");
    assert!(bundle.contains("Replied: 1 of 3. Skipped: @c2, @c3.") && bundle.contains("c1's view"), "{bundle}");
    assert_eq!((group.waiting("c2"), group.waiting("c3")), (0, 0));
    assert!(refusal(now()).contains("awaits no reply"));
}

/// Probe 3: a follow-up and a check are steps of the same open round. One follow-up is the
/// Coordinator's own until the person writes to it again; a check may always be asked for.
#[test]
fn follow_ups_and_checks_go_on_with_the_open_round() {
    let group = Group::new(&["c1", "c2"], &[]);
    group.asks("SQLite or files?");
    assert!(refusal(group.asks_again(Kind::Followup, "Why?", &[])).contains("not open yet"));
    group.all_reply(&["c1", "c2"]);
    group.reads("lead");
    let opened = group.shows("lead", None).unwrap().opened_at_ms;

    group.asks_again(Kind::Followup, "Why not files?", &["c1"]).unwrap();
    assert_eq!((group.status(1, "c1"), group.status(1, "c2")), (Status::Pending, Status::Answered));
    assert_eq!(group.waiting("c2"), 0);
    let shown = group.shows("lead", None).unwrap();
    assert_eq!((shown.opened_at_ms, shown.entries.len()), (opened, 2), "nothing is sealed again");
    assert!(shown.context.contains("Follow-up question to @c1:\nWhy not files?"), "{}", shown.context);
    let asked = group.reads("c1");
    assert!(asked.contains("Why not files?") && asked.contains("Answer only what is asked here"), "{asked}");
    group.replies("c1", None, "Locks.").unwrap();
    let bundle = group.reads("lead");
    assert!(bundle.contains("@c1 (followup):\nLocks.") && !bundle.contains("view"), "{bundle}");

    assert!(refusal(group.asks_again(Kind::Followup, "And?", &["c2"])).contains("already followed up"));
    group.asks_again(Kind::Verify, "Locks fail on Windows.", &["c2"]).unwrap();
    assert!(group.reads("c2").contains("Check the claim yourself"));
    let (shown, _) = group.replies("c2", None, "Confirmed.").unwrap();
    assert_eq!(shown.entries.last().unwrap().kind, ConsensusEntryKind::Verification);
    assert!(group.reads("lead").contains("@c2 (verification):\nConfirmed."));

    // Another's word changes nothing; the person's to the Coordinator does.
    group.board.say(&YOU, &group.project, "c1", "Thanks").unwrap();
    assert_eq!(group.shows("lead", None).unwrap().followup_count, 1);
    group.board.say(&YOU, &group.project, "lead", "Ask once more").unwrap();
    assert_eq!(group.shows("lead", None).unwrap().followup_count, 0);
    group.asks_again(Kind::Followup, "And?", &["c2"]).unwrap();
}

/// A reply sent before the follow-up was read is none to it: what is asked comes back instead, for
/// the same turn, and the step stays open. A question to the person is held to the same.
#[test]
fn a_follow_up_that_was_not_read_comes_back_with_the_reply() {
    let group = Group::new(&["c1", "c2"], &[]);
    group.asks("SQLite or files?");
    group.all_reply(&["c1", "c2"]);
    group.reads("lead");
    group.asks_again(Kind::Followup, "Why not files?", &["c1"]).unwrap();
    group.asks_again(Kind::Verify, "Files lock.", &["c2"]).unwrap();

    let (asked, unread) = group.replies("c1", None, "Correction to my position").unwrap();
    assert!(unread);
    assert_eq!((asked.question.as_str(), asked.followup_count), ("Why not files?", 1));
    assert!(asked.context.contains("What the round first asked:\nSQLite or files?"), "{}", asked.context);
    let clarified = group.board.consensus_clarify(&group.who("c2"), &group.project, None, "Which?").unwrap();
    assert_eq!((clarified.0.question.as_str(), clarified.1), ("Files lock.", true));
    let round = group.shows("you", None).unwrap();
    assert_eq!(round.entries.len(), 2, "nothing is recorded: {round:?}");
    assert_eq!((status_in(&round, "c1"), status_in(&round, "c2")), (Status::Pending, Status::Pending));
    assert_eq!((round.question.as_str(), group.waiting("lead")), ("SQLite or files?", 0));

    for (name, kind) in [("c1", ConsensusEntryKind::Followup), ("c2", ConsensusEntryKind::Verification)] {
        let (shown, unread) = group.replies(name, None, "Locks.").unwrap();
        assert_eq!((unread, shown.entries.last().unwrap().kind), (false, kind));
        assert_eq!(group.waiting(name), 0, "what it was asked is answered, and not read again");
    }
    let bundle = group.reads("lead");
    assert!(bundle.contains("@c1 (followup):\nLocks.") && bundle.contains("@c2 (verification):\nLocks."), "{bundle}");
}

/// One that owes a reply is asked nothing else until it is in, whether it has read its question or
/// put one to the person. With nobody named, a further question goes to the others.
#[test]
fn a_further_question_does_not_take_the_place_of_one_still_awaited() {
    let group = Group::new(&["c1", "c2"], &[]);
    group.asks("SQLite or files?");
    group.all_reply(&["c1", "c2"]);
    group.reads("lead");
    group.asks_again(Kind::Followup, "Why not files?", &["c1"]).unwrap();

    for to in [&["c1"][..], &["c2", "c1"]] {
        let refused = refusal(group.asks_again(Kind::Verify, "Files lock.", to));
        assert!(refused.contains("the reply of @c1. Wait for it, or name others"), "{refused}");
    }
    assert_eq!((group.waiting("c1"), group.waiting("c2")), (1, 0), "refused, it asks nobody");
    let asked = group.asks_again(Kind::Verify, "Files lock.", &[]).unwrap();
    assert!(asked.context.contains("Claim to verify, asked of @c2:\nFiles lock."), "{}", asked.context);
    assert!(refusal(group.asks_again(Kind::Verify, "And slow.", &[])).contains("nobody in round 1 can be asked now"));

    assert!(group.reads("c1").contains("Question:\nWhy not files?"));
    assert_eq!(group.waiting("c1"), 0);
    group.board.consensus_clarify(&group.who("c1"), &group.project, None, "Which?").unwrap();
    group.reads("lead");
    assert!(refusal(group.asks_again(Kind::Verify, "And slow.", &["c1"])).contains("the reply of @c1"));
    let (shown, unread) = group.replies("c1", None, "Locks.").unwrap();
    assert_eq!((unread, shown.entries.last().unwrap().kind), (false, ConsensusEntryKind::Followup));
    group.all_reply(&["c2"]);
    let bundle = group.reads("lead");
    assert!(bundle.contains("@c1 (followup):\nLocks.") && bundle.contains("@c2 (verification):"), "{bundle}");
    group.asks_again(Kind::Verify, "And slow.", &["c1"]).unwrap();
}

/// Only the last question put to a participant is read and answered: not one before it, which it was
/// skipped on and never read.
#[test]
fn a_question_asked_since_leaves_an_unread_one_behind() {
    let group = Group::new(&["c1", "c2"], &[]);
    group.asks("SQLite or files?");
    group.all_reply(&["c1"]);
    let skip = || group.board.consensus_skip(&YOU, &group.project, None, "c2").unwrap();
    skip();
    group.reads("lead");
    for (claim, unread) in [("Files lock.", 1), ("SQLite locks.", 1)] {
        group.asks_again(Kind::Verify, claim, &["c2"]).unwrap();
        assert_eq!(group.waiting("c2"), unread, "{claim}");
        if claim == "Files lock." {
            skip();
            assert!(group.reads("lead").contains("Nobody replied. Skipped: @c2."));
        }
    }
    let asked = group.reads("c2");
    assert!(asked.contains("Question:\nSQLite locks.") && !asked.contains("Question:\nFiles lock."), "{asked}");
    assert!(asked.contains("SQLite or files?"), "it never read what the round first asked: {asked}");
    assert!(!group.replies("c2", None, "Refuted.").unwrap().1);
    let bundle = group.reads("lead");
    assert!(bundle.contains("Replied: 1 of 1.") && bundle.contains("@c2 (verification):\nRefuted."), "{bundle}");
}

/// What the Coordinator has yet to be given goes by the order it was written in, not by the clock:
/// all of a round within one millisecond, no reply is lost, brought twice or put before its time.
#[test]
fn replies_of_one_millisecond_are_each_brought_once() {
    let group = Group::new(&["c1", "c2"], &[]);
    let lead = group.who("lead");
    let ask = |kind, question: &str, to: &[&str]| {
        let to = to.iter().map(|&name| name.to_owned()).collect();
        let ask = ConsensusAsk { kind, question: Some(question.to_owned()), to, ..Default::default() };
        group.board.consensus_ask(&lead, &group.project, &ask).unwrap();
    };
    let inbox = |name: &str| {
        let read = group.board.inbox(&group.who(name), &group.project).unwrap();
        read.into_iter().map(|message| message.body).collect::<String>()
    };
    let answers = |name: &str, body: &str| {
        inbox(name);
        assert!(!group.board.consensus_reply(&group.who(name), &group.project, None, body).unwrap().1);
    };
    let started = group.clock.now_ms();
    ask(Kind::First, "SQLite or files?", &[]);
    answers("c1", "FIRST-1");
    answers("c2", "FIRST-2");
    let first = inbox("lead");
    assert!(first.contains("FIRST-1") && first.contains("FIRST-2"), "{first}");
    ask(Kind::Followup, "Why?", &["c1"]);
    answers("c1", "SECOND-1");
    let second = inbox("lead");
    assert!(second.contains("@c1 (followup):\nSECOND-1") && !second.contains("FIRST"), "{second}");
    // Two checks answered while another is awaited are both brought.
    ask(Kind::Verify, "It locks.", &["c1", "c2"]);
    answers("c1", "THIRD-1");
    ask(Kind::Verify, "It is slow.", &["c1"]);
    answers("c1", "FOURTH-1");
    assert_eq!(inbox("lead"), "");
    answers("c2", "THIRD-2");
    let third = inbox("lead");
    assert!(["THIRD-1", "FOURTH-1", "THIRD-2"].iter().all(|reply| third.contains(reply)), "{third}");
    assert!(!third.contains("SECOND"), "{third}");
    assert_eq!(group.clock.now_ms(), started);
}

/// A follow-up to one that replied before an amendment brings the amendment along.
#[test]
fn a_follow_up_brings_the_amendment_its_reader_was_not_told_of() {
    let group = Group::new(&["c1", "c2"], &[]);
    group.asks("SQLite or files?");
    group.all_reply(&["c1"]);
    group.amends("It must work offline.");
    group.reads("c2");
    group.all_reply(&["c2"]);
    group.asks_again(Kind::Followup, "Does that change it?", &[]).unwrap();
    let behind = group.reads("c1");
    assert!(behind.contains("The round as it is now") && behind.contains("It must work offline."), "{behind}");
    let up_to_date = group.reads("c2");
    assert!(!up_to_date.contains("The round as it is now"), "{up_to_date}");
    assert!(!group.replies("c1", None, "No.").unwrap().1);
}

/// Probe 3: one reminder, only after a turn in which the question was read and not answered.
#[test]
fn a_participant_is_reminded_once_after_a_turn_without_its_reply() {
    let group = Group::new(&["c1"], &["apart"]);
    assert!(!group.turn_ends("c1"), "a harness starting up, with no round");
    group.asks("SQLite or files?");
    assert!(!group.turn_ends("c1"), "a private turn, with the question not read yet");
    group.reads("c1");
    group.amends("It must work offline.");
    assert!(!group.turn_ends("c1"), "the amendment waits to be read");
    group.reads("c1");
    assert!(group.turn_ends("c1"));
    assert_eq!(group.waiting("c1"), 1);
    assert!(group.reads("c1").contains("your reply to this round is not recorded"));
    assert!(!group.turn_ends("c1"), "once");

    // Waiting for the person's answer it is left alone, and is reminded anew once it has it.
    group.board.consensus_clarify(&group.who("c1"), &group.project, None, "How big?").unwrap();
    assert!(!group.turn_ends("c1"));
    group.amends("Up to 2 GB.");
    group.reads("c1");
    assert!(group.turn_ends("c1"));
    group.replies("c1", None, "SQLite").unwrap();
    assert_eq!(group.waiting("c1"), 0, "a reminder of what is done is not read");
    assert!(!group.turn_ends("c1"));
    assert!(!group.turn_ends("apart") && !group.turn_ends("lead"));
}

/// Taken out of the group while its reply is awaited, a participant is skipped. One that replied
/// changes nothing, and neither holds back a round it was not asked in.
#[test]
fn leaving_the_group_leaves_no_round_waiting() {
    let group = Group::new(&["c1", "c2", "c3"], &[]);
    let takes_part = |name: &str, takes_part| {
        group.board.member_consensus_set(&YOU, &group.project, name, takes_part).unwrap();
    };
    group.asks("SQLite or files?");
    group.all_reply(&["c1"]);
    takes_part("c1", false);
    assert_eq!(group.status(1, "c1"), Status::Answered);
    takes_part("c2", false);
    assert_eq!((group.status(1, "c2"), group.waiting("c2")), (Status::Skipped, 0));
    assert_eq!((group.status(1, "c3"), group.waiting("lead")), (Status::Pending, 0), "still sealed");
    group.reads("c3");
    group.board.consensus_clarify(&group.who("c3"), &group.project, None, "How big?").unwrap();
    group.reads("lead");
    takes_part("c3", true);
    assert_eq!(group.status(1, "c3"), Status::WaitingForOwner, "it was in already");
    takes_part("c3", false);
    let bundle = group.reads("lead");
    assert!(bundle.contains("Replied: 1 of 3. Skipped: @c2, @c3.") && bundle.contains("c1's view"), "{bundle}");
    assert_eq!(group.shows("c3", Some(1)).unwrap().entries.len(), 2, "it may still read the round it was in");

    // The Coordinator is in no group to be taken out of, and its round goes on.
    takes_part("c1", true);
    group.asks_again(Kind::Verify, "It locks.", &["c1"]).unwrap();
    takes_part("lead", false);
    assert_eq!((group.status(1, "c1"), group.shows("you", None).unwrap().state), (Status::Pending, State::Active));
}

/// Taking a participant off the team ends the wait for it; the Coordinator, its round.
#[test]
fn leaving_the_team_leaves_no_round_waiting() {
    let group = Group::new(&["c1", "c2"], &[]);
    group.asks("SQLite or files?");
    group.all_reply(&["c1"]);
    group.board.member_remove(&YOU, &group.project, "c2").unwrap();
    let bundle = group.reads("lead");
    assert!(bundle.contains("Replied: 1 of 2. Skipped: @c2."), "{bundle}");

    group.closes("Done.");
    group.asks("Next?");
    group.reads("c1");
    group.board.member_remove(&YOU, &group.project, "lead").unwrap();
    assert_eq!(group.shows("you", Some(2)).unwrap().state, State::Closed);
    assert!(!group.turn_ends("c1"));
    assert_eq!(group.waiting("c1"), 0);
}

/// A name that comes back comes back as who it was: all that was told to a Coordinator, or written
/// by a participant, is under it.
#[test]
fn a_former_members_name_is_not_used_again_across_the_coordinators_place() {
    let group = Group::new(&["c1"], &["apart"]);
    let hire = |spec: MemberSpec| group.board.member_hire(&YOU, &group.project, &spec, None, "p-again", None);
    let counsel = |name: &str| spec(name, MemberRole::Counsel);
    let coordinator = |name: &str| MemberSpec { is_consensus_coordinator: true, ..counsel(name) };
    for name in ["lead", "c1", "apart"] {
        group.board.member_remove(&YOU, &group.project, name).unwrap();
    }
    let was_coordinator = "lead belonged to a former Consensus Coordinator";
    assert!(refusal(hire(counsel("lead"))).starts_with(was_coordinator));
    assert!(refusal(hire(MemberSpec { in_consensus: true, ..counsel("lead") })).starts_with(was_coordinator));
    assert!(refusal(hire(spec("lead", MemberRole::Reviewer))).starts_with(was_coordinator));
    for name in ["c1", "apart"] {
        let refused = refusal(hire(coordinator(name)));
        assert!(
            refused.contains("a former Counsel") && refused.contains("for a Consensus Coordinator seat"),
            "{refused}"
        );
    }
    let refused = refusal(group.board.members_hire(&YOU, &group.project, &[coordinator("c1")], &["p".into()], &[None]));
    assert!(refused.contains("a former Counsel"), "{refused}");
    // Refused, it is as it was; in the place it had, it comes back.
    assert!(hire(coordinator("lead")).unwrap().is_consensus_coordinator);
    let back = MemberSpec { in_consensus: true, ..counsel("apart") };
    assert!(group.board.member_hire(&YOU, &group.project, &back, None, "p-back", None).unwrap().in_consensus);
}
