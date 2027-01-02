//! Threads that share their memory and specs: what one does to them shows in the others, and what stays a
//! thread's own.

use cf_proto::memory::{memory_label, MemoryContribution, MemoryKind, MemoryTopic};
use cf_proto::{NativeSpecPriority, NativeSpecStatus, NativeSpecView, SpecCriterionInput};

use super::*;

const YOU: Caller = Caller::Person;

/// A thread, and its members as they call.
struct Thread {
    project: Project,
    passes: String,
}

/// A project named Demo, with a Chief, the Coordinator `lead`, the Counsels `c1` and `c2`, the workers `w1`
/// and `w2` and the reviewer `rev`.
struct Shared {
    board: Board,
    demo: Thread,
}

impl Shared {
    fn new() -> Self {
        let board = Board::new(Ledger::in_memory().unwrap(), Arc::new(ManualClock::at(1_000)));
        // So that no thread has the id of its store.
        let before = board.ledger().project_add("before", "Before", "/work/before", 1).unwrap();
        board.ledger().project_thread_add(before.id, false, "beside", "Beside", 1).unwrap();
        let demo = project_in(&board, "/work/demo", "Demo");
        assert_ne!(demo.project.id, demo.project.store_id);
        Self { board, demo }
    }

    /// Another thread of `source`'s project, with the same team.
    fn thread(&self, source: &Thread, name: &str, fork: bool) -> Thread {
        let team = self.board.ledger().members(source.project.id).unwrap();
        let passes: Vec<String> = team.iter().map(|member| format!("{name} {}", member.name)).collect();
        let args_of = &|member: &Member| member.args.clone();
        let asked =
            ThreadStart { name, description: None, fork, passes: &passes, args_of, active_specs: None, rules: None };
        let project = self.board.project_thread_start(&YOU, &source.project, &asked).unwrap().0;
        Thread { project, passes: name.to_owned() }
    }

    fn who(&self, thread: &Thread, name: &str) -> Caller {
        self.board.caller(Some(&format!("{} {name}", thread.passes))).unwrap()
    }

    fn spec(&self, thread: &Thread, slug: &str) {
        let criteria = [SpecCriterionInput { seq: None, text: "It signs in".into() }];
        let input = NativeSpecCreateInput {
            slug,
            title: slug,
            priority: NativeSpecPriority::Medium,
            objective: "Sign in",
            body_md: "",
            milestones: &[],
            criteria: &criteria,
        };
        self.board.native_spec_create(&self.who(thread, "chief"), &thread.project, &input).unwrap();
    }

    fn read_spec(&self, thread: &Thread, slug: &str) -> NativeSpecView {
        self.board.native_spec_get(&self.who(thread, "chief"), &thread.project, slug).unwrap()
    }

    /// The Chief of `thread` gives the spec another title, made from `revision`.
    fn retitle(&self, thread: &Thread, title: &str, revision: u32) -> Result<NativeSpecView, BoardError> {
        let input = NativeSpecUpdateInput {
            expected_revision: revision,
            title: Some(title),
            ..NativeSpecUpdateInput::default()
        };
        self.board.native_spec_update(&self.who(thread, "chief"), &thread.project, "auth", &input)
    }

    fn set_status(&self, thread: &Thread, status: NativeSpecStatus) {
        self.board.native_spec_set_status(&self.who(thread, "chief"), &thread.project, "auth", status).unwrap();
    }

    fn link(&self, thread: &Thread, task: &Task) -> Result<NativeSpecView, BoardError> {
        self.board.native_spec_link_task(&self.who(thread, "chief"), &thread.project, "auth", task.id)
    }

    /// A task linked to the spec and given to `to` in `thread`.
    fn given(&self, thread: &Thread, title: &str, to: &str, needs: &[i64]) -> Task {
        let opts = TaskNewOptions { needs, specs: &["auth"], ..TaskNewOptions::default() };
        self.board.task_new_given_with_options(&YOU, &thread.project, title, "Do it.", to, None, opts).unwrap()
    }

    fn state(&self, task: &Task) -> TaskState {
        self.board.ledger().task(task.id).unwrap().unwrap().state
    }

    fn save(&self, by: &Caller, thread: &Thread, summary: &str) -> Result<i64, BoardError> {
        let note = MemorySaveInput {
            kind: MemoryKind::Finding,
            topic: MemoryTopic::Test,
            summary: Some(summary),
            basis: None,
            limitation: None,
            attempt: None,
            verdict: None,
            task_id: None,
            supersedes_seq: None,
        };
        let saved = self.board.memory_save(by, &thread.project, &note)?;
        Ok(cf_proto::parse_memory_label(&saved.handle).unwrap())
    }

