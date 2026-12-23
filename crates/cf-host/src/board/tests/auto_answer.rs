//! A prompt a member's harness asks in its own terminal: answered once by the host where its
//! adapter knows the answer, the person told once where it does not or where the answer did not
//! clear it; and a harness of any kind that waits on a permission or a question, told once
//! (`ARCH-13`). Real terminals; a stand-in adapter whose log says what is open.

#![cfg(unix)]

use std::io::Write as _;
use std::sync::atomic::Ordering;

use cf_harness::{AutoAnswerPrompt, PromptSignal};

use super::super::auto_answer::AutoAnswerTiming;
use super::*;

/// A harness whose log's last line says what prompt is open: `none`, `pending <id>`, or
/// `unrecognized <id> [<reason>]`. What the host does with it is the same for every harness.
struct MockPromptHarness;

impl Harness for MockPromptHarness {
    fn id(&self) -> &'static str {
        "prompty"
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        MockHarness("prompty").launch(member)
    }

    fn session_log(&self, launch_dir: &Path) -> Option<PathBuf> {
        Some(launch_dir.join("prompts.log"))
    }

    fn pending_auto_answer(&self, log_tail: &str) -> Option<PromptSignal> {
        let last = log_tail.lines().rev().find(|line| !line.trim().is_empty())?;
        let (kind, rest) = last.split_once(' ')?;
        let (id, words) = rest.split_once(' ').unwrap_or((rest, ""));
        match kind {
            "pending" => Some(PromptSignal::Pending(AutoAnswerPrompt {
                id: id.to_owned(),
                reply: b"\r",
                summary: format!("Add the folder for {id}?"),
            })),
            "unrecognized" => Some(PromptSignal::Unrecognized {
                id: id.to_owned(),
                summary: format!("Asked to add folder ({id})"),
                reason: if words.is_empty() { "its options changed".to_owned() } else { words.to_owned() },
            }),
            _ => None,
        }
    }

    fn supports_auto_answer(&self) -> bool {
        true
    }
}

/// Fast enough for a test, slow enough that a loaded machine does not outrun its steps.
const FAST: AutoAnswerTiming = AutoAnswerTiming {
    poll: Duration::from_millis(15),
    debounce: Duration::from_millis(200),
    defer_limit: Duration::from_millis(1200),
    verify: Duration::from_millis(250),
    unrecognized_debounce: Duration::from_millis(600),
    blocked_stands: Duration::from_millis(40),
};

fn runtime(tmp: &Path) -> Arc<BoardRuntime> {
    make_runtime_with(
        tmp,
        Arc::new(ManualClock::at(NOW)),
        vec![Arc::new(MockPromptHarness), Arc::new(MockHarness("mock")), Arc::new(cf_harness::Claude)],
    )
}

fn append(log: &Path, line: &str) {
    let mut file = std::fs::OpenOptions::new().create(true).append(true).open(log).unwrap();
    writeln!(file, "{line}").unwrap();
}

/// The board's notes to the person whose body says `words`.
fn notes_saying(rt: &BoardRuntime, p: &cf_ledger::Project, words: &str) -> Vec<String> {
    rt.board
        .ledger()
        .unread_for_person(p.id)
        .unwrap()
        .into_iter()
        .filter(|message| message.from == cf_ledger::Party::Board && message.body.contains(words))
        .map(|message| message.body)
        .collect()
}

/// A real terminal that keeps every byte typed into it, as typed (raw: Enter stays `\r`), in
/// the file returned; it is ready to read when this returns.
fn recording_pane(rt: &BoardRuntime, dir: &Path) -> (String, Arc<PaneHandle>, PathBuf) {
    let (out, ready) = (dir.join("typed.bin"), dir.join("ready"));
    let script = format!("/bin/stty raw -echo; : > '{}'; exec /bin/cat > '{}'", ready.display(), out.display());
    let mut cfg = PaneConfig::new("/bin/sh", dir.to_string_lossy().into_owned());
    cfg.args = vec!["-c".to_owned(), script];
    cfg.inherit = Some(Vec::new());
    let pane_id = rt.panes.spawn(cfg).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !(ready.exists() && out.exists()) {
        assert!(Instant::now() < deadline, "the recording terminal did not start");
        std::thread::sleep(Duration::from_millis(10));
    }
    let pane = rt.panes.get(&pane_id).unwrap();
    (pane_id, pane, out)
}

/// A real terminal that runs on and reads nothing: its status is what the test injects.
pub(super) fn quiet_pane(rt: &BoardRuntime, dir: &Path) -> (String, Arc<PaneHandle>) {
    let mut cfg = PaneConfig::new("/bin/sh", dir.to_string_lossy().into_owned());
    cfg.args = vec!["-c".to_owned(), "exec /bin/sleep 60".to_owned()];
    cfg.inherit = Some(Vec::new());
    let pane_id = rt.panes.spawn(cfg).unwrap();
    let pane = rt.panes.get(&pane_id).unwrap();
    (pane_id, pane)
}

/// One worker on `harness` with a task, in a terminal that runs `pane_id`.
fn worker_in(
    rt: &BoardRuntime,
    p: &cf_ledger::Project,
    name: &str,
    harness: &str,
    pane_id: &str,
    launch_dir: &Path,
) -> (PaneKey, Arc<std::sync::atomic::AtomicBool>) {
    let member = member_on(rt, p, name, MemberRole::Worker, harness, None);
    let key = routed_task_on(rt, p, &member);
    let mut live =
        dummy_live_pane(pane_id, &format!("rg-{name}"), Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0));
    live.started_on.0 = harness.to_owned();
    live.launch_dir = launch_dir.to_path_buf();
    let suppress = Arc::clone(&live.auto_answer_suppress);
    rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
    (key, suppress)
}

/// A worker on the stand-in harness, its recording terminal, and its watcher running.
struct Watched {
    rt: Arc<BoardRuntime>,
    p: cf_ledger::Project,
    key: PaneKey,
    pane: Arc<PaneHandle>,
    log: PathBuf,
    typed: PathBuf,
    suppress: Arc<std::sync::atomic::AtomicBool>,
    watcher: tokio::task::JoinHandle<()>,
}

impl Watched {
    fn start(tmp: &Path) -> Self {
        Self::start_with(tmp, &[])
    }

    /// As [`Watched::start`], with `before` in its harness's log as its pane starts: not read.
    fn start_with(tmp: &Path, before: &[&str]) -> Self {
        let rt = runtime(tmp);
        let p = project_with_chief(&rt, tmp, "p");
        let launch_dir = tmp.join("launch-w1");
        std::fs::create_dir_all(&launch_dir).unwrap();
        let harness: Arc<dyn Harness> = Arc::new(MockPromptHarness);
        let log = harness.session_log(&launch_dir).unwrap();
        for line in before {
            append(&log, line);
        }
        let start_offset = std::fs::metadata(&log).map(|meta| meta.len()).unwrap_or(0);
        let (pane_id, pane, typed) = recording_pane(&rt, &launch_dir);
        let (key, suppress) = worker_in(&rt, &p, "w1", "prompty", &pane_id, &launch_dir);
        let watcher = tokio::spawn(Arc::clone(&rt).watch_auto_answer(
            key,
            Arc::clone(&pane),
            harness,
            log.clone(),
            start_offset,
            Arc::clone(&suppress),
            FAST,
        ));
        Self { rt, p, key, pane, log, typed, suppress, watcher }
    }

