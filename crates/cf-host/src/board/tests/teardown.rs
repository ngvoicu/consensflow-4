//! Terminals of the tests' own that are ended for real, and what no stop may change
//! (`.specs/board-connection`, Shared teardown test fixture). For the board link's recovery
//! and, after it, quota's (T-619).
//!
//! Two kinds of evidence, told apart in each test's name:
//! - `_observed`: the board's own stop ran, and the test's own child was seen to end and reaped.
//! - `_injected`: the same, and then that one result alone was reported as "not confirmed"
//!   ([`inject_unconfirmed`]). Never evidence that a stop failed.
//!
//! Nothing here leaves a program running: [`Ends`] checks each one as it is dropped.

use super::*;
use crate::board::member_link::LinkState;
use cf_process::tree::{self, Ending, Root};

/// What a launch of [`Stand`]'s was given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Launched {
    /// Its task's number, where it has one.
    pub task: Option<String>,
    /// The conversation it took up, where it took one up.
    pub takes_up: Option<String>,
}

type Between = Box<dyn FnOnce() + Send>;

thread_local! {
    static BEFORE_RESULT: std::cell::RefCell<Option<Between>> = const { std::cell::RefCell::new(None) };
}

/// Delay publication of a real positive tree result on this worker only. The
/// outcome itself is never replaced. Dropping the release sender also unblocks it.
pub(super) fn with_delayed_result(
    ready: std::sync::mpsc::Sender<()>,
    release: std::sync::mpsc::Receiver<()>,
    end: impl FnOnce(),
) {
    BEFORE_RESULT.set(Some(Box::new(move || {
        ready.send(()).unwrap();
        let _ = release.recv_timeout(PATIENCE);
    })));
    end();
    assert!(BEFORE_RESULT.take().is_none());
}

/// How long anything here is waited for at the most: long, for a machine with much else to do.
pub(super) const PATIENCE: Duration = Duration::from_secs(90);

/// A harness running `cat` until it is ended. It opts into the checked link by default.
#[derive(Default)]
pub(super) struct Stand {
    plain: bool,
    launches: Mutex<Vec<Launched>>,
    pub launched: tokio::sync::Notify,
    /// Its program is not installed.
    missing: std::sync::atomic::AtomicBool,
    /// Done once, as a start looks for the record of the conversation it would take up: with the
    /// board's turn let go, between its first look at whether it may start and its last.
    between: Mutex<Option<Between>>,
    /// Where to look for synthetic records. None keeps the indeterminate lookup.
    records: Mutex<Option<PathBuf>>,
    /// A shared record file whose contents say which conversation it holds.
    single_record: Mutex<Option<PathBuf>>,
    /// Its messages are handed in by a command of its own, as Codex's are, not by a typed line.
    by_command: std::sync::atomic::AtomicBool,
}

impl Stand {
    pub fn hands_in_by_command(&self) {
        self.by_command.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn launch_count(&self) -> usize {
        self.launches.lock().unwrap().len()
    }
}

impl Harness for Stand {
    fn id(&self) -> &'static str {
        if self.plain {
            "plain"
        } else {
            "stand"
        }
    }

    fn meta(&self) -> cf_harness::HarnessMeta {
        cf_harness::HarnessMeta {
            capabilities: cf_harness::HarnessCapabilities { supports_mcp: true, ..Default::default() },
            ..MockHarness(self.id()).meta()
        }
    }

