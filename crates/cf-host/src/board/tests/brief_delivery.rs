//! What a session is given of its role brief and its user's rules, by each way it can be given them,
//! and that none is taken for given before it was (`brief.rs`): every kind of role, on each harness
//! with hooks of its own ways, through each thing that can happen to a session.
//!
//! No harness runs: [`Seat`] makes the calls a terminal's hooks make, in the order they make them,
//! and hands on what they are answered as `cf4 session-role` does. What a launch leaves of the brief
//! in its terminal is set here for the matrix ([`Seat::launches`]); the tests at the end have the board
//! start the terminal itself ([`Seat::started`]).

use super::global_rules::TakesUp;
use super::sessions::taken_up;
use super::team_news::{started_again, KeptHarness};
use super::*;

use cf_proto::{GlobalRules, RoleRules};

/// What one answer or read gives a session of its brief, with the rules in it.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Given {
    /// The whole brief.
    Role(String),
    /// The rules alone, in place of those before.
    Rules(String),
    /// Where to read the brief.
    Pointer,
    Nothing,
}

use Given::{Nothing, Pointer};

fn role(rules: &str) -> Given {
    Given::Role(rules.to_owned())
}

fn rules(rules: &str) -> Given {
    Given::Rules(rules.to_owned())
}

/// The roles of the matrix: the three seats that outlive tasks, and two that take them.
const ROLES: [(MemberRole, bool); 5] = [
    (MemberRole::Chief, false),
    (MemberRole::Counsel, false),
    (MemberRole::Counsel, true),
    (MemberRole::Worker, false),
    (MemberRole::Video, false),
];

/// The harnesses of the matrix, one for each way a session is told its role: Claude Code's launch
/// carries it into every session, and its start hook speaks only once compacted; Codex's carries it
/// too, but a conversation taken up keeps the one it began with, and its start hook speaks; Muse
/// Code's start hook alone tells it; and so does Devin's, which runs at no compaction. Grok Build's
/// launch carries it as Codex's does, but no start hook is heard, and no session says when it began.
fn harnesses() -> [Arc<dyn Harness>; 5] {
    [
        Arc::new(cf_harness::Claude),
        Arc::new(cf_harness::Codex),
        Arc::new(cf_harness::Muse),
        Arc::new(cf_harness::Devin),
        Arc::new(cf_harness::Grok),
    ]
}

/// The pane of a terminal the board started. Its program ends at once: this stands for one still
/// running.
const RUNNING: &str = "p-stands-for-it";

/// A member's running terminal, as its harness's hooks and its agent call the board from it.
struct Seat {
    rt: Arc<BoardRuntime>,
    project: cf_ledger::Project,
    member: cf_ledger::Member,
    key: PaneKey,
    harness: Arc<dyn Harness>,
    session: Mutex<String>,
    tmp: tempfile::TempDir,
}

