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
    verify: Duration::from_millis(250),
    unrecognized_debounce: Duration::from_millis(600),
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
fn quiet_pane(rt: &BoardRuntime, dir: &Path) -> (String, Arc<PaneHandle>) {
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
    let member = member_on(rt, p, name, MemberRole::Worker, harness, None, None);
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