    fn flags(&self) -> &'static [Flag] {
        &[]
    }

    fn board_link(&self) -> bool {
        !self.plain
    }

    // Stand's own equivalents of resume and fork.
    fn names_a_conversation(&self, args: &[String]) -> bool {
        matches!(args.first().map(String::as_str), Some("pick-up" | "branch-off"))
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        if self.names_a_conversation(member.args) {
            assert!(member.conversation.is_none());
        }
        let task = member.agent_env.iter().find(|(name, _)| name == "CF4_TASK").map(|(_, task)| task.clone());
        let takes_up = match member.conversation {
            Some(cf_harness::Conversation::TakeUp { name }) => Some(name.to_owned()),
            _ => None,
        };
        self.launches.lock().unwrap().push(Launched { task, takes_up });
        self.launched.notify_one();
        let missing = self.missing.load(std::sync::atomic::Ordering::SeqCst);
        let mut spec = LaunchSpec {
            program: if missing { "cf4-test-not-installed" } else { "/bin/cat" }.to_owned(),
            args: Vec::new(),
            status: StatusSource { settle_ms: 0, first_turn_within_ms: 0 },
            conversation: Named::AsAsked,
            ..MockHarness(self.id()).launch(member)
        };
        if self.by_command.load(std::sync::atomic::Ordering::SeqCst) {
            spec.door = DeliveryDoor::Command {
                program: "cf4-test-not-installed".into(),
                args: vec!["{session}".into(), "{line}".into()],
                enter_after_ms: 300,
                taken_within_ms: 30_000,
            };
        }
        spec
    }

    fn record_at(
        &self,
        _place: &cf_harness::record::RecordPlace<'_>,
        name: &str,
    ) -> Result<cf_harness::record::RecordAt, String> {
        if let Some(path) = self.single_record.lock().unwrap().clone() {
            return Ok(cf_harness::record::RecordAt::File(path));
        }
        let between = self.between.lock().unwrap().take();
        if let Some(between) = between {
            between();
        }
        if let Some(dir) = self.records.lock().unwrap().clone() {
            return Ok(cf_harness::record::RecordAt::Under { dir, depth: 1, path_ends_with: format!("/{name}") });
        }
        Err("not looked for: taken to be there".to_owned())
    }

    fn record_names(&self, text: &str) -> Result<Option<String>, String> {
        let name = text.lines().next().unwrap().to_owned();
        let between = self.between.lock().unwrap().take();
        if let Some(between) = between {
            between();
        }
        Ok(Some(name))
    }
}

/// Has `key`'s terminal, idle at its prompt, only record what the board would do there
/// ([`steps_in`]).
pub(super) fn record_steps(rt: &BoardRuntime, key: PaneKey) {
    let mut slots = rt.slots();
    let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
    live.link.as_mut().unwrap().writes = Some(Default::default());
    live.telling.status(rt.uptime_ms().as_u64(), Some(ProgramState::Idle));
}

pub(super) fn steps_in(rt: &BoardRuntime, key: PaneKey) -> Vec<Step> {
    let slots = rt.slots();
    let link = slots[&key].live.as_ref().unwrap().link.as_ref().unwrap();
    link.writes.as_ref().unwrap().actions.iter().map(|(step, _)| step.clone()).collect()
}

/// A project whose one seat's terminals are [`ControlledPane`]s, and whoever answers for it.
pub(super) struct Ends {
    pub rt: Arc<BoardRuntime>,
    pub project: cf_ledger::Project,
    pub stand: Arc<Stand>,
    pub owner: i64,
    pub seat: i64,
    /// Its first task's terminal, or its own for a standing seat.
    pub key: PaneKey,
    /// Every program started here, to see that none is left.
    programs: Mutex<Vec<Root>>,
    _tmp: tempfile::TempDir,
}

/// A real child of the test's, in a terminal of the board's: it runs until it is ended, and was
/// ended when [`Self::assert_ended`] says so.
pub(super) struct ControlledPane {
    pub key: PaneKey,
    pub id: String,
    pub run_gen: i64,
    pub pass: String,
    role: MemberRole,
    pub handle: Arc<PaneHandle>,
    root: Root,
}

impl ControlledPane {
    fn new(key: PaneKey, run_gen: i64, pass: String, role: MemberRole, handle: Arc<PaneHandle>) -> Self {
        let (id, root) = (handle.pane_id().to_owned(), handle.program().unwrap());
        Self { key, id, run_gen, pass, role, handle, root }
    }

    /// Its program is over already, with all it started, and was waited for: seen of the
    /// system, by its number and when it started, and of its terminal, which takes its exit.
    #[track_caller]
    pub fn assert_ended(&self) {
        assert!(matches!(tree::end(&self.root), Ending::Nothing), "{} runs", self.id);
        self.wait_reaped();
    }

    /// Wait for the pane's own exit observation without asking its program to end.
    #[track_caller]
    pub fn wait_reaped(&self) {
        wait_reaped(&self.handle);
    }

    #[track_caller]
    pub fn assert_runs(&self) {
        assert!(self.handle.snapshot().alive, "{} runs", self.id);
    }
}