    /// What the person finds in `thread`'s memory: each entry's summary, and the thread it says it came from.
    fn found(&self, thread: &Thread, query: &MemorySearchQuery<'_>) -> Vec<(String, Option<String>)> {
        let found = self.board.memory_search(&YOU, &thread.project, query).unwrap();
        let mut found: Vec<_> =
            found.hits.into_iter().map(|hit| (hit.record.summary.unwrap(), hit.record.origin_thread)).collect();
        found.sort();
        found
    }
}

fn project_in(board: &Board, dir: &str, name: &str) -> Thread {
    let in_consensus = |name| MemberSpec { in_consensus: true, ..spec(name, MemberRole::Counsel) };
    let team = [
        spec("chief", MemberRole::Chief),
        MemberSpec { is_consensus_coordinator: true, ..spec("lead", MemberRole::Counsel) },
        in_consensus("c1"),
        in_consensus("c2"),
        spec("w1", MemberRole::Worker),
        spec("w2", MemberRole::Worker),
        spec("rev", MemberRole::Reviewer),
    ];
    let passes: Vec<String> = team.iter().map(|member| format!("{name} {}", member.name)).collect();
    let project = board.project_start(&YOU, dir, Some(name), &team, &passes).unwrap().0;
    Thread { project, passes: name.to_owned() }
}

fn refusal<T: std::fmt::Debug>(result: Result<T, BoardError>) -> String {
    match result.unwrap_err() {
        BoardError::Refused(why) => why,
        other => panic!("{other:?}"),
    }
}

fn not_found<T: std::fmt::Debug>(result: Result<T, BoardError>) {
    assert!(matches!(result, Err(BoardError::NotFound(_))), "{result:?}");
}

#[test]
fn every_thread_of_a_project_reads_and_writes_one_memory_and_one_set_of_specs() {
    let s = Shared::new();
    s.save(&s.who(&s.demo, "chief"), &s.demo, "Said first.").unwrap();
    s.spec(&s.demo, "auth");
    let new = s.thread(&s.demo, "Billing", false);
    let fork = s.thread(&s.demo, "Search", true);
    let apart = project_in(&s.board, "/work/demo", "Apart");

    // What is written in either once it is there is the others' too.
    s.save(&s.who(&new, "chief"), &new, "Said in the thread.").unwrap();
    s.spec(&fork, "search");
    let from = |thread: &str| Some(thread.to_owned());
    for (thread, first, second) in
        [(&s.demo, None, from("Billing")), (&new, from("Demo"), None), (&fork, from("Demo"), from("Billing"))]
    {
        let found = s.found(thread, &MemorySearchQuery::default());
        assert_eq!(found, [("Said first.".to_owned(), first), ("Said in the thread.".to_owned(), second)]);
        let specs = s.board.native_specs_list(&s.who(thread, "chief"), &thread.project, None).unwrap();
        let mut slugs: Vec<_> = specs.iter().map(|spec| spec.slug.as_str()).collect();
        slugs.sort_unstable();
        assert_eq!(slugs, ["auth", "search"]);
    }
    assert!(s.found(&apart, &MemorySearchQuery::default()).is_empty());
    assert!(s.board.native_specs_list(&YOU, &apart.project, None).unwrap().is_empty());
    // A slug taken in one thread is taken in all of them, and free in the other project.
    s.spec(&apart, "auth");
    assert_eq!(s.read_spec(&apart, "auth").revision, 1);
}

#[test]
fn a_spec_paused_in_one_thread_holds_its_unstarted_tasks_in_all_and_in_an_archived_one_once_restored() {
    let s = Shared::new();
    s.spec(&s.demo, "auth");
    let [open, mut away] = ["Billing", "Search"].map(|name| s.thread(&s.demo, name, false));
    let [here, there, kept] = [&s.demo, &open, &away].map(|thread| s.given(thread, "Build", "w1", &[]));
    let started = s.given(&open, "Started", "w2", &[]);
    s.board.inbox(&s.who(&open, "w2"), &open.project).unwrap();
    away.project = s.board.project_archive(&YOU, &away.project).unwrap();

    s.set_status(&open, NativeSpecStatus::Paused);
    assert_eq!(
        [&here, &there, &kept].map(|task| s.state(task)),
        [TaskState::Lined, TaskState::Lined, TaskState::Queued]
    );
    // Work that was read goes on.
    assert_ne!(s.state(&started), TaskState::Lined);
    for thread in [&s.demo, &open] {
        let worker = s.who(thread, "w1");
        assert!(s.board.ledger().unread_for_member(member_of(&worker).id).unwrap().is_empty());
    }

    away.project = s.board.project_restore(&YOU, &away.project).unwrap();
    assert_eq!(s.state(&kept), TaskState::Lined);
    s.set_status(&s.demo, NativeSpecStatus::Active);
    assert_eq!([&here, &there, &kept].map(|task| s.state(task)), [TaskState::Queued; 3]);
}