impl Seat {
    /// With the rules `BLUE`, and no terminal yet.
    fn new(role: MemberRole, coordinates: bool, harness: Arc<dyn Harness>) -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::clone(&harness)]);
        let project = project_of(&rt, tmp.path(), "p");
        let member = member_on(&rt, &project, "me", role, harness.id(), None);
        rt.board.ledger().member_set_consensus(member.id, coordinates, false).unwrap();
        let member = rt.board.ledger().member(member.id).unwrap().unwrap();
        let key = if role.takes_tasks() { routed_task_on(&rt, &project, &member) } else { PaneKey::own(member.id) };
        let seat = Self { rt, project, member, key, harness, session: Mutex::new("s-1".to_owned()), tmp };
        seat.saves("BLUE");
        seat
    }

    /// Just launched, before any hook of its harness ran.
    fn launched(role: MemberRole, coordinates: bool, harness: Arc<dyn Harness>) -> Self {
        let seat = Self::new(role, coordinates, harness);
        seat.launches("rg-1", None);
        seat
    }

    /// Started by the board on a new conversation, on a harness that carries the role into each
    /// session begun in its terminal and sends a conversation taken up the one it began with, as Codex
    /// does.
    fn started(role: MemberRole) -> Self {
        let harness = TakesUp { kept: KeptHarness(Arc::default()), carries_role: true, keeps_first_role: true };
        let seat = Self::new(role, false, Arc::new(harness));
        seat.is_started_by_the_board();
        let (.., name) = seat.live(|live| live.to_keep.clone()).expect("a new conversation");
        *seat.session.lock().unwrap() = name;
        seat
    }

    fn is_started_by_the_board(&self) {
        self.rt.slots().remove(&self.key);
        let started = self.rt.try_start(&self.member, self.key, None, &lifecycle::ConvCheck::Unchecked);
        let (live, _pane) = started.unwrap();
        let live = LivePane { pane_id: RUNNING.to_owned(), ..live };
        self.rt.slots().insert(self.key, TerminalSlot { live: Some(live), ..Default::default() });
    }

    /// Started again by the board on the conversation written down for it, its record on disk.
    fn is_started_again_by_the_board(&self) {
        let session = self.session.lock().unwrap().clone();
        std::fs::write(Path::new(&self.project.dir).join(&session), "said").unwrap();
        self.is_started_by_the_board();
        assert_eq!(self.live(|live| live.took_up.as_ref().map(|took_up| took_up.name.clone())), Some(session));
    }

    /// Its harness is up: the watcher of its terminal hears it idle for the first time.
    fn comes_up(&self) {
        self.rt.record_report(self.key, RUNNING, Some((ProgramState::Idle, None)));
    }

    /// The conversation written down for its terminal, with what that is known to hold.
    fn written_down(&self) -> Option<(String, AckedRevisions)> {
        let ledger = self.rt.board.ledger();
        let (_, name) = ledger.conversation_of(self.key.member, self.key.task).unwrap()?;
        Some((name, ledger.conversation_acked(self.key.member, self.key.task).unwrap()))
    }

    /// What a session that holds its brief as it is now holds.
    fn brief_now(&self) -> AckedRevisions {
        self.rt.brief_of(&self.member, self.key).revisions()
    }

    /// Its terminal as a launch leaves it, on a new conversation or on the one it `was` in.
    fn launches(&self, grant: &str, was: Option<AckedRevisions>) {
        self.rt.board.ledger().run_grant_issue(grant, self.key.member, self.key.task, 1, 10_000).unwrap();
        let mut live = dummy_live_pane(grant, grant, Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        let of_task = Some((self.key.task, self.harness.id().to_owned()));
        if self.harness.id() == "devin" {
            live.named_by_its_record = of_task;
        } else {
            live.session_slot = of_task;
        }
        live.supports_mcp = self.rt.harness_supports_mcp(self.harness.id());
        live.started_on.0 = self.harness.id().to_owned();
        live.launch_dir = self.tmp.path().join("launched");
        live.took_up = was.map(|_| taken_up(&self.session.lock().unwrap()));
        self.rt.slots().remove(&self.key);
        let brief = self.rt.brief_of(&self.member, self.key);
        // Grok Build's launch counts for nothing in a session taken up, which keeps its first rules.
        let tells_nothing = self.harness.tells_role_by_hook() || (self.is_grok() && was.is_some());
        live.carried = if tells_nothing { AckedRevisions::default() } else { brief.revisions() };
        live.acked = brief::held_at_start(self.harness.as_ref(), live.carried, was);
        live.rules_of_its_task = brief.rules().filter(|_| !self.member.standing()).map(str::to_owned);
        self.rt.slots().insert(self.key, TerminalSlot { live: Some(live), ..Default::default() });
    }

    /// Its terminal ended, and started again on the conversation it was in.
    fn is_started_again(&self) {
        let was = self.rt.board.ledger().conversation_acked(self.key.member, self.key.task).unwrap();
        self.launches("rg-2", Some(was));
    }

    /// The person saves `all` as the one block of its thread's rules.
    fn saves(&self, all: &str) {
        save_rules(&self.rt, &self.project.slug, all);
    }

    /// The person saves `text` in each block its brief holds.
    fn saves_in_each_block(&self, text: &str) {
        let rules = GlobalRules {
            all: text.to_owned(),
            roles: vec![RoleRules { role: self.member.role, text: text.to_owned() }],
            consensus_coordinator: text.to_owned(),
        };
        save_blocks(&self.rt, &self.project.slug, rules);
    }

    fn calls(&self, call: BoardCall) -> BoardReply {
        let grant = self.live(|live| live.grant.clone());
        let session = self.session.lock().unwrap().clone();
        self.rt.handle(Some(&grant), None, Some(&session), None, call).unwrap()
    }

    fn live<T>(&self, look: impl FnOnce(&mut LivePane) -> T) -> T {
        look(self.rt.slots().get_mut(&self.key).unwrap().live.as_mut().unwrap())
    }

    fn is_grok(&self) -> bool {
        self.harness.id() == "grok"
    }

    /// What a hook is answered, and the revision it hands that on by.
    fn asks(&self, compacted: bool, starts: bool) -> (Option<String>, Option<String>) {
        self.asks_when(compacted, starts, false)
    }

    fn asks_when(&self, compacted: bool, starts: bool, ends: bool) -> (Option<String>, Option<String>) {
        match self.calls(BoardCall::TeamNews { told: None, compacted, starts, ends }) {
            BoardReply::TeamNews { news, revision } => (news, revision),
            other => panic!("expected TeamNews, got {other:?}"),
        }
    }

    fn says_handed_on(&self, revision: Option<String>) {
        self.calls(BoardCall::TeamNews { told: Some(revision.unwrap()), compacted: false, starts: false, ends: false });
    }

    /// A hook that hands on what it is answered.
    fn hook(&self, compacted: bool, starts: bool) -> Given {
        let (said, revision) = self.asks(compacted, starts);
        if said.is_some() {
            self.says_handed_on(revision);
        }
        self.given(said.as_deref())
    }

    /// Whether its harness's start hook tells the role: a quiet one (Claude Code's, Grok Build's) only
    /// names the session.
    fn start_hook_speaks(&self) -> bool {
        self.harness.id() != "claude" && !self.is_grok()
    }

    /// The hook of a session that starts.
    fn starts(&self) -> Given {
        if self.start_hook_speaks() {
            return self.hook(false, true);
        }
        self.calls(BoardCall::Started);
        Nothing
    }

    /// The hook of a session just compacted. Devin and Grok Build give their models nothing of what
    /// that prints.
    fn is_compacted(&self) -> Given {
        if self.harness.id() == "devin" || self.is_grok() {
            self.asks(true, false);
            return Nothing;
        }
        self.hook(true, self.start_hook_speaks())
    }

    /// The hook before what the agent does next: a turn's, or for a task, the one between two tools.
    fn turn(&self) -> Given {
        if self.member.standing() {
            return self.hook(false, false);
        }
        match self.calls(BoardCall::MidTurnCheck) {
            BoardReply::MidTurn { read_role: true, .. } => Pointer,
            BoardReply::MidTurn { read_role: false, .. } => Nothing,
            other => panic!("expected MidTurn, got {other:?}"),
        }
    }

    /// The hook as a turn of Grok Build ends, which a task's terminal has none of.
    fn turn_ends(&self) -> Given {
        assert!(self.is_grok());
        if !self.member.standing() {
            return Nothing;
        }
        let (said, revision) = self.asks_when(false, false, true);
        if said.is_some() {
            self.calls(BoardCall::TeamNews { told: revision, compacted: false, starts: false, ends: true });
        }
        self.given(said.as_deref())
    }

    /// An Inbox read, in a turn of its own.
    fn reads(&self) -> Given {
        let BoardReply::Inbox { brief, .. } = self.calls(BoardCall::Inbox) else { panic!("expected Inbox") };
        self.live(|live| live.read_this_turn = None);
        self.given(brief.as_deref())
    }

    /// `/new` or `/clear`: the next call names another session. Where a session keeps the role it began
    /// with and its name says when that was, this one says that it began in this terminal.
    fn begins_anew(&self) {
        let mut session = self.session.lock().unwrap();
        *session = match self.harness.id() {
            "codex" => format!("ffffffff-ffff-7{}", &Uuid::new_v4().to_string()[15..]),
            "kept" => "began-20000".to_owned(),
            _ => format!("{session}+"),
        };
    }

    /// What `said` gives of its brief: a whole one always names it, and is said to replace another
    /// only where its session may hold one.
    fn given(&self, said: Option<&str>) -> Given {
        let Some(said) = said else { return Nothing };
        let block = || {
            let from = said.find("<user_rules>\n").map(|at| at + "<user_rules>\n".len());
            from.map_or("", |from| said[from..].split_once("\n</user_rules>").unwrap().0).to_owned()
        };
        let channel = self.live(|live| channel_of(live.supports_mcp));
        if said.contains(&format!("You are **@{}**", self.member.name)) {
            Given::Role(block())
        } else if said.starts_with(text::rules_now_body("x").split_once('x').unwrap().0) {
            Given::Rules(block())
        } else if said.starts_with(text::read_role_brief_first(channel))
            || said.starts_with(text::role_brief_too_long_for_a_hook(channel))
        {
            Pointer
        } else {
            assert!(!said.contains("user_rules") && said.contains("our team as it stands"), "{said}");
            Nothing
        }
    }
}