    fn typed(&self) -> Vec<u8> {
        std::fs::read(&self.typed).unwrap()
    }

    /// Clears the open prompt in the log as soon as the terminal has been typed its answer.
    fn clear_once_answered(&self) -> tokio::task::JoinHandle<bool> {
        let (typed, log) = (self.typed.clone(), self.log.clone());
        tokio::spawn(async move {
            for _ in 0..1000 {
                if std::fs::read(&typed).unwrap_or_default() == b"\r" {
                    append(&log, "none");
                    return true;
                }
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            false
        })
    }

    /// Waits until the watcher has a prompt in hand: the moment it stands begins then.
    async fn in_hand(&self) {
        for _ in 0..2000 {
            if self.suppress.load(Ordering::Acquire) {
                return;
            }
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        panic!("the watcher never took the prompt in hand");
    }

    /// Ends the terminal: the watcher ends at once, and lets go of what it held back.
    async fn end(self) {
        self.rt.panes.kill_all();
        tokio::time::timeout(Duration::from_secs(5), self.watcher).await.unwrap().unwrap();
        assert!(!self.suppress.load(Ordering::Acquire));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_known_prompt_is_answered_once_with_enter_and_nobody_is_told_when_it_clears() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    let cleared = w.clear_once_answered();
    append(&w.log, "pending prompt_1");
    assert!(tokio::time::timeout(Duration::from_secs(10), cleared).await.unwrap().unwrap());
    tokio::time::sleep(FAST.debounce + FAST.verify + 10 * FAST.poll).await;
    assert_eq!(w.typed(), b"\r");
    assert!(notes_saying(&w.rt, &w.p, "prompt").is_empty());
    assert!(!w.suppress.load(Ordering::Acquire), "nothing is held back once it cleared");
    w.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_known_prompt_answered_in_the_terminal_before_it_stood_is_left_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    append(&w.log, "pending prompt_1");
    // Taken in hand: answered in the terminal at once, well within its moment.
    w.in_hand().await;
    append(&w.log, "none");
    tokio::time::sleep(FAST.debounce + FAST.verify + 10 * FAST.poll).await;
    assert!(w.typed().is_empty(), "{:?}", w.typed());
    assert!(notes_saying(&w.rt, &w.p, "prompt").is_empty());
    w.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_known_prompt_still_open_after_its_answer_is_never_answered_again_and_told_once() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    append(&w.log, "pending prompt_1");
    tokio::time::sleep(FAST.debounce + FAST.verify + 20 * FAST.poll).await;
    // The log changes, and says the same prompt is open: nothing more.
    append(&w.log, "pending prompt_1");
    tokio::time::sleep(FAST.verify + 10 * FAST.poll).await;
    assert_eq!(w.typed(), b"\r");
    let told = notes_saying(&w.rt, &w.p, "still waiting on a prompt the board answered");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("Worker w1 on T-1 ") && told[0].contains("Add the folder for prompt_1?"), "{told:?}");
    assert!(told[0].contains("cf4 screen w1 T-1"), "{told:?}");
    assert!(w.suppress.load(Ordering::Acquire), "the prompt it told of is held back while it stands");
    w.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_prompt_in_an_unknown_shape_is_not_answered_and_told_once_as_it_was_said() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    append(&w.log, "unrecognized call_1 its options changed; password: hunter2-secret");
    // Not before it has stood its own while.
    tokio::time::sleep(FAST.debounce + 5 * FAST.poll).await;
    assert!(notes_saying(&w.rt, &w.p, "a prompt the board did not answer").is_empty());
    tokio::time::sleep(FAST.unrecognized_debounce + 20 * FAST.poll).await;
    append(&w.log, "unrecognized call_1 its options changed; password: hunter2-secret");
    tokio::time::sleep(FAST.unrecognized_debounce + 10 * FAST.poll).await;
    assert!(w.typed().is_empty(), "{:?}", w.typed());
    let told = notes_saying(&w.rt, &w.p, "a prompt the board did not answer");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].contains("Asked to add folder (call_1). its options changed; password: hunter2-secret"),
        "{told:?}"
    );
    assert!(!told[0].contains("[masked]"), "{told:?}");
    assert!(w.suppress.load(Ordering::Acquire));
    // Once it is over, nothing is held back.
    append(&w.log, "none");
    tokio::time::sleep(10 * FAST.poll).await;
    assert!(!w.suppress.load(Ordering::Acquire));
    w.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_whose_known_prompt_follows_it_is_answered_and_not_told_of() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    let cleared = w.clear_once_answered();
    append(&w.log, "unrecognized call_1");
    w.in_hand().await;
    append(&w.log, "pending prompt_1");
    assert!(tokio::time::timeout(Duration::from_secs(10), cleared).await.unwrap().unwrap());
    tokio::time::sleep(FAST.debounce + FAST.verify + 10 * FAST.poll).await;
    assert_eq!(w.typed(), b"\r");
    assert!(notes_saying(&w.rt, &w.p, "prompt").is_empty());
    w.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_answer_waits_for_the_persons_draft_and_goes_in_once_it_is_gone() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    // The person left half a line in the prompt.
    {
        let mut slots = w.rt.slots();
        let live = slots.get_mut(&w.key).and_then(|slot| slot.live.as_mut()).unwrap();
        live.telling.keys(w.rt.uptime_ms().as_u64(), b"half a thought");
    }
    let cleared = w.clear_once_answered();
    append(&w.log, "pending prompt_1");
    tokio::time::sleep(FAST.debounce + FAST.verify + 20 * FAST.poll).await;
    assert!(w.typed().is_empty(), "typed over the person's draft: {:?}", w.typed());
    assert!(w.suppress.load(Ordering::Acquire), "still in hand while it waits");
    assert!(notes_saying(&w.rt, &w.p, "prompt").is_empty());
    // The draft is gone (and the person away): answered once.
    {
        let mut slots = w.rt.slots();
        let live = slots.get_mut(&w.key).and_then(|slot| slot.live.as_mut()).unwrap();
        live.telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    }
    assert!(tokio::time::timeout(Duration::from_secs(10), cleared).await.unwrap().unwrap());
    tokio::time::sleep(FAST.verify + 10 * FAST.poll).await;
    assert_eq!(w.typed(), b"\r");
    assert!(notes_saying(&w.rt, &w.p, "prompt").is_empty());
    w.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_the_log_held_before_its_pane_started_is_not_read() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start_with(tmp.path(), &["pending old_1", "unrecognized call_0"]);
    tokio::time::sleep(FAST.unrecognized_debounce + FAST.verify + 20 * FAST.poll).await;
    assert!(w.typed().is_empty(), "{:?}", w.typed());
    assert!(!w.suppress.load(Ordering::Acquire));
    assert!(notes_saying(&w.rt, &w.p, "prompt").is_empty());
    // What is written after it is.
    let cleared = w.clear_once_answered();
    append(&w.log, "pending new_1");
    assert!(tokio::time::timeout(Duration::from_secs(10), cleared).await.unwrap().unwrap());
    tokio::time::sleep(FAST.verify + 10 * FAST.poll).await;
    assert_eq!(w.typed(), b"\r");
    w.end().await;
}