#[test]
fn a_spec_resumed_in_one_thread_gives_the_others_only_what_may_start() {
    let s = Shared::new();
    s.spec(&s.demo, "auth");
    let other = s.thread(&s.demo, "Billing", false);
    s.set_status(&s.demo, NativeSpecStatus::Paused);
    let first = s.board.task_new(&YOU, &other.project, "First", "Do it first.").unwrap();
    let free = s.given(&other, "Build", "w1", &[]);
    let needing = s.given(&other, "Needing", "w2", &[first.id]);
    let cancelled = s.given(&other, "Cancelled", "w2", &[]);
    s.board.task_cancel(&YOU, &other.project, cancelled.id, None).unwrap();
    assert_eq!([&free, &needing].map(|task| s.state(task)), [TaskState::Lined; 2]);

    s.set_status(&s.demo, NativeSpecStatus::Active);
    assert_eq!(
        [&free, &needing, &cancelled].map(|task| s.state(task)),
        [TaskState::Queued, TaskState::Lined, TaskState::Cancelled]
    );
}

#[test]
fn of_two_chiefs_that_change_a_spec_from_one_revision_the_second_reads_it_again() {
    let s = Shared::new();
    s.spec(&s.demo, "auth");
    let other = s.thread(&s.demo, "Billing", true);
    let read = s.read_spec(&s.demo, "auth").revision;
    assert_eq!(read, s.read_spec(&other, "auth").revision);

    assert_eq!(s.retitle(&s.demo, "Sign in", read).unwrap().revision, read + 1);
    let why = refusal(s.retitle(&other, "Log in", read));
    assert!(why.contains("it is at revision 2 now") && why.contains("cf4 spec get auth"), "{why}");
    let now = s.read_spec(&other, "auth");
    assert_eq!((now.title.as_str(), now.revision), ("Sign in", read + 1));
    assert_eq!(s.retitle(&other, "Log in", now.revision).unwrap().title, "Log in");
    assert_eq!(s.read_spec(&s.demo, "auth").title, "Log in");
}

#[test]
fn a_spec_read_before_its_status_acceptance_or_links_changed_may_still_be_updated() {
    let s = Shared::new();
    s.spec(&s.demo, "auth");
    let other = s.thread(&s.demo, "Billing", false);
    let read = s.read_spec(&s.demo, "auth").revision;

    let chief = s.who(&other, "chief");
    let entry = s.save(&chief, &other, "The tests are slow.").unwrap();
    s.given(&other, "Build", "w1", &[]);
    s.board.native_spec_link_memory(&chief, &other.project, "auth", entry).unwrap();
    s.board.native_spec_criterion_accept(&chief, &other.project, "auth", 1, true).unwrap();
    s.set_status(&other, NativeSpecStatus::Paused);

    let updated = s.retitle(&s.demo, "Log in", read).unwrap();
    assert_eq!((updated.title.as_str(), updated.status), ("Log in", NativeSpecStatus::Paused));
    assert!(updated.criteria[0].accepted);
    assert_eq!((updated.linked_memory.len(), updated.tasks_elsewhere), (1, 1));
}