fn save_rules(rt: &Arc<BoardRuntime>, slug: &str, all: &str) {
    save_blocks(rt, slug, GlobalRules { all: all.to_owned(), ..GlobalRules::default() });
}

fn save_blocks(rt: &Arc<BoardRuntime>, slug: &str, rules: GlobalRules) {
    let BoardReply::ThreadRules { settings, .. } =
        rt.handle(None, Some(slug), None, None, BoardCall::ThreadRulesGet).unwrap()
    else {
        panic!("expected ThreadRules");
    };
    let GlobalRules { all, roles, consensus_coordinator } = rules;
    let expected_revision = settings.revision;
    let call = BoardCall::ThreadRulesSet { expected_revision, all, roles, consensus_coordinator };
    rt.handle(None, Some(slug), None, None, call).unwrap();
}

/// What a session is given step by step, on each of the [`harnesses`] in their order.
type OnEach = [Vec<Given>; 5];

/// Runs `event` in every role on every harness, and holds what each step gave against what a seat that
/// `outlives` tasks, and one `at_a_task`, is to be given.
fn matrix(event: impl Fn(&Seat) -> Vec<Given>, outlives: OnEach, at_a_task: OnEach) {
    for ((harness, outlives), at_a_task) in harnesses().iter().zip(&outlives).zip(&at_a_task) {
        in_every_role(harness, &event, outlives, at_a_task);
    }
}

/// [`matrix`] on one harness.
fn in_every_role(
    harness: &Arc<dyn Harness>,
    event: impl Fn(&Seat) -> Vec<Given>,
    outlives: &[Given],
    at_a_task: &[Given],
) {
    for (role, coordinates) in ROLES {
        let expected = if role.takes_tasks() { at_a_task } else { outlives };
        let seat = Seat::launched(role, coordinates, Arc::clone(harness));
        let case = format!("{role:?} (coordinates: {coordinates}) on {}", harness.id());
        assert_eq!(event(&seat), expected, "{case}");
        // Whatever happened, it was then given all there is: nothing is said twice.
        assert_eq!([seat.turn(), seat.reads(), seat.turn()], [Nothing, Nothing, Nothing], "{case}: after");
        assert_eq!(seat.live(|live| live.acked), seat.brief_now(), "{case}");
    }
}