/// A harness at its prompt asks nothing: its log is not looked at until it reports otherwise.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_harness_at_its_prompt_is_not_looked_at_until_it_works_again() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    assert!(w.pane.inject_fallback_status(reporting(ProgramState::Idle)));
    tokio::time::sleep(5 * FAST.poll).await;
    append(&w.log, "pending prompt_1");
    tokio::time::sleep(FAST.debounce + FAST.verify + 20 * FAST.poll).await;
    assert!(w.typed().is_empty(), "{:?}", w.typed());
    assert!(!w.suppress.load(Ordering::Acquire));
    // It works again: the prompt is read, and answered once.
    let cleared = w.clear_once_answered();
    assert!(w.pane.inject_fallback_status(reporting(ProgramState::Working)));
    assert!(tokio::time::timeout(Duration::from_secs(10), cleared).await.unwrap().unwrap());
    tokio::time::sleep(FAST.verify + 10 * FAST.poll).await;
    assert_eq!(w.typed(), b"\r");
    assert!(notes_saying(&w.rt, &w.p, "prompt").is_empty());
    w.end().await;
}

fn blocked(kind: impl Into<Option<cf_proto::BlockedKind>>, msg: &str) -> cf_proto::Osc7501Record {
    cf_proto::Osc7501Record {
        state: ProgramState::Blocked,
        kind: kind.into(),
        app: None,
        id: None,
        progress: None,
        msg: Some(msg.to_owned()),
        blocked_seq: None,
    }
}

fn reporting(state: ProgramState) -> cf_proto::Osc7501Record {
    cf_proto::Osc7501Record { state, kind: None, app: None, id: None, progress: None, msg: None, blocked_seq: None }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn any_harness_that_waits_on_a_permission_or_a_question_is_told_of_once_while_it_stands() {
    const STANDS: Duration = Duration::from_millis(40);
    const PAST: Duration = Duration::from_millis(300);
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let (pane_id, pane) = quiet_pane(&rt, tmp.path());
    let (key, suppress) = worker_in(&rt, &p, "w1", "mock", &pane_id, tmp.path());
    let waits = |words: &str| notes_saying(&rt, &p, words).len();
    let block = |record: &cf_proto::Osc7501Record| {
        assert!(pane.inject_fallback_status(record.clone()));
        rt.blocked_notice_after(key, &pane_id, &pane, record, STANDS);
    };
    let unblock = |state: ProgramState| {
        assert!(pane.inject_fallback_status(reporting(state)));
        rt.clear_blocked_notice(key, &pane_id);
    };

    // A permission: told once, not again while it stands.
    let asks = blocked(cf_proto::BlockedKind::Permission, "Run make test?");
    block(&asks);
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("waiting for permission approval"), 1);
    let told = notes_saying(&rt, &p, "waiting for permission approval");
    assert!(told[0].contains("Worker w1 on T-1") && told[0].contains("Run make test?"), "{told:?}");
    block(&asks);
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("waiting for permission approval"), 1);

    // Over, then the same again: told again.
    unblock(ProgramState::Working);
    block(&asks);
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("waiting for permission approval"), 2);

    // A question, after an idle.
    unblock(ProgramState::Idle);
    block(&blocked(cf_proto::BlockedKind::Question, "Which port?"));
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("waiting for an answer to a prompt"), 1);

    // A wait timed for a block that is over tells of none after it, before that one's own time.
    unblock(ProgramState::Working);
    let again = blocked(cf_proto::BlockedKind::Question, "Again?");
    block(&again);
    unblock(ProgramState::Working);
    assert!(pane.inject_fallback_status(again.clone()));
    rt.blocked_notice_after(key, &pane_id, &pane, &again, Duration::from_millis(900));
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("Again?"), 0, "an earlier block's wait told of a later one");
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(waits("Again?"), 1);

    // Held back while the auto-answer watcher has a prompt in hand: when it is armed, and when
    // it falls due.
    unblock(ProgramState::Working);
    suppress.store(true, Ordering::Release);
    block(&blocked(cf_proto::BlockedKind::Permission, "Add the folder?"));
    unblock(ProgramState::Working);
    suppress.store(false, Ordering::Release);
    let held = blocked(cf_proto::BlockedKind::Permission, "Add the folder again?");
    block(&held);
    suppress.store(true, Ordering::Release);
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("Add the folder"), 0);
    suppress.store(false, Ordering::Release);

    // A block whose kind its harness does not say: told once, with one wait timed for it however
    // often it is reported; what the harness said is told as it was said. One to be signed in is not this.
    unblock(ProgramState::Working);
    let other = blocked(None, "Continue with password: hunter2-secret? [y/n]");
    block(&other);
    let seq = || rt.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|live| live.blocked_seq).unwrap();
    let armed = seq();
    block(&other);
    block(&other);
    assert_eq!(seq(), armed, "the same block reported again timed another wait");
    tokio::time::sleep(PAST).await;
    let told = notes_saying(&rt, &p, "waiting for input");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("Continue with password: hunter2-secret? [y/n]"), "{told:?}");
    block(&other);
    tokio::time::sleep(PAST).await;
    assert_eq!(seq(), armed);
    assert_eq!(waits("waiting for input"), 1);
    unblock(ProgramState::Working);
    block(&blocked(cf_proto::BlockedKind::Auth, "Sign in"));
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("Sign in"), 0);

    // Claude Code's folder trust is told of by its own note alone: before it is sent, and after.
    let claude_dir = tmp.path().join("claude");
    std::fs::create_dir_all(&claude_dir).unwrap();
    let (claude_pane_id, claude_pane) = quiet_pane(&rt, &claude_dir);
    let (claude_key, _) = worker_in(&rt, &p, "w2", "claude", &claude_pane_id, &claude_dir);
    let trust = blocked(cf_proto::BlockedKind::Permission, "Do you trust the files in this folder?");
    assert!(claude_pane.inject_fallback_status(trust.clone()));
    rt.blocked_notice_after(claude_key, &claude_pane_id, &claude_pane, &trust, STANDS);
    tokio::time::sleep(PAST).await;
    assert!(rt.notify_folder_trust_once(claude_key, &claude_pane_id));
    rt.blocked_notice_after(claude_key, &claude_pane_id, &claude_pane, &trust, STANDS);
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("one-time folder trust"), 1);
    assert!(notes_saying(&rt, &p, "Worker w2").iter().all(|body| body.contains("one-time folder trust")));
    assert_eq!(waits("Worker w2"), 1);

    rt.panes.kill_all();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_held_draft_defers_for_a_bounded_time_then_notifies_once_without_typing() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    // The person left an unsent draft in the terminal and walked away.
    {
        let mut slots = w.rt.slots();
        let live = slots.get_mut(&w.key).and_then(|slot| slot.live.as_mut()).unwrap();
        live.telling.keys(w.rt.uptime_ms().as_u64(), b"half a thought");
    }
    append(&w.log, "pending prompt_1");
    // Once past debounce + defer_limit, the person is notified once and nothing is typed over their draft.
    tokio::time::sleep(FAST.debounce + FAST.defer_limit + 25 * FAST.poll).await;
    assert!(w.typed().is_empty(), "must never type over the person's draft: {:?}", w.typed());
    let told = notes_saying(&w.rt, &w.p, "because input is held in its terminal");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].starts_with("Worker w1 on T-1 ") && told[0].contains("Add the folder for prompt_1?"), "{told:?}");
    assert!(told[0].contains("cf4 screen w1 T-1"), "{told:?}");

    // Repeated log activity for the same prompt never duplicates the notice or types after handoff.
    append(&w.log, "pending prompt_1");
    {
        let mut slots = w.rt.slots();
        let live = slots.get_mut(&w.key).and_then(|slot| slot.live.as_mut()).unwrap();
        live.telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    }
    tokio::time::sleep(FAST.debounce + FAST.verify + 15 * FAST.poll).await;
    assert!(w.typed().is_empty(), "must not surprise-type after handing off to person: {:?}", w.typed());
    assert_eq!(notes_saying(&w.rt, &w.p, "because input is held in its terminal").len(), 1);

    // Once resolved in the terminal, suppression clears cleanly.
    append(&w.log, "none");
    tokio::time::sleep(10 * FAST.poll).await;
    assert!(!w.suppress.load(Ordering::Acquire));
    w.end().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn clearing_auto_answer_suppression_rearms_a_standing_root_blocked_notice() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    append(&w.log, "pending prompt_1");
    w.in_hand().await;

    // A root permission block stands while auto-answer is suppressing; harness does not re-emit it later.
    let standing = blocked(cf_proto::BlockedKind::Permission, "Approve shell command?");
    assert!(w.pane.inject_fallback_status(standing.clone()));
    w.rt.blocked_notice_after(w.key, w.pane.pane_id(), &w.pane, &standing, FAST.blocked_stands);
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(notes_saying(&w.rt, &w.p, "Approve shell command?").is_empty());

    // Log prompt clears -> suppression drops true->false -> standing root block is re-armed automatically.
    append(&w.log, "none");
    tokio::time::sleep(FAST.blocked_stands + 20 * FAST.poll).await;
    assert!(!w.suppress.load(Ordering::Acquire));
    let told = notes_saying(&w.rt, &w.p, "Approve shell command?");
    assert_eq!(told.len(), 1, "{told:?}");
    w.end().await;
}