#[test]
fn a_round_open_in_any_thread_keeps_every_counsel_from_writing_the_shared_memory() {
    let mut s = Shared::new();
    let other = s.thread(&s.demo, "Billing", false);
    let counsel = s.who(&other, "c1");
    let asks = || {
        let ask = ConsensusAsk { question: Some("Which store?".into()), ..Default::default() };
        s.board.consensus_ask(&s.who(&s.demo, "lead"), &s.demo.project, &ask).unwrap();
    };
    const PAUSED: &str = "Counsel memory writes are paused while a Consensus or Routine round is active";
    let mine = s.save(&counsel, &other, "Said before the round.").unwrap();

    asks();
    let elsewhere = format!(
        "{PAUSED} in \"Demo\" (close that round there, resuming the thread first if it is paused, or archive it)"
    );
    assert_eq!(refusal(s.save(&counsel, &other, "Now")), elsewhere);
    assert_eq!(refusal(s.board.memory_withdraw(&counsel, &other.project, mine)), elsewhere);
    // In the thread of the round the refusal names none.
    assert_eq!(refusal(s.save(&s.who(&s.demo, "c1"), &s.demo, "Now")), PAUSED);
    for thread in [&s.demo, &other] {
        s.save(&s.who(thread, "chief"), thread, "A Chief may.").unwrap();
    }
    // A project that shares nothing with it is not held.
    let apart = project_in(&s.board, "/work/demo", "Apart");
    s.save(&s.who(&apart, "c1"), &apart, "Now").unwrap();

    s.board.consensus_close(&s.who(&s.demo, "lead"), &s.demo.project, None, Some("SQLite.")).unwrap();
    s.save(&counsel, &other, "Once it is closed.").unwrap();
    // A round stays open while its thread is closed: it is not closed there before that thread is resumed.
    asks();
    s.demo.project = s.board.project_close(&YOU, &s.demo.project).unwrap();
    assert_eq!(
        refusal(s.save(&counsel, &other, "Now")),
        format!("{PAUSED} in closed thread \"Demo\" (resume it to close that round, or archive that thread)")
    );
    s.demo.project = s.board.project_archive(&YOU, &s.demo.project).unwrap();
    s.save(&counsel, &other, "Once it is archived.").unwrap();
}

#[test]
fn a_task_of_another_thread_is_not_there_to_link_or_to_search_by() {
    let s = Shared::new();
    s.spec(&s.demo, "auth");
    let other = s.thread(&s.demo, "Billing", false);
    let theirs = s.given(&s.demo, "Build", "w1", &[]);
    s.board.inbox(&s.who(&s.demo, "w1"), &s.demo.project).unwrap();
    s.save(&s.who(&s.demo, "w1"), &s.demo, "Found on the way.").unwrap();

    not_found(s.link(&other, &theirs));
    let chief = s.who(&other, "chief");
    s.board.native_spec_unlink_task(&chief, &other.project, "auth", theirs.id).unwrap();
    assert_eq!(s.read_spec(&s.demo, "auth").linked_tasks.len(), 1, "it stays linked");

    let by_task = MemorySearchQuery { task_id: Some(theirs.id), ..Default::default() };
    assert_eq!(s.found(&s.demo, &by_task).len(), 1);
    assert!(s.found(&other, &by_task).is_empty());
    assert_eq!(s.found(&other, &MemorySearchQuery::default()).len(), 1);

    // A new task is linked to the spec by its slug, whichever thread made it, and is that thread's alone.
    let opts = TaskNewOptions { specs: &["auth"], ..TaskNewOptions::default() };
    let own = s.board.task_new_with_options(&chief, &other.project, "Own", "Do it.", opts).unwrap();
    for (thread, task) in [(&s.demo, &theirs), (&other, &own)] {
        let shown = s.read_spec(thread, "auth");
        let linked: Vec<_> = shown.linked_tasks.iter().map(|linked| linked.id.clone()).collect();
        assert_eq!((linked, shown.tasks_elsewhere), (vec![task_label(task.id)], 1));
    }
}

#[test]
fn a_blind_task_learns_nothing_of_the_other_threads() {
    let s = Shared::new();
    s.spec(&s.demo, "auth");
    let other = s.thread(&s.demo, "Billing", false);
    let chief = s.who(&s.demo, "chief");
    let entry = s.save(&chief, &s.demo, "SECRET finding").unwrap();
    s.board.native_spec_link_memory(&chief, &s.demo.project, "auth", entry).unwrap();
    s.given(&s.demo, "Build", "w1", &[]);
    s.retitle(&s.demo, "auth", 1).unwrap();

    let opts = TaskNewOptions { specs: &["auth"], blind: true, ..TaskNewOptions::default() };
    let task =
        s.board.task_new_given_with_options(&YOU, &other.project, "Review", "Judge it.", "rev", None, opts).unwrap();
    let reviewer = s.who(&other, "rev");
    let told = s.board.inbox(&reviewer, &other.project).unwrap();
    assert!(!format!("{told:?}").contains("SECRET"));
    assert_eq!(s.board.task_spec_context(&other.project, task.id, text::Channel::Cli).unwrap(), None);

    // The same spec tells its own Chief all three.
    let whole = s.read_spec(&other, "auth");
    assert_eq!((whole.revision, whole.tasks_elsewhere, whole.linked_memory.len()), (2, 1, 1));
    let blind = s.board.native_spec_get(&reviewer, &other.project, "auth").unwrap();
    assert_eq!((blind.revision, blind.tasks_elsewhere, blind.linked_memory.len()), (0, 0, 0));
    assert!(blind.blind_projected && !format!("{blind:?}").contains("Demo"));
    let search = s.board.memory_search(&reviewer, &other.project, &MemorySearchQuery::default());
    assert!(matches!(search, Err(BoardError::NotAllowed(_))), "{search:?}");
}