/// `given` on every harness alike.
fn alike(given: &[Given]) -> OnEach {
    std::array::from_fn(|_| given.to_vec())
}

/// Fresh start: the launch's own instructions carry the brief, or the start hook gives it.
#[tokio::test]
async fn a_fresh_session_is_given_its_brief_once() {
    let event = |seat: &Seat| vec![seat.starts(), seat.turn(), seat.reads()];
    let given = || {
        let by_hook = vec![role("BLUE"), Nothing, Nothing];
        [vec![Nothing; 3], vec![Nothing; 3], by_hook.clone(), by_hook, vec![Nothing; 3]]
    };
    matrix(event, given(), given());
}

/// The rules change and the person types at once: the turn itself brings them, and the next turn or
/// read does not. A task goes on with the rules it was started with.
#[tokio::test]
async fn rules_changed_live_are_given_with_the_very_next_turn_but_to_no_task_under_way() {
    let event = |seat: &Seat| {
        seat.starts();
        seat.saves("GREEN");
        vec![seat.turn(), seat.turn(), seat.reads()]
    };
    matrix(event, alike(&[rules("GREEN"), Nothing, Nothing]), alike(&[Nothing, Nothing, Nothing]));
}

/// The same where no turn begins before its next read.
#[tokio::test]
async fn rules_changed_live_are_given_with_the_next_read_but_to_no_task_under_way() {
    let event = |seat: &Seat| {
        seat.starts();
        seat.saves("GREEN");
        vec![seat.reads(), seat.turn()]
    };
    matrix(event, alike(&[rules("GREEN"), Nothing]), alike(&[Nothing, Nothing]));
}

/// `/new` after the rules changed: what the launch still carries into the session is put right. Grok
/// Build's may as well be `/resume` onto a session of other rules: it is told to read its brief.
#[tokio::test]
async fn a_session_begun_anew_is_given_what_its_harness_does_not_bring_into_it() {
    let event = |seat: &Seat| {
        seat.starts();
        seat.saves("GREEN");
        seat.turn();
        seat.begins_anew();
        vec![seat.starts(), seat.turn(), seat.reads()]
    };
    let by_hook = |rules: &str| vec![role(rules), Nothing, Nothing];
    let groks = |rules: &str| vec![Nothing, Pointer, role(rules)];
    let outlives = [
        vec![Nothing, rules("GREEN"), Nothing],
        vec![rules("GREEN"), Nothing, Nothing],
        by_hook("GREEN"),
        by_hook("GREEN"),
        groks("GREEN"),
    ];
    let at_a_task = [vec![Nothing; 3], vec![Nothing; 3], by_hook("BLUE"), by_hook("BLUE"), groks("BLUE")];
    matrix(event, outlives, at_a_task);
}

/// `/new` once the terminal was started again: what that launch carried is in it, or it is told.
#[tokio::test]
async fn a_session_begun_anew_after_a_restart_is_given_what_its_harness_does_not_bring_into_it() {
    let event = |seat: &Seat| {
        seat.starts();
        seat.saves("GREEN");
        seat.is_started_again();
        seat.starts();
        seat.begins_anew();
        vec![seat.starts(), seat.turn(), seat.reads()]
    };
    let given = || {
        let by_hook = vec![role("GREEN"), Nothing, Nothing];
        [vec![Nothing; 3], vec![Nothing; 3], by_hook.clone(), by_hook, vec![Nothing, Pointer, role("GREEN")]]
    };
    matrix(event, given(), given());
}

/// A compaction takes away all but what the harness brings back. Devin's hook can give its model
/// nothing: its next step is told to read the brief, at a task too, until it does. Nor can Grok
/// Build's, but its launch's brief is brought back: the next turn puts the rules right.
#[tokio::test]
async fn a_compacted_session_is_given_what_its_harness_does_not_bring_back() {
    let event = |seat: &Seat| {
        seat.starts();
        seat.saves("GREEN");
        seat.turn();
        vec![seat.is_compacted(), seat.turn(), seat.turn(), seat.reads()]
    };
    let at_once = |given: Given| vec![given, Nothing, Nothing, Nothing];
    let devins = |rules: &str| vec![Nothing, Pointer, Pointer, role(rules)];
    matrix(
        event,
        [
            at_once(rules("GREEN")),
            at_once(rules("GREEN")),
            at_once(role("GREEN")),
            devins("GREEN"),
            vec![Nothing, rules("GREEN"), Nothing, Nothing],
        ],
        [at_once(Nothing), at_once(Nothing), at_once(role("BLUE")), devins("BLUE"), at_once(Nothing)],
    );
}