fn child_blocked(id: &str, kind: impl Into<Option<cf_proto::BlockedKind>>, msg: &str) -> cf_proto::Osc7501Record {
    cf_proto::Osc7501Record {
        state: ProgramState::Blocked,
        kind: kind.into(),
        app: None,
        id: Some(id.to_owned()),
        progress: None,
        msg: Some(msg.to_owned()),
        blocked_seq: None,
    }
}

fn child_working(id: &str) -> cf_proto::Osc7501Record {
    cf_proto::Osc7501Record {
        state: ProgramState::Working,
        kind: None,
        app: None,
        id: Some(id.to_owned()),
        progress: None,
        msg: None,
        blocked_seq: None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_only_osc_blocked_waits_surface_deduped_and_reconcile_without_stale_alerts() {
    const STANDS: Duration = Duration::from_millis(40);
    const PAST: Duration = Duration::from_millis(240);
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let (pane_id, pane) = quiet_pane(&rt, tmp.path());
    let (key, _) = worker_in(&rt, &p, "w1", "mock", &pane_id, tmp.path());
    let waits = |words: &str| notes_saying(&rt, &p, words).len();

    let sync_children = |stands: Duration| {
        let snap = pane.snapshot();
        rt.child_blocked_notices_after(key, &pane_id, &pane, snap.root_status.as_ref(), &snap.sub_statuses, stands);
    };

    // Pure child-only wait when root is Working -> single notice with child attribution.
    assert!(pane.inject_fallback_status(reporting(ProgramState::Working)));
    let sub_a = child_blocked("sub-a", cf_proto::BlockedKind::Permission, "Run cargo test?");
    assert!(pane.inject_fallback_status(sub_a.clone()));
    sync_children(STANDS);
    tokio::time::sleep(PAST).await;
    let told = notes_saying(&rt, &p, "sub-agent (sub-a)");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(
        told[0].contains(
            "Worker w1 on T-1 has a sub-agent (sub-a) waiting for permission approval in its terminal: Run cargo test?"
        ),
        "{told:?}"
    );
    assert!(told[0].contains("cf4 screen w1 T-1"), "{told:?}");

    // Same child wait reported again (e.g. progress change) -> deduplicated, no second notice.
    let mut sub_a_prog = sub_a.clone();
    sub_a_prog.progress = Some(50);
    assert!(pane.inject_fallback_status(sub_a_prog));
    sync_children(STANDS);
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("sub-agent (sub-a)"), 1);

    // Child clears -> tracked map reconciled cleanly -> re-blocking later fires anew without stale timer firing early.
    assert!(pane.inject_fallback_status(child_working("sub-a")));
    sync_children(STANDS);
    assert!(rt.slots()[&key].live.as_ref().unwrap().child_blocked.is_empty());

    assert!(pane.inject_fallback_status(sub_a.clone()));
    sync_children(STANDS);
    // Clear immediately before STANDS, then re-block with a much longer timer: old timer must NOT fire early.
    assert!(pane.inject_fallback_status(child_working("sub-a")));
    sync_children(STANDS);
    assert!(pane.inject_fallback_status(sub_a.clone()));
    sync_children(Duration::from_millis(800));
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("sub-agent (sub-a)"), 1, "earlier cleared child wait must not fire stale alert");
    tokio::time::sleep(Duration::from_millis(750)).await;
    assert_eq!(waits("sub-agent (sub-a)"), 2);

    // Child Auth block is ignored; child Question block with root=None still surfaces.
    assert!(pane.inject_fallback_status(child_working("sub-a")));
    assert!(pane.inject_fallback_status(child_blocked("sub-auth", cf_proto::BlockedKind::Auth, "Sign in")));
    sync_children(STANDS);
    tokio::time::sleep(PAST).await;
    assert_eq!(waits("sub-auth"), 0);

    let (pane2_id, pane2) = quiet_pane(&rt, tmp.path());
    let (key2, _) = worker_in(&rt, &p, "w2", "mock", &pane2_id, tmp.path());
    assert!(pane2.inject_fallback_status(child_blocked("sub-q", cf_proto::BlockedKind::Question, "Which branch?")));
    let snap2 = pane2.snapshot();
    assert!(snap2.root_status.is_none());
    rt.child_blocked_notices_after(key2, &pane2_id, &pane2, None, &snap2.sub_statuses, STANDS);
    tokio::time::sleep(PAST).await;
    let told_q = notes_saying(&rt, &p, "sub-agent (sub-q)");
    assert_eq!(told_q.len(), 1, "{told_q:?}");
    assert!(
        told_q[0].contains("waiting for an answer to a prompt") && told_q[0].contains("Which branch?"),
        "{told_q:?}"
    );

    // Pane exit before STANDS cancels pending child wait with zero stale alerts.
    let mut exit_cfg = PaneConfig::new("/bin/sh", tmp.path().to_string_lossy().into_owned());
    exit_cfg.args = vec!["-c".to_owned(), "exec /bin/sleep 0.15".to_owned()];
    exit_cfg.inherit = Some(Vec::new());
    let pane3_id = rt.panes.spawn(exit_cfg).unwrap();
    let pane3 = rt.panes.get(&pane3_id).unwrap();
    let (key3, _) = worker_in(&rt, &p, "w3", "mock", &pane3_id, tmp.path());
    assert!(pane3.inject_fallback_status(child_blocked("sub-exit", cf_proto::BlockedKind::Permission, "Exit race?")));
    let snap3 = pane3.snapshot();
    let armed_at = Instant::now();
    let exit_stands = Duration::from_millis(1200);
    rt.child_blocked_notices_after(key3, &pane3_id, &pane3, None, &snap3.sub_statuses, exit_stands);
    let exited_by = Instant::now() + Duration::from_secs(5);
    while pane3.snapshot().alive {
        assert!(Instant::now() < exited_by, "short-lived pane3 never exited");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(armed_at.elapsed() < exit_stands, "pane3 exited after exit_stands ({:?})", armed_at.elapsed());
    tokio::time::sleep(exit_stands.saturating_sub(armed_at.elapsed()) + Duration::from_millis(150)).await;
    assert_eq!(waits("Exit race?"), 0);

    rt.panes.kill_all();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn simultaneous_root_and_child_waits_dedupe_mirrors_and_surface_distinct_prompts() {
    const STANDS: Duration = Duration::from_millis(40);
    const PAST: Duration = Duration::from_millis(240);
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let (pane_id, pane) = quiet_pane(&rt, tmp.path());
    let (key, _) = worker_in(&rt, &p, "w1", "mock", &pane_id, tmp.path());
    let sync = || {
        let snap = pane.snapshot();
        if let Some(root) = snap.root_status.as_ref() {
            rt.blocked_notice_after(key, &pane_id, &pane, root, STANDS);
        } else {
            rt.clear_blocked_notice(key, &pane_id);
        }
        rt.child_blocked_notices_after(key, &pane_id, &pane, snap.root_status.as_ref(), &snap.sub_statuses, STANDS);
    };

    // Mirrored identical (kind, msg) on root + child -> only the single root notice fires (no duplicate).
    assert!(pane.inject_fallback_status(blocked(cf_proto::BlockedKind::Permission, "Approve bash?")));
    assert!(pane.inject_fallback_status(child_blocked("sub-m", cf_proto::BlockedKind::Permission, "Approve bash?")));
    sync();
    tokio::time::sleep(PAST).await;
    assert_eq!(notes_saying(&rt, &p, "Approve bash?").len(), 1);
    assert_eq!(notes_saying(&rt, &p, "sub-agent (sub-m)").len(), 0);

    // Root clears while child remains blocked -> child notice now surfaces cleanly.
    assert!(pane.inject_fallback_status(reporting(ProgramState::Working)));
    sync();
    tokio::time::sleep(PAST).await;
    assert_eq!(notes_saying(&rt, &p, "sub-agent (sub-m)").len(), 1);

    // Distinct simultaneous root + child prompts -> both surface once without duplicating.
    assert!(pane.inject_fallback_status(child_working("sub-m")));
    assert!(pane.inject_fallback_status(blocked(cf_proto::BlockedKind::Question, "Which environment?")));
    assert!(pane.inject_fallback_status(child_blocked(
        "sub-d",
        cf_proto::BlockedKind::Permission,
        "Run deploy check?"
    )));
    sync();
    tokio::time::sleep(PAST).await;
    assert_eq!(notes_saying(&rt, &p, "Which environment?").len(), 1);
    assert_eq!(notes_saying(&rt, &p, "sub-agent (sub-d)").len(), 1);

    // Passive root block ("Approve plan" on agy under always-proceed) must never suppress a real child wait.
    let (pane2_id, pane2) = quiet_pane(&rt, tmp.path());
    let (key2, _) = worker_in(&rt, &p, "w2", "mock", &pane2_id, tmp.path());
    rt.slots().get_mut(&key2).and_then(|s| s.live.as_mut()).unwrap().passive_permission_block = Some("Approve plan");
    assert!(pane2.inject_fallback_status(blocked(cf_proto::BlockedKind::Permission, "Approve plan")));
    assert!(pane2.inject_fallback_status(child_blocked("sub-p", cf_proto::BlockedKind::Permission, "Approve plan")));
    let snap2 = pane2.snapshot();
    let root_taken = rt.taken(key2, &pane2_id, snap2.root_status);
    rt.child_blocked_notices_after(key2, &pane2_id, &pane2, root_taken.as_ref(), &snap2.sub_statuses, STANDS);
    tokio::time::sleep(PAST).await;
    assert_eq!(notes_saying(&rt, &p, "sub-agent (sub-p)").len(), 1);

    rt.panes.kill_all();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn live_pty_osc7501_child_block_and_clear_reconciles_end_to_end() {
    const STANDS: Duration = Duration::from_millis(40);
    const PAST: Duration = Duration::from_millis(240);
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");

    // Real PTY emitting raw OSC 7501 sequences: root=working, child=blocked(permission), then clear child.
    let msg_b64 = "QXBwcm92ZSBCYXNoOiBybSAtcmYgLg=="; // "Approve Bash: rm -rf ."
    let script = format!(
        "printf '\\033]7501;state=working:app=muse\\007\\033]7501;state=blocked:kind=permission:app=muse:id=agent-1:msg={msg_b64}\\007'; \
         sleep 0.5; \
         printf '\\033]7501;state=clear:id=agent-1\\007'; \
         exec /bin/sleep 30"
    );
    let mut cfg = PaneConfig::new("/bin/sh", tmp.path().to_string_lossy().into_owned());
    cfg.args = vec!["-c".to_owned(), script];
    cfg.inherit = Some(Vec::new());
    let pane_id = rt.panes.spawn(cfg).unwrap();
    let pane = rt.panes.get(&pane_id).unwrap();
    let (key, _) = worker_in(&rt, &p, "w1", "mock", &pane_id, tmp.path());

    // Wait for real PTY OSC 7501 scanner to populate sub_statuses.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snap = pane.snapshot();
        if snap.sub_statuses.iter().any(|s| s.id.as_deref() == Some("agent-1") && s.state == ProgramState::Blocked) {
            rt.child_blocked_notices_after(key, &pane_id, &pane, snap.root_status.as_ref(), &snap.sub_statuses, STANDS);
            break;
        }
        assert!(Instant::now() < deadline, "PTY never parsed child OSC 7501 blocked status");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    tokio::time::sleep(PAST).await;
    let told = notes_saying(&rt, &p, "sub-agent (agent-1)");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("Approve Bash: rm -rf ."), "{told:?}");

    // Wait for `state=clear:id=agent-1` to arrive from the real PTY and reconcile through `heard -> notice_status`.
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let snap = pane.snapshot();
        if snap.sub_statuses.is_empty() {
            rt.heard(key, &pane_id, &pane, snap.root_status, &snap.sub_statuses).await;
            break;
        }
        assert!(Instant::now() < deadline, "PTY never cleared child OSC 7501 status");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(rt.slots()[&key].live.as_ref().unwrap().child_blocked.is_empty());

    rt.panes.kill_all();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn muse_log_fallback_surfaces_blocked_approval_and_clears_without_stale_alerts() {
    const STANDS: Duration = Duration::from_millis(40);
    const PAST: Duration = Duration::from_millis(240);
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let (pane_id, pane) = quiet_pane(&rt, tmp.path());
    let (key, _) = worker_in(&rt, &p, "w1", "mock", &pane_id, tmp.path());

    let log_path = tmp.path().join("session.jsonl");
    let mut tailer = super::super::watchers::RecordTailer::new(0);
    let muse = cf_harness::muse::record::log_status as cf_harness::StatusInRecord;

    let pump_log = |tailer: &mut super::super::watchers::RecordTailer| {
        for status in tailer.poll(&log_path, muse) {
            let rec = cf_proto::Osc7501Record {
                state: status.state,
                kind: status.kind,
                app: Some("muse".to_owned()),
                id: None,
                progress: None,
                msg: status.msg,
                blocked_seq: None,
            };
            assert!(pane.inject_fallback_status(rec));
            let snap = pane.snapshot();
            if let Some(root) = snap.root_status.as_ref() {
                rt.blocked_notice_after(key, &pane_id, &pane, root, STANDS);
            }
        }
    };

    append(
        &log_path,
        r#"{"payload_type":"runtime.session","payload":{"kind":"approval","event":{"kind":"requested","presentation_phase":"human_pending","tool_name":"bash","approval_subject":{"raw_command":"touch perm_schema.txt"}}}}"#,
    );
    pump_log(&mut tailer);
    tokio::time::sleep(PAST).await;
    let told = notes_saying(&rt, &p, "waiting for permission approval");
    assert_eq!(told.len(), 1, "{told:?}");
    assert!(told[0].contains("bash: touch perm_schema.txt"), "{told:?}");

    // Resolution clears Blocked back to Working; next prompt starts fresh cleanly.
    append(
        &log_path,
        r#"{"payload_type":"runtime.session","payload":{"kind":"approval","event":{"kind":"decision_applied","decision":"abort"}}}"#,
    );
    append(
        &log_path,
        r#"{"payload_type":"approval_wait.effect.terminal","payload":{"kind":"approval_wait_effect","record":{"kind":"terminal","outcome":{"kind":"aborted"}}}}"#,
    );
    pump_log(&mut tailer);
    assert_eq!(pane.snapshot().root_status.as_ref().map(|r| r.state), Some(ProgramState::Working));
    assert!(rt.slots()[&key].live.as_ref().unwrap().blocked_state.is_none());

    // Question prompt resolved before STANDS produces zero stale alerts.
    append(
        &log_path,
        r#"{"payload_type":"runtime.session","payload":{"kind":"run","event":{"kind":"user_input_prompt_requested","questions":[{"question":"Pick A or B"}]}}}"#,
    );
    pump_log(&mut tailer);
    append(
        &log_path,
        r#"{"payload_type":"runtime.session","payload":{"kind":"run","event":{"kind":"user_input_prompt_settled","outcome":"interrupted"}}}"#,
    );
    pump_log(&mut tailer);
    tokio::time::sleep(PAST).await;
    assert_eq!(notes_saying(&rt, &p, "Pick A or B").len(), 0);

    rt.panes.kill_all();
}

/// Regression for T-1822 #1: a pending/deferred auto-answer prompt whose turn ends (`Done`/`Idle`/`Error`)
/// while the wire log still shows the old prompt is retired immediately: suppression drops, no stale notice
/// fires, clearing the draft does not send Enter to the open prompt, and starting the next turn does not
/// replay the retired prompt ID.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_deferred_prompt_retired_on_turn_end_never_types_notifies_or_replays_next_turn() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    assert!(w.pane.inject_fallback_status(reporting(ProgramState::Working)));
    // Hold a draft so `prompt_1` enters deferred wait.
    {
        let mut slots = w.rt.slots();
        let live = slots.get_mut(&w.key).and_then(|slot| slot.live.as_mut()).unwrap();
        live.telling.keys(w.rt.uptime_ms().as_u64(), b"half a thought");
    }
    append(&w.log, "pending prompt_1");
    w.in_hand().await;
    tokio::time::sleep(FAST.debounce + 5 * FAST.poll).await;
    assert!(w.typed().is_empty());

    // Turn ends (`Done`) while `devin-wire.jsonl` still has `pending prompt_1` at its tail.
    assert!(w.pane.inject_fallback_status(reporting(ProgramState::Done)));
    tokio::time::sleep(10 * FAST.poll).await;
    assert!(!w.suppress.load(Ordering::Acquire), "turn end must release suppression");

    // Draft lifts after turn end: must NOT send Enter to the idle/done screen or fire a stale notice.
    {
        let mut slots = w.rt.slots();
        let live = slots.get_mut(&w.key).and_then(|slot| slot.live.as_mut()).unwrap();
        live.telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    }
    tokio::time::sleep(FAST.defer_limit + 10 * FAST.poll).await;
    assert!(w.typed().is_empty(), "must never send Enter after turn ended: {:?}", w.typed());
    assert!(notes_saying(&w.rt, &w.p, "prompt").is_empty());

    // Next turn starts with `pending prompt_1` still at the wire tail: retired ID must NOT replay.
    assert!(w.pane.inject_fallback_status(reporting(ProgramState::Working)));
    tokio::time::sleep(FAST.debounce + FAST.verify + 10 * FAST.poll).await;
    assert!(w.typed().is_empty(), "retired prompt_1 replayed on next turn: {:?}", w.typed());
    assert!(notes_saying(&w.rt, &w.p, "prompt").is_empty());
    assert!(!w.suppress.load(Ordering::Acquire));

    // A genuinely new prompt in the new turn still works cleanly once.
    let cleared = w.clear_once_answered();
    append(&w.log, "pending prompt_2");
    assert!(tokio::time::timeout(Duration::from_secs(10), cleared).await.unwrap().unwrap());
    assert_eq!(w.typed(), b"\r");
    w.end().await;
}

/// Regression for T-1822 #2: an orphaned child `Blocked` wait from an active turn is invalidated on
/// genuine root `Done`/`Idle` without firing a stale timer or replaying on next-turn snapshots, while
/// a fresh independent child wait after turn end (or after the child clears) still surfaces cleanly.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_wait_invalidated_on_genuine_root_turn_end_without_next_turn_replay() {
    const STANDS: Duration = Duration::from_millis(120);
    const PAST: Duration = Duration::from_millis(280);
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let (pane_id, pane) = quiet_pane(&rt, tmp.path());
    let (key, _) = worker_in(&rt, &p, "w1", "mock", &pane_id, tmp.path());
    let sync = |stands: Duration| {
        let snap = pane.snapshot();
        let root_taken = rt.taken(key, &pane_id, snap.root_status);
        rt.child_blocked_notices_after(key, &pane_id, &pane, root_taken.as_ref(), &snap.sub_statuses, stands);
    };

    // Turn 1: Working + child `sub-old` blocked.
    assert!(pane.inject_fallback_status(reporting(ProgramState::Working)));
    let old = child_blocked("sub-old", cf_proto::BlockedKind::Permission, "Old turn command?");
    assert!(pane.inject_fallback_status(old.clone()));
    sync(STANDS);

    // Genuine turn end (`Done`) BEFORE STANDS without clearing `sub-old` -> timer invalidated.
    assert!(pane.inject_fallback_status(reporting(ProgramState::Done)));
    sync(STANDS);
    tokio::time::sleep(PAST).await;
    assert_eq!(notes_saying(&rt, &p, "Old turn command?").len(), 0, "stale previous-turn child alert fired");

    // Next turn starts (`Working`) while stale `sub-old` still sits in `sub_statuses` -> no replay!
    assert!(pane.inject_fallback_status(reporting(ProgramState::Working)));
    sync(Duration::from_millis(40));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(notes_saying(&rt, &p, "Old turn command?").len(), 0, "orphaned child wait replayed on next turn");

    // Turn 2 ends (`Idle`), then a FRESH independent background child wait arrives while idle -> MUST surface.
    assert!(pane.inject_fallback_status(reporting(ProgramState::Idle)));
    sync(Duration::from_millis(40));
    assert!(pane.inject_fallback_status(child_blocked(
        "sub-bg",
        cf_proto::BlockedKind::Permission,
        "Fresh background check?"
    )));
    sync(Duration::from_millis(40));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(notes_saying(&rt, &p, "Fresh background check?").len(), 1);

    // Once `sub-old` genuinely clears and later blocks anew, it surfaces again cleanly.
    assert!(pane.inject_fallback_status(child_working("sub-old")));
    sync(Duration::from_millis(40));
    assert!(pane.inject_fallback_status(old));
    sync(Duration::from_millis(40));
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(notes_saying(&rt, &p, "Old turn command?").len(), 1);

    rt.panes.kill_all();
}

/// Regression for T-1822 #3: an already-notified child whose `(kind, msg)` is briefly mirrored on
/// root and then un-mirrored keeps its notified history and never alerts a second time; a pending
/// child that becomes mirrored exits cleanly without stranding or racing on stale seq.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn already_notified_child_survives_brief_root_mirror_without_duplicate_notice() {
    const STANDS: Duration = Duration::from_millis(40);
    const PAST: Duration = Duration::from_millis(220);
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let (pane_id, pane) = quiet_pane(&rt, tmp.path());
    let (key, _) = worker_in(&rt, &p, "w1", "mock", &pane_id, tmp.path());
    let sync = |stands: Duration| {
        let snap = pane.snapshot();
        let root_taken = rt.taken(key, &pane_id, snap.root_status);
        rt.child_blocked_notices_after(key, &pane_id, &pane, root_taken.as_ref(), &snap.sub_statuses, stands);
    };

    // Child notifies first while root is Working.
    assert!(pane.inject_fallback_status(reporting(ProgramState::Working)));
    assert!(pane.inject_fallback_status(child_blocked("sub-n", cf_proto::BlockedKind::Permission, "Approve tool?")));
    sync(STANDS);
    tokio::time::sleep(PAST).await;
    assert_eq!(notes_saying(&rt, &p, "sub-agent (sub-n)").len(), 1);

    // Root briefly mirrors the exact same `(kind, msg)` and then returns to Working while child is unchanged.
    assert!(pane.inject_fallback_status(blocked(cf_proto::BlockedKind::Permission, "Approve tool?")));
    sync(STANDS);
    assert!(pane.inject_fallback_status(reporting(ProgramState::Working)));
    sync(STANDS);
    tokio::time::sleep(PAST).await;
    assert_eq!(
        notes_saying(&rt, &p, "sub-agent (sub-n)").len(),
        1,
        "brief root mirror must not drop notified history and alert twice"
    );

    // Pending child -> root mirrors before expiry -> child stays suppressed while mirrored -> root returns to Working -> notifies once.
    assert!(pane.inject_fallback_status(child_blocked("sub-f", cf_proto::BlockedKind::Permission, "Flap tool?")));
    sync(Duration::from_millis(200));
    assert!(pane.inject_fallback_status(blocked(cf_proto::BlockedKind::Permission, "Flap tool?")));
    sync(Duration::from_millis(200));
    tokio::time::sleep(Duration::from_millis(260)).await;
    assert_eq!(notes_saying(&rt, &p, "sub-agent (sub-f)").len(), 0);
    assert!(pane.inject_fallback_status(reporting(ProgramState::Working)));
    sync(STANDS);
    tokio::time::sleep(PAST).await;
    assert_eq!(notes_saying(&rt, &p, "sub-agent (sub-f)").len(), 1);

    rt.panes.kill_all();
}