fn wait_reaped(handle: &PaneHandle) {
    let mut exit = handle.subscribe_lifecycle();
    if !handle.snapshot().alive {
        return;
    }
    // Its exit comes after it was waited for. Not waited for on this thread, which may be
    // the runtime's.
    let (seen, reaped) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(event) = exit.blocking_recv() {
            if matches!(event, cf_panes::PaneLifecycleEvent::Exited { .. }) {
                let _ = seen.send(());
                return;
            }
        }
    });
    reaped.recv_timeout(PATIENCE).unwrap_or_else(|_| panic!("{} was not reaped", handle.pane_id()));
}

impl Ends {
    pub fn new(role: MemberRole) -> Self {
        Self::by_clock(role, Arc::new(ManualClock::at(NOW)))
    }

    /// A second adapter with the ordinary MCP door and no checked link.
    pub fn add_plain(&mut self) -> Arc<Stand> {
        let plain = Arc::new(Stand { plain: true, ..Default::default() });
        Arc::get_mut(&mut self.rt).unwrap().harnesses.insert(plain.id(), plain.clone());
        plain
    }

    /// The same, its board's time of day by `clock`.
    pub fn by_clock(role: MemberRole, clock: Arc<impl cf_base::time::Clock + 'static>) -> Self {
        let target = cf_base::paths::canonical(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target")).unwrap();
        let root = Env::from_process()
            .os("CARGO_TARGET_DIR")
            .map(PathBuf::from)
            .filter(|dir| dir.starts_with(&target))
            .unwrap_or(target)
            .join("test-scratch");
        std::fs::create_dir_all(&root).unwrap();
        let tmp = tempfile::tempdir_in(cf_base::paths::canonical(root).unwrap()).unwrap();
        let stand = Arc::new(Stand::default());
        let mut rt = make_runtime_with(tmp.path(), clock, vec![stand.clone()]);
        // Room for what was long before now.
        Arc::get_mut(&mut rt).unwrap().began = Instant::now() - Duration::from_secs(300);
        let project = project_of(&rt, tmp.path(), "p");
        let [_, owner] = [("chief", MemberRole::Chief), ("owner", MemberRole::Lead)].map(|(name, role)| {
            let id = member_on(&rt, &project, name, role, "stand", None, None).id;
            // Running, as far as the board knows: what is written to it starts nothing.
            let live = dummy_live_pane(name, name, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
            rt.slots().entry(PaneKey::own(id)).or_default().live = Some(live);
            id
        });
        let seat = member_on(&rt, &project, "seat", role, "stand", None, None);
        let mut ends = Self {
            rt,
            project,
            stand,
            owner,
            seat: seat.id,
            key: PaneKey::own(seat.id),
            programs: Mutex::default(),
            _tmp: tmp,
        };
        if !seat.standing() {
            ends.key = ends.task();
        }
        ends
    }

    /// Another task of its seat's, given by its owner.
    pub fn task(&self) -> PaneKey {
        let key = routed_task_on(&self.rt, &self.project, &self.member());
        self.rt.board.ledger().task_set_given_by(key.task.unwrap(), Some(self.owner)).unwrap();
        key
    }

    pub fn member(&self) -> cf_ledger::Member {
        self.rt.board.ledger().member(self.seat).unwrap().unwrap()
    }

    /// Something to read in `key`'s terminal, from its owner.
    pub fn queue(&self, key: PaneKey, body: &str) -> i64 {
        let message = cf_ledger::NewMessage {
            project_id: self.project.id,
            to: Party::Member(key.member),
            from: Party::Member(self.owner),
            task_id: key.task,
            kind: cf_proto::MessageKind::Note,
            body,
            reply_to: None,
        };
        self.rt.board.ledger().message_add(&message, 1).unwrap().id
    }

    /// A terminal running in `key`, at its prompt, with its conversation written down and its
    /// board link yet to be proven.
    pub fn pane(&self, key: PaneKey) -> ControlledPane {
        self.controlled(key, PaneConfig::new("/bin/cat", self.project.dir.clone()))
    }

    /// Two ordinary processes in the pane. The child identifies itself before
    /// waiting for input, and exits on its own even if the test goes away.
    pub async fn tree(&self, key: PaneKey) -> (ControlledPane, Root) {
        let mut config = PaneConfig::new("/bin/sh", self.project.dir.clone());
        config.args =
            vec!["-c".into(), r#"/bin/bash --noprofile --norc -c 'echo child-$$; read -r -t 90 line'; :"#.into()];
        let pane = self.controlled(key, config);
        let mut output = pane.handle.subscribe();
        let child = tokio::time::timeout(PATIENCE, async {
            loop {
                let bytes = pane.handle.replay_since(None).bytes;
                if let Some((line, _)) = String::from_utf8_lossy(&bytes).split_once('\n') {
                    break line.trim().strip_prefix("child-").unwrap().parse::<u32>().unwrap();
                }
                output.recv().await.unwrap();
            }
        })
        .await
        .unwrap();
        assert_ne!(child, pane.root.pid);
        assert_eq!(tree::is_under(child, std::slice::from_ref(&pane.root)), Some(true));
        (pane, tree::known(child).unwrap())
    }

    fn controlled(&self, key: PaneKey, config: PaneConfig) -> ControlledPane {
        let rt = &self.rt;
        let mut config = config.with_env(rt.env());
        config.inherit = Some(Vec::new());
        let id = rt.panes.spawn(config).unwrap();
        let handle = rt.panes.get(&id).unwrap();
        let program = handle.program().unwrap();
        self.programs.lock().unwrap().push(program.clone());
        rt.programs().known.push(MemberProgram { member_id: key.member, pane_id: id.clone(), program, identity: None });
        let run_gen = rt.run_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let pass = format!("{GRANT_PREFIX}{}", Uuid::new_v4());
        rt.board.ledger().run_grant_issue(&pass, key.member, key.task, run_gen, 1).unwrap();
        rt.board.ledger().conversation_set(key.member, key.task, "stand", &self.conversation(key), 1).unwrap();
        let role = rt.role_in(&self.member(), Some(key));
        let mut live = dummy_live_pane(&id, &pass, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
        live.supports_mcp = true;
        live.telling.status(0, Some(ProgramState::Idle));
        live.link = Some(MemberLink::pending(run_gen, role, rt.wall_now()));
        live.started_on.0 = "stand".to_owned();
        rt.slots().entry(key).or_default().live = Some(live);
        ControlledPane::new(key, run_gen, pass, role, handle)
    }

    /// The one the board itself started in `key`.
    pub fn started(&self, key: PaneKey) -> ControlledPane {
        let (id, pass, run_gen) = {
            let slots = self.rt.slots();
            let live = slots[&key].live.as_ref().expect("a terminal the board started");
            (live.pane_id.clone(), live.grant.clone(), live.run_gen().unwrap())
        };
        let handle = self.rt.panes.get(&id).unwrap();
        self.programs.lock().unwrap().push(handle.program().unwrap());
        ControlledPane::new(key, run_gen, pass, self.rt.role_in(&self.member(), Some(key)), handle)
    }

    pub fn conversation(&self, key: PaneKey) -> String {
        format!("conversation of {:?}", key.task)
    }

    /// Make a missing record conclusive. The caller can put one at the returned path.
    pub fn record_path(&self, key: PaneKey) -> PathBuf {
        let dir = self._tmp.path().join("records");
        std::fs::create_dir_all(&dir).unwrap();
        *self.stand.records.lock().unwrap() = Some(dir.clone());
        dir.join(self.conversation(key))
    }

    /// Binds `pane`'s board link, by its own program, and proves it.
    pub fn connect(&self, pane: &ControlledPane) -> (BoundMember, LinkConn) {
        let conn = LinkConn::new();
        let pass = Some(pane.pass.clone());
        let scope = self.rt.bind_member(pane.root.pid, conn.clone(), pass, Some(pane.role), None).unwrap();
        self.rt.ready_member(&scope).unwrap();
        (scope, conn)
    }

    /// Proves `pane`'s board link and loses it. Gives when the loss has stood its time.
    pub fn lose(&self, pane: &ControlledPane) -> UptimeMs {
        let (scope, conn) = self.connect(pane);
        conn.close();
        self.rt.member_closed(&scope);
        self.live(pane.key, |live| {
            assert!(matches!(live.link.as_ref().unwrap().state, LinkState::Lost(_)));
            live.link_deadline().unwrap()
        })
    }

    /// A terminal whose board link is lost, with nothing to read yet.
    pub fn lost(&self, key: PaneKey) -> (ControlledPane, UptimeMs) {
        let pane = self.pane(key);
        let due = self.lose(&pane);
        (pane, due)
    }

    pub fn live<T>(&self, key: PaneKey, look: impl FnOnce(&mut LivePane) -> T) -> T {
        look(self.rt.slots().get_mut(&key).unwrap().live.as_mut().unwrap())
    }

    pub fn slot<T>(&self, key: PaneKey, look: impl FnOnce(&mut TerminalSlot) -> T) -> T {
        look(self.rt.slots().entry(key).or_default())
    }

    /// Takes `pane` for its lost link and ends it, as a delivery pass does off itself.
    pub fn recover(&self, pane: &ControlledPane, at: UptimeMs) -> bool {
        let Some(taken) = self.rt.take_lost_link(pane.key, &pane.id, pane.run_gen, at) else { return false };
        self.rt.end_lost_link(&taken);
        true
    }

    /// Every launch asked of the seat's harness so far.
    pub fn launches(&self) -> Vec<Launched> {
        self.stand.launches.lock().unwrap().clone()
    }

    pub fn not_installed(&self, missing: bool) {
        self.stand.missing.store(missing, std::sync::atomic::Ordering::SeqCst);
    }

    /// Does `this` once, between the two looks of the next start.
    pub fn between_looks(&self, this: impl FnOnce() + Send + 'static) {
        *self.stand.between.lock().unwrap() = Some(Box::new(this));
    }

    /// With this record, between_looks runs after the host found and read the file.
    pub fn single_record(&self, key: PaneKey) -> PathBuf {
        let path = self._tmp.path().join("record");
        std::fs::write(&path, format!("{}\noriginal decision", self.conversation(key))).unwrap();
        *self.stand.single_record.lock().unwrap() = Some(path.clone());
        path
    }

    pub fn looked_between(&self) -> bool {
        self.stand.between.lock().unwrap().is_none()
    }

    /// Waits for `what` to be so, looked at again at each change the board announces.
    pub async fn until(&self, what: impl Fn(&Self) -> bool) {
        let mut changes = self.rt.subscribe();
        while !what(self) {
            tokio::time::timeout(PATIENCE, changes.recv()).await.expect("so by now").unwrap();
        }
    }

    /// Several delivery passes, with whatever waits.
    pub fn passes(&self) {
        for _ in 0..4 {
            self.rt.deliver();
        }
    }

    /// The person's own call.
    pub fn call(&self, call: BoardCall) -> Result<BoardReply, BoardError> {
        self.rt.handle(None, Some("p"), None, None, call)
    }

    pub fn stop(&self) -> bool {
        match self.call(BoardCall::MemberStop { name: "seat".to_owned() }).unwrap() {
            BoardReply::MemberStopped { all_ended, .. } => all_ended,
            reply => panic!("{reply:?}"),
        }
    }

    /// The person's Start, and why it did not come up.
    pub fn start(&self) -> Result<Option<String>, BoardError> {
        self.call(BoardCall::MemberStart { name: "seat".to_owned() }).map(|reply| match reply {
            BoardReply::MemberStarted { failed, .. } => failed,
            reply => panic!("{reply:?}"),
        })
    }

    /// What the board shows of `key`'s board link, and what is to be done about it.
    pub fn shown(&self, key: PaneKey) -> Option<(cf_proto::BoardLinkState, cf_proto::BoardLinkAction)> {
        let links = self.rt.member_view(&self.member(), Viewer::Person).unwrap().board_links?;
        let task = key.task.map(cf_proto::board::task_label);
        links.iter().find(|link| link.task == task).map(|link| (link.state, link.action))
    }
}

impl Drop for Ends {
    fn drop(&mut self) {
        let mut programs = std::mem::take(&mut *self.programs.lock().unwrap_or_else(|held| held.into_inner()));
        programs.extend(self.rt.programs().known.iter().map(|known| known.program.clone()));
        let ended: Vec<_> =
            self.rt.panes.list().iter().map(|pane| self.rt.panes.kill_and_wait(&pane.pane_id)).collect();
        let left: Vec<_> = programs.iter().filter(|program| !matches!(tree::end(program), Ending::Nothing)).collect();
        if !std::thread::panicking() {
            assert!(ended.iter().all(|ended| *ended == Some(true)), "{ended:?}");
            assert!(left.is_empty(), "left running: {left:?}");
            let waiting = self.rt.unconfirmed_ends.lock().unwrap();
            assert!(waiting.is_empty(), "never asked for: {waiting:?}");
        }
    }
}

/// Has the next stop of the run `(pane_id, run_gen)`, whose end is awaited, report that its end
/// is not confirmed, once. The real stop runs in full first: its program is ended, waited for
/// and reaped, and a result that was not "gone" already fails the test. What the board keeps of
/// a terminal it could not see the end of is then kept, as it is in earnest.
pub(super) fn inject_unconfirmed(rt: &BoardRuntime, pane_id: &str, run_gen: i64) {
    rt.unconfirmed_ends.lock().unwrap().push((pane_id.to_owned(), run_gen));
}

impl BoardRuntime {
    /// The one place a result is changed ([`inject_unconfirmed`]): what a stop came to, after it.
    pub(in crate::board) fn stop_result(&self, pane: &PaneHandle, ended: bool) -> bool {
        let pane_id = pane.pane_id();
        if let Some(pause) = BEFORE_RESULT.take() {
            assert!(ended);
            wait_reaped(pane);
            pause();
        }
        let awaited = self.slots().values().find_map(|slot| {
            slot.stop_guard.as_ref().filter(|guard| guard.pane_id == pane_id).map(|guard| guard.run_gen)
        });
        let mut waiting = self.unconfirmed_ends.lock().unwrap();
        let Some(at) = waiting.iter().position(|(id, run_gen)| id == pane_id && awaited == Some(*run_gen)) else {
            return ended;
        };
        waiting.remove(at);
        drop(waiting);
        assert!(ended, "only a confirmed end is reported as one that is not");
        wait_reaped(pane);
        false
    }
}

/// One terminal, and all that a stop of it has nothing to do with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Snapshot {
    /// How many starts this host has tried, of any terminal.
    pub starts: i64,
    /// The panes that run, each with its member and task.
    pub live: Vec<(i64, Option<i64>, String)>,
    /// The member's turn that is noted as under way.
    pub marker: Option<(u64, Option<i64>, i64)>,
    /// What waits for the member, in order.
    pub unread: Vec<i64>,
    /// The task's state, whose it is and who gave it.
    pub task: Option<(cf_proto::TaskState, Option<i64>, Option<i64>)>,
    pub conversation: Option<(String, String)>,
    pub failed_starts: u32,
    pub told_unread: bool,
    /// The run whose end is awaited, and whether its end is known not to be confirmed.
    pub stop_guard: Option<(String, i64, bool)>,
}

impl Snapshot {
    pub fn of(rt: &BoardRuntime, key: PaneKey) -> Self {
        let ledger = rt.board.ledger();
        let task = key.task.and_then(|id| ledger.task(id).unwrap());
        let marker = ledger.turn_under_way(key.member).unwrap();
        let unread = ledger.unread_for_member(key.member).unwrap().iter().map(|message| message.id).collect();
        let conversation = ledger.conversation_of(key.member, key.task).unwrap();
        let slots = rt.slots();
        let mut live: Vec<_> = slots
            .iter()
            .filter_map(|(key, slot)| Some((key.member, key.task, slot.live.as_ref()?.pane_id.clone())))
            .collect();
        live.sort();
        let slot = slots.get(&key);
        Self {
            starts: rt.run_gen.load(std::sync::atomic::Ordering::SeqCst),
            live,
            marker,
            unread,
            task: task.map(|task| (task.state, task.assignee, task.given_by)),
            conversation,
            failed_starts: slot.map_or(0, |slot| slot.failed_starts),
            told_unread: slot.is_some_and(|slot| slot.told_unread),
            stop_guard: slot
                .and_then(|slot| slot.stop_guard.as_ref())
                .map(|guard| (guard.pane_id.clone(), guard.run_gen, guard.state == StopState::EndUnconfirmed)),
        }
    }

    /// The pane of `key`'s that runs.
    pub fn pane(&self, key: PaneKey) -> Option<&str> {
        self.live
            .iter()
            .find(|(member, task, _)| (*member, *task) == (key.member, key.task))
            .map(|(.., id)| id.as_str())
    }
}

/// Nothing of the member's work, nor of what was counted against it, is changed by a stop, a
/// start or a refusal between the two. What runs, what was started and whose end is awaited is
/// each test's own to say.
#[track_caller]
pub(super) fn assert_kept(before: &Snapshot, after: &Snapshot) {
    let kept = |of: &Snapshot| Snapshot { starts: 0, live: Vec::new(), stop_guard: None, ..of.clone() };
    assert_eq!(kept(after), kept(before));
}