/// Started again on its conversation: given nothing it holds already, and the rules where they
/// changed since. A session told by a hook is told by it again.
#[tokio::test]
async fn a_conversation_taken_up_again_is_given_only_what_changed_since() {
    let by_hook = |rules: &str| vec![role(rules), Nothing, Nothing];
    let unchanged = |seat: &Seat| {
        seat.starts();
        seat.saves("GREEN");
        seat.turn();
        if !seat.member.standing() {
            // Its task's rules are those of the launch: put back, a start again changes none.
            seat.saves("BLUE");
        }
        seat.is_started_again();
        vec![seat.starts(), seat.turn(), seat.reads()]
    };
    let nothing = || vec![Nothing; 3];
    matrix(
        unchanged,
        [nothing(), nothing(), by_hook("GREEN"), by_hook("GREEN"), nothing()],
        [nothing(), nothing(), by_hook("BLUE"), by_hook("BLUE"), nothing()],
    );

    let changed = |seat: &Seat| {
        seat.starts();
        seat.saves("GREEN");
        seat.is_started_again();
        vec![seat.starts(), seat.turn(), seat.reads()]
    };
    let codexs = || vec![rules("GREEN"), Nothing, Nothing];
    let with_a_turn = || vec![Nothing, rules("GREEN"), Nothing];
    let with_a_read = || vec![Nothing, Nothing, rules("GREEN")];
    matrix(
        changed,
        [with_a_turn(), codexs(), by_hook("GREEN"), by_hook("GREEN"), with_a_turn()],
        [with_a_read(), codexs(), by_hook("GREEN"), by_hook("GREEN"), with_a_read()],
    );
}

/// A start hook that never ran (disabled, or it died): its harness's launch said the role would be
/// told, and nothing takes it for told. The next step points to it, and the first read gives it.
#[tokio::test]
async fn a_session_whose_start_hook_never_ran_is_still_given_its_brief() {
    let event = |seat: &Seat| vec![seat.turn(), seat.reads()];
    let given = || {
        let by_hook = vec![Pointer, role("BLUE")];
        [vec![Nothing; 2], vec![Nothing; 2], by_hook.clone(), by_hook, vec![Nothing; 2]]
    };
    matrix(event, given(), given());
}

/// The same where the hook asked, and never said that it handed the answer on.
#[tokio::test]
async fn what_a_hook_did_not_say_it_handed_on_is_given_again() {
    let event = |seat: &Seat| {
        seat.asks(false, true);
        let first = seat.reads();
        seat.saves("GREEN");
        if seat.member.standing() {
            assert_eq!(seat.given(seat.asks(false, false).0.as_deref()), rules("GREEN"));
        }
        vec![first, seat.turn()]
    };
    let given = |then: Given| {
        let by_hook = vec![role("BLUE"), then.clone()];
        let carried = vec![Nothing, then];
        [carried.clone(), carried.clone(), by_hook.clone(), by_hook, carried]
    };
    matrix(event, given(rules("GREEN")), given(Nothing));
}

/// A brief past what a harness takes of a hook (`session_role::ANSWER_MOST`) is pointed to, and not
/// taken for given until it is read; so are rules alone, but the longest a save takes always fit. No
/// save makes a brief that long today: these rules are written past it. Grok Build takes less, and not
/// every rules a save takes fit.
#[tokio::test]
async fn what_is_too_long_for_a_hook_is_pointed_to_until_it_is_read() {
    let long = "\"".repeat(8_000);
    let written = |seat: &Seat| {
        let rules = GlobalRules { all: long.clone(), ..GlobalRules::default() };
        seat.rt.board.ledger().project_rules_set(seat.project.id, &rules).unwrap();
    };
    let longest = "\"".repeat(2_500);
    let starts = |seat: &Seat| {
        written(seat);
        seat.launches("rg-long", None);
        let mut given = vec![seat.starts(), seat.turn(), seat.reads()];
        seat.saves_in_each_block(&longest);
        given.extend([seat.turn(), seat.reads()]);
        given
    };
    let given = |last: Given| {
        let carried = vec![Nothing, Nothing, Nothing, last.clone(), Nothing];
        let by_hook = vec![Pointer, Pointer, role(&long), last.clone(), Nothing];
        let pointed_to = if last == Nothing { Nothing } else { Pointer };
        let groks = vec![Nothing, Nothing, Nothing, pointed_to, last];
        [carried.clone(), carried, by_hook.clone(), by_hook, groks]
    };
    matrix(starts, given(rules(&longest)), given(Nothing));

    let changed_live = |seat: &Seat| {
        seat.starts();
        written(seat);
        vec![seat.turn(), seat.turn(), seat.reads()]
    };
    matrix(changed_live, alike(&[Pointer, Pointer, rules(&long)]), alike(&[Nothing, Nothing, Nothing]));
}