/// Regression for T-1822 #4: root A armed -> suppression on -> root B -> A timer expires while B stands
/// -> A returns during suppression -> suppression drops -> A rearms and notifies with no later OSC.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn root_block_changing_a_to_b_to_a_while_suppressed_rearms_cleanly_without_new_osc() {
    const STANDS: Duration = Duration::from_millis(50);
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");
    let (pane_id, pane) = quiet_pane(&rt, tmp.path());
    let (key, suppress) = worker_in(&rt, &p, "w1", "mock", &pane_id, tmp.path());

    let report_block = |msg: &str| {
        assert!(pane.inject_fallback_status(blocked(cf_proto::BlockedKind::Permission, msg)));
        let root = pane.snapshot().root_status.unwrap();
        rt.blocked_notice_after(key, &pane_id, &pane, &root, STANDS);
    };

    // 1. Root A armed.
    report_block("Prompt A?");
    // 2. Suppression turns on.
    suppress.store(true, Ordering::Release);
    // 3. Root switches to B during suppression.
    report_block("Prompt B?");
    // 4. Wait past A's timer expiry while B stands.
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert_eq!(notes_saying(&rt, &p, "Prompt A?").len(), 0);
    assert_eq!(notes_saying(&rt, &p, "Prompt B?").len(), 0);
    // 5. A returns while still suppressed.
    report_block("Prompt A?");
    // 6. Suppression drops and rearm runs with NO further OSC from the harness.
    suppress.store(false, Ordering::Release);
    rt.rearm_blocked_notice_after(key, &pane_id, &pane, STANDS);
    tokio::time::sleep(Duration::from_millis(160)).await;
    assert_eq!(
        notes_saying(&rt, &p, "Prompt A?").len(),
        1,
        "A returning after B during suppression must not be permanently deduped"
    );

    rt.panes.kill_all();
}