/// What a task is told of the memory comes in order: what it needs, its own thread's, then the others',
/// each of these with the name of its thread, within the same limits as ever.
#[test]
fn a_task_is_told_what_it_needs_then_its_own_threads_memory_then_the_others() {
    let s = Shared::new();
    s.spec(&s.demo, "auth");
    s.spec(&s.demo, "bare");
    let long = "é".repeat(100);
    let other = s.thread(&s.demo, &long, false);
    // The oldest entry is the needed one, and the newest are the other thread's.
    let first = s.board.task_new_given(&YOU, &s.demo.project, "First", "Do it first.", "w1").unwrap();
    let worker = s.who(&s.demo, "w1");
    s.board.inbox(&worker, &s.demo.project).unwrap();
    let learned = MemoryContribution {
        kind: MemoryKind::Finding,
        topic: MemoryTopic::Test,
        summary: Some("Needed.".into()),
        basis: None,
        limitation: None,
        attempt: None,
        verdict: None,
        supersedes: None,
    };
    s.board.task_finish_with_memory(&worker, Some(first.id), "Done.", None, Some(&learned)).unwrap();
    s.board.accepted(first.id).unwrap();
    for thread in [&s.demo; 3].into_iter().chain([&other; 12]) {
        s.save(&s.who(thread, "chief"), thread, &"word ".repeat(100)).unwrap();
    }
    let in_order: Vec<String> = [1, 4, 3, 2].into_iter().chain((5..=16).rev()).map(memory_label).collect();
    let chief = s.who(&s.demo, "chief");
    for seq in 1..=16 {
        s.board.native_spec_link_memory(&chief, &s.demo.project, "auth", seq).unwrap();
    }

    let context = |specs: &[&str]| {
        let opts = TaskNewOptions { needs: &[first.id], specs, ..TaskNewOptions::default() };
        let task = s.board.task_new_with_options(&chief, &s.demo.project, "Next", "Go on.", opts).unwrap();
        s.board.task_spec_context(&s.demo.project, task.id, text::Channel::Cli).unwrap().unwrap()
    };
    for (specs, most) in [(&[][..], 1_536), (&["auth"][..], 2_560)] {
        let told = context(specs);
        assert!(told.len() <= most, "{specs:?}: {} bytes", told.len());
        let rows: Vec<&str> = told.lines().filter(|line| line.starts_with("    M-")).collect();
        assert!((5..16).contains(&rows.len()), "some of the others' are told, and not all: {told}");
        for (row, handle) in rows.iter().zip(&in_order) {
            assert!(row.starts_with(&format!("    {handle} [finding/test")), "{handle} comes next: {told}");
            assert!(row.len() <= 220, "{} bytes: {row}", row.len());
        }
        for (at, row) in rows.iter().enumerate() {
            // 24 bytes of its name: ten letters of two bytes each, and the three of the ellipsis.
            let named = row.contains(&format!("[finding/test · from {}…] word", "é".repeat(10)));
            assert_eq!(named, at >= 4, "{row}");
        }
        let left = format!("(+{} more ", 16 - rows.len());
        assert!(told.contains(&left), "{left}: {told}");
    }

    // Under a spec with no memory of its own, only what nothing else holds follows: here what it needs.
    let bare = context(&["bare"]);
    assert!(bare.contains("Dependency and project memory:\n    M-1 [finding/test] Needed."), "{bare}");
}

#[test]
fn a_chief_withdraws_what_members_of_another_thread_left_and_never_what_the_person_wrote() {
    let s = Shared::new();
    let other = s.thread(&s.demo, "Billing", false);
    let chief = s.who(&other, "chief");
    let left = s.save(&s.who(&s.demo, "chief"), &s.demo, "From a Chief that is gone.").unwrap();
    let yours = s.save(&YOU, &s.demo, "From the person.").unwrap();
    s.board.project_remove(&YOU, &s.demo.project).unwrap();
    assert_eq!(s.board.ledger().memory_get_by_seq(other.project.id, left).unwrap().unwrap().author_id, None);

    s.board.memory_withdraw(&chief, &other.project, left).unwrap();
    let why = refusal(s.board.memory_withdraw(&chief, &other.project, yours));
    assert_eq!(why, "cannot withdraw the specified memory record");
    let from_demo = [("From the person.".to_owned(), Some("Demo".to_owned()))];
    assert_eq!(s.found(&other, &MemorySearchQuery::default()), from_demo);
}