/// What Grok Build is given as a turn ends, when no tool was used in it, is what the next one would be
/// given: once, and to no task, whose terminal has no such hook.
#[tokio::test]
async fn a_turn_of_grok_that_ends_is_given_what_its_session_lacks() {
    let grok: Arc<dyn Harness> = Arc::new(cf_harness::Grok);
    let on_grok = |event: fn(&Seat), outlives: &[Given], at_a_task: &[Given]| {
        let ends = |seat: &Seat| {
            seat.starts();
            event(seat);
            vec![seat.turn_ends(), seat.turn_ends(), seat.reads()]
        };
        in_every_role(&grok, ends, outlives, at_a_task);
    };
    let nothing = [Nothing, Nothing, Nothing];
    let green = [rules("GREEN"), Nothing, Nothing];
    on_grok(|_| {}, &nothing, &nothing);
    on_grok(|seat| seat.saves("GREEN"), &green, &nothing);
    on_grok(
        |seat| {
            seat.saves("GREEN");
            seat.turn();
            seat.is_compacted();
        },
        &green,
        &nothing,
    );
    on_grok(
        |seat| {
            seat.saves("GREEN");
            seat.is_started_again();
            seat.starts();
        },
        &green,
        &[Nothing, Nothing, rules("GREEN")],
    );
    on_grok(
        |seat| {
            seat.begins_anew();
            seat.starts();
        },
        &[Pointer, Pointer, role("BLUE")],
        &[Nothing, Nothing, role("BLUE")],
    );
}

/// The team is no news as a turn ends, or each session begun anew would answer its first plain
/// question twice: the next tool call brings it.
#[tokio::test]
async fn a_turn_that_ends_is_not_told_the_team() {
    let seat = Seat::launched(MemberRole::Chief, false, Arc::new(cf_harness::Grok));
    seat.starts();
    assert_eq!(seat.asks_when(false, false, true), (None, None));
    let (said, _) = seat.asks(false, false);
    assert!(said.is_some_and(|said| said.contains("our team as it stands")));
}

/// Grok Build cuts what its hooks say at some 10,000 characters: what fits every other harness's is
/// pointed to there, by a tool call and as a turn ends, and not taken for given until it is read.
#[tokio::test]
async fn what_is_too_long_for_groks_hook_alone_is_pointed_to_there() {
    let long = "a".repeat(9_500);
    let changed = |seat: &Seat| {
        seat.starts();
        let rules = GlobalRules { all: long.clone(), ..GlobalRules::default() };
        seat.rt.board.ledger().project_rules_set(seat.project.id, &rules).unwrap();
        let by_the_turns_end = if seat.is_grok() { seat.turn_ends() } else { Nothing };
        vec![by_the_turns_end, seat.turn(), seat.reads()]
    };
    let whole = || vec![Nothing, rules(&long), Nothing];
    let outlives = [whole(), whole(), whole(), whole(), vec![Pointer, Pointer, rules(&long)]];
    matrix(changed, outlives, alike(&[Nothing, Nothing, Nothing]));
}

/// The role file a save writes again is for the harness alone: one that could not be written keeps
/// nothing from the session.
#[cfg(unix)]
#[tokio::test]
async fn a_role_file_that_could_not_be_written_keeps_no_rules_from_a_session() {
    use std::os::unix::fs::PermissionsExt as _;
    let event = |seat: &Seat| {
        seat.starts();
        let launch_dir = seat.live(|live| live.launch_dir.clone());
        let file = seat.harness.role_file(&launch_dir, Path::new(&seat.project.dir), "").path;
        crate::launch_files::write_file(&file, "as launched").unwrap();
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o400)).unwrap();
        seat.saves("GREEN");
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "as launched");
        vec![seat.turn()]
    };
    matrix(event, alike(&[rules("GREEN")]), alike(&[Nothing]));
}

/// The rules saved twice while a hook is on its way: its late word that it handed on the first is
/// never taken for the second, asked for since or not.
#[tokio::test]
async fn a_late_word_of_rules_saved_over_is_not_taken_for_the_rules_as_they_are() {
    for asked_again in [false, true] {
        let event = |seat: &Seat| {
            seat.starts();
            seat.saves("GREEN");
            if !seat.member.standing() {
                return vec![seat.turn()];
            }
            let (said, late) = seat.asks(false, false);
            assert_eq!(seat.given(said.as_deref()), rules("GREEN"));
            seat.saves("RED");
            if asked_again {
                assert_eq!(seat.given(seat.asks(false, false).0.as_deref()), rules("RED"));
            }
            seat.says_handed_on(late);
            vec![seat.turn()]
        };
        matrix(event, alike(&[rules("RED")]), alike(&[Nothing]));
    }
}

/// The rules of another thread in the same folder are none of its own.
#[tokio::test]
async fn a_sibling_threads_rules_reach_no_session_of_this_one() {
    let event = |seat: &Seat| {
        seat.starts();
        seat.rt.board.ledger().project_add("p-2", "p", &seat.project.dir, 1).unwrap();
        save_rules(&seat.rt, "p-2", "RED");
        let given = vec![seat.turn(), seat.reads()];
        assert!(seat.rt.brief_of(&seat.member, seat.key).whole().contains("<user_rules>\nBLUE\n</user_rules>"));
        given
    };
    matrix(event, alike(&[Nothing, Nothing]), alike(&[Nothing, Nothing]));
}