/// Regression for T-1825 #1: back-to-back `Done` then `Working` with no intervening yield (or in one
/// PTY read batch) advances `prompt_epoch` so a deferred Devin prompt with an unchanged wire tail is
/// retired immediately and neither sends Enter into the next turn nor fires a stale notice when the
/// draft lifts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn back_to_back_done_then_working_without_yield_retires_deferred_prompt() {
    let tmp = tempfile::tempdir().unwrap();
    let w = Watched::start(tmp.path());
    assert!(w.pane.inject_fallback_status(reporting(ProgramState::Working)));
    {
        let mut slots = w.rt.slots();
        let live = slots.get_mut(&w.key).and_then(|slot| slot.live.as_mut()).unwrap();
        live.telling.keys(w.rt.uptime_ms().as_u64(), b"half a thought");
    }
    append(&w.log, "pending prompt_1");
    w.in_hand().await;
    tokio::time::sleep(FAST.debounce + 5 * FAST.poll).await;
    assert!(w.typed().is_empty());

    // Back-to-back Done -> Working with ZERO intervening yield: snapshot immediately shows Working,
    // yet prompt_epoch advanced across Done. Release the draft immediately alongside the new turn.
    let before_epoch = w.pane.prompt_epoch();
    assert!(w.pane.inject_fallback_status(reporting(ProgramState::Done)));
    assert!(w.pane.inject_fallback_status(reporting(ProgramState::Working)));
    assert_eq!(w.pane.snapshot().root_status.map(|r| r.state), Some(ProgramState::Working));
    assert!(w.pane.prompt_epoch() > before_epoch);
    {
        let mut slots = w.rt.slots();
        let live = slots.get_mut(&w.key).and_then(|slot| slot.live.as_mut()).unwrap();
        live.telling = Telling::new(Way::Typed { enter_after_ms: 0 }, 0, 0);
    }

    tokio::time::sleep(FAST.defer_limit + 15 * FAST.poll).await;
    assert!(w.typed().is_empty(), "back-to-back Done->Working leaked Enter into next turn: {:?}", w.typed());
    assert!(notes_saying(&w.rt, &w.p, "prompt").is_empty());
    assert!(!w.suppress.load(Ordering::Acquire));

    // A genuinely new prompt in the new turn still works cleanly once.
    let cleared = w.clear_once_answered();
    append(&w.log, "pending prompt_2");
    assert!(tokio::time::timeout(Duration::from_secs(10), cleared).await.unwrap().unwrap());
    assert_eq!(w.typed(), b"\r");
    w.end().await;
}