/// A member's `role_read` gives its session the whole brief, and only its own terminal's does: that of
/// an ended one, still running, gives the one running now nothing.
#[tokio::test]
async fn a_role_read_gives_its_brief_to_the_session_that_read_it_alone() {
    let event = |seat: &Seat| {
        seat.rt.board.ledger().run_grant_issue("rg-old", seat.key.member, seat.key.task, 1, 10_000).unwrap();
        let BoardReply::RoleBrief { brief, .. } =
            seat.rt.handle(Some("rg-old"), None, None, None, BoardCall::RoleBrief).unwrap()
        else {
            panic!("expected RoleBrief");
        };
        assert_eq!(seat.given(Some(&brief)), role("BLUE"));
        let before = seat.turn();
        let BoardReply::RoleBrief { brief, .. } = seat.calls(BoardCall::RoleBrief) else {
            panic!("expected RoleBrief");
        };
        vec![before, seat.given(Some(&brief)), seat.turn(), seat.reads()]
    };
    let given = || {
        let after = |before: Given| vec![before, role("BLUE"), Nothing, Nothing];
        [after(Nothing), after(Nothing), after(Pointer), after(Pointer), after(Nothing)]
    };
    matrix(event, given(), given());
}

/// What a conversation was given is written down with it: on a harness that sends one taken up the
/// role it began with (Codex), a start on it again gives nothing it holds, and the rules alone where
/// those changed. One the record of which knows nothing (written before the board kept it) is given
/// the brief whole.
#[tokio::test]
async fn what_a_conversation_was_given_is_known_when_its_terminal_starts_again() {
    let tmp = tempfile::tempdir().unwrap();
    let harness = TakesUp { kept: KeptHarness(Arc::default()), carries_role: true, keeps_first_role: true };
    let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(10_000)), vec![Arc::new(harness)]);
    let p = project_of(&rt, tmp.path(), "p");
    let chief = member_on(&rt, &p, "chief", MemberRole::Chief, "kept", None);
    let key = PaneKey::own(chief.id);
    save_rules(&rt, "p", "BLUE");
    rt.board.ledger().conversation_set(chief.id, None, "kept", "thread-1", 100).unwrap();
    std::fs::write(Path::new(&p.dir).join("thread-1"), "said").unwrap();
    let first_read = || {
        rt.handle(None, Some("p"), None, None, BoardCall::MemberStop { name: "chief".into() }).unwrap();
        let grant = started_again(&rt, key, "chief");
        // Its program ends at once: the pane stands for one still running.
        rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap().pane_id = "p-stands-for-it".to_owned();
        match rt.handle(Some(&grant), None, None, None, BoardCall::Inbox).unwrap() {
            BoardReply::Inbox { brief, .. } => brief,
            other => panic!("expected Inbox, got {other:?}"),
        }
    };
    let brief = rt.role_brief_for(&chief, MemberRole::Chief, text::Channel::Cli);
    assert_eq!(first_read(), Some(format!("{}\n\n{brief}", text::BRIEF_REPLACES_EARLIER)));
    assert_eq!(first_read(), None, "it holds it all");
    save_rules(&rt, "p", "GREEN");
    let green = text::user_rules_section(MemberRole::Chief, "GREEN", "");
    assert_eq!(first_read(), Some(text::rules_now_body(&green)));
    assert_eq!(first_read(), None);
}

/// A task's terminal the board started keeps the rules of its start to its end, whichever way it might
/// be told of others; that of a seat which outlives tasks takes the new ones.
#[tokio::test]
async fn a_started_terminal_keeps_its_rules_at_a_task_alone() {
    for (of, given, holds) in [
        (MemberRole::Worker, Nothing, "BLUE"),
        (MemberRole::Video, Nothing, "BLUE"),
        (MemberRole::Chief, rules("GREEN"), "GREEN"),
    ] {
        let seat = Seat::started(of);
        seat.saves("GREEN");
        assert_eq!([seat.turn(), seat.reads()], [given, Nothing], "{of:?}");
        let BoardReply::RoleBrief { brief, .. } = seat.calls(BoardCall::RoleBrief) else {
            panic!("expected RoleBrief");
        };
        assert_eq!(seat.given(Some(&brief)), role(holds), "{of:?}");
    }
}

/// The conversation a start began is written down once its harness is up, with what the launch gave
/// it: a start on it again gives it the rules alone, where they changed since.
#[tokio::test]
async fn a_conversation_begun_by_a_start_is_written_down_with_what_that_gave_it() {
    for of in [MemberRole::Chief, MemberRole::Worker] {
        let seat = Seat::started(of);
        assert_eq!(seat.written_down(), None, "{of:?}: its harness is not up");
        seat.comes_up();
        let begun = seat.session.lock().unwrap().clone();
        assert_eq!(seat.written_down(), Some((begun, seat.brief_now())), "{of:?}");

        seat.is_started_again_by_the_board();
        assert_eq!(seat.reads(), Nothing, "{of:?}: it holds it all");
        seat.saves("GREEN");
        seat.is_started_again_by_the_board();
        assert_eq!([seat.reads(), seat.reads()], [rules("GREEN"), Nothing], "{of:?}");
    }
}