/// Regression for T-1825 #2: child-turn retirement matches `cf_engine::Telling` — `Working -> Error
/// -> Done` keeps the turn active through `Error` and retires an orphaned child wait at `Done`,
/// while a startup `Blocked -> Idle` before any work does NOT retire an independent child wait.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn child_wait_retires_after_working_error_done_and_survives_startup_blocked_to_idle() {
    const STANDS: Duration = Duration::from_millis(100);
    const PAST: Duration = Duration::from_millis(260);
    let tmp = tempfile::tempdir().unwrap();
    let rt = runtime(tmp.path());
    let p = project_with_chief(&rt, tmp.path(), "p");

    // Sequence A: Working + blocked child -> Error -> Done (without child clear) -> retired!
    let (pane1_id, pane1) = quiet_pane(&rt, tmp.path());
    let (key1, _) = worker_in(&rt, &p, "w1", "mock", &pane1_id, tmp.path());
    let sync1 = |stands: Duration| {
        let snap = pane1.snapshot();
        let root_taken = rt.taken(key1, &pane1_id, snap.root_status);
        rt.child_blocked_notices_after(key1, &pane1_id, &pane1, root_taken.as_ref(), &snap.sub_statuses, stands);
    };
    assert!(pane1.inject_fallback_status(reporting(ProgramState::Working)));
    assert!(pane1.inject_fallback_status(child_blocked("sub-err", cf_proto::BlockedKind::Permission, "Err turn cmd?")));
    sync1(STANDS);
    assert!(pane1.inject_fallback_status(reporting(ProgramState::Error)));
    sync1(STANDS);
    assert!(pane1.inject_fallback_status(reporting(ProgramState::Done)));
    sync1(STANDS);
    tokio::time::sleep(PAST).await;
    assert_eq!(notes_saying(&rt, &p, "Err turn cmd?").len(), 0, "Working -> Error -> Done must retire orphaned child");
    // Next turn snapshot replay must remain retired.
    assert!(pane1.inject_fallback_status(reporting(ProgramState::Working)));
    sync1(Duration::from_millis(40));
    tokio::time::sleep(Duration::from_millis(160)).await;
    assert_eq!(notes_saying(&rt, &p, "Err turn cmd?").len(), 0);

    // Sequence B: Startup Blocked -> Idle BEFORE any Working + independent child -> child MUST survive and notify!
    let (pane2_id, pane2) = quiet_pane(&rt, tmp.path());
    let (key2, _) = worker_in(&rt, &p, "w2", "mock", &pane2_id, tmp.path());
    let sync2 = |stands: Duration| {
        let snap = pane2.snapshot();
        let root_taken = rt.taken(key2, &pane2_id, snap.root_status);
        rt.child_blocked_notices_after(key2, &pane2_id, &pane2, root_taken.as_ref(), &snap.sub_statuses, stands);
    };
    assert!(pane2.inject_fallback_status(blocked(cf_proto::BlockedKind::Auth, "Sign in")));
    assert!(pane2.inject_fallback_status(child_blocked(
        "sub-start",
        cf_proto::BlockedKind::Permission,
        "Startup child prompt?"
    )));
    sync2(STANDS);
    assert!(pane2.inject_fallback_status(reporting(ProgramState::Idle)));
    sync2(STANDS);
    tokio::time::sleep(PAST).await;
    assert_eq!(
        notes_saying(&rt, &p, "Startup child prompt?").len(),
        1,
        "startup Blocked -> Idle before any work must not retire an independent child wait"
    );

    rt.panes.kill_all();
}