/// `/new` in a terminal the board started: the session it is in from then is written down with what
/// the launch brings into it, not with what the one it left was given since, nor as one of which
/// nothing is known. A start on it again gives it the rules alone.
#[tokio::test]
async fn a_session_begun_anew_is_written_down_with_what_the_launch_brings_into_it() {
    let seat = Seat::started(MemberRole::Chief);
    let launched_with = seat.brief_now();
    seat.comes_up();
    seat.saves("GREEN");
    assert_eq!(seat.reads(), rules("GREEN"));
    assert_eq!(seat.written_down().map(|(_, holds)| holds), Some(seat.brief_now()));

    seat.begins_anew();
    seat.calls(BoardCall::Started);
    let anew = seat.session.lock().unwrap().clone();
    assert_eq!(seat.written_down(), Some((anew, launched_with)));
    seat.is_started_again_by_the_board();
    assert_eq!([seat.reads(), seat.reads()], [rules("GREEN"), Nothing]);
}

/// Devin's conversation, which its own record names, is written down with what it was given too, once
/// the record names it. What a session begun anew was given is not taken for given to the one it left,
/// which stays the one written down until the record names the new one.
#[tokio::test]
async fn what_devins_conversation_was_given_is_written_down_with_the_one_its_record_names() {
    for (role, coordinates) in ROLES {
        let seat = Seat::launched(role, coordinates, Arc::new(cf_harness::Devin));
        let ledger = seat.rt.board.ledger();
        let record_names = |name: &str| ledger.conversation_set(seat.key.member, seat.key.task, "devin", name, 1);
        seat.starts();
        assert_eq!(seat.written_down(), None, "{role:?}");
        record_names("s-1").unwrap();
        seat.rt.told_kept(seat.key);
        let first = Some(("s-1".to_owned(), seat.brief_now()));
        assert!(seat.brief_now().role.is_some() && seat.brief_now().rules.is_some());
        assert_eq!(seat.written_down(), first, "{role:?}");

        seat.begins_anew();
        seat.asks(false, true);
        assert!(seat.live(|live| live.hook_session.not_in_record && live.acked == AckedRevisions::default()));
        seat.rt.acked_kept(seat.key);
        assert_eq!(seat.written_down(), first, "{role:?}: the record still names the one it left");

        assert_eq!(seat.reads(), Given::Role("BLUE".to_owned()), "{role:?}");
        record_names("s-1+").unwrap();
        assert_eq!(seat.written_down(), Some(("s-1+".to_owned(), AckedRevisions::default())), "{role:?}");
        seat.rt.on_session_switched(seat.key, "s-1+");
        assert_eq!(seat.written_down(), Some(("s-1+".to_owned(), seat.brief_now())), "{role:?}");
    }
}

/// Its launch can give no role, as Devin's where the person's own config cannot be carried, and its
/// program stays open.
#[cfg(unix)]
struct Unbriefed;

#[cfg(unix)]
impl Harness for Unbriefed {
    fn id(&self) -> &'static str {
        "unbriefed"
    }
    fn flags(&self) -> &'static [Flag] {
        &[]
    }
    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        LaunchSpec {
            program: "/bin/cat".to_owned(),
            status: StatusSource { settle_ms: 0, first_turn_within_ms: 0, passive_permission_block: None },
            briefed: false,
            conversation: Named::AsAsked,
            ..MockHarness("unbriefed").launch(member)
        }
    }
}

/// Where a launch gives no role, a seat that outlives tasks is typed the request to read it and wait.
/// A task's terminal never is, not even on a new conversation with its assignment read already: it is
/// to work, not to wait.
#[cfg(unix)]
#[tokio::test]
async fn a_launch_without_a_role_has_no_task_asked_to_confirm_it_and_wait() {
    for (role, coordinates) in ROLES {
        let seat = Seat::new(role, coordinates, Arc::new(Unbriefed));
        let ledger = seat.rt.board.ledger();
        if let Some(task) = seat.key.task {
            let assignment = cf_ledger::NewMessage {
                project_id: seat.project.id,
                to: cf_ledger::Party::Member(seat.member.id),
                from: cf_ledger::Party::Board,
                task_id: Some(task),
                kind: cf_proto::MessageKind::Note,
                body: "Build it.",
                reply_to: None,
                subject_member_id: None,
            };
            let assignment = ledger.message_add(&assignment, 1).unwrap();
            ledger.mark_read(&[assignment.id], 2).unwrap();
        }
        seat.rt.start_pane(&seat.member, seat.key);
        let pane = seat.live(|live| {
            assert!(live.took_up.is_none() && live.acked.role.is_none());
            live.pane_id.clone()
        });
        seat.rt.record_report(seat.key, &pane, Some((ProgramState::Idle, None)));
        assert!(ledger.unread_for_member(seat.member.id).unwrap().is_empty());
        seat.rt.deliver();
        let asked = seat.live(|live| live.telling.role_boot_in_prompt());
        assert_eq!(asked, seat.member.standing(), "{role:?} (coordinates: {coordinates})");
        assert!(asked || seat.live(|live| !live.telling.line_waits_for_enter() && !live.wants_role_boot()));
    }
}
