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

/// The isolated request has no project, conversation, board grant or tools.
#[derive(Clone, Debug)]
pub(super) struct AccessInputs {
    pub model: Option<String>,
    pub effort: Option<String>,
    pub args: Vec<String>,
    pub prompt: String,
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
    requests: Mutex<Vec<AccessInputs>>,
    access_scratch: Mutex<Option<PathBuf>>,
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
    /// Optional hook invoked right as `Stand::launch` runs (before returning `LaunchSpec`),
    /// used to prove retire-before-replace ordering on real child processes (`SW-01`).
    on_launch: Mutex<Option<Box<dyn Fn() + Send + Sync>>>,
    /// When set, `record_entries` parses `person|agent|tool\t<ms>\t<text>` TSV lines from records.
    parse_tsv_entries: std::sync::atomic::AtomicBool,
    /// Its conversations go on with the model and effort they began with, as Grok Build's do.
    keeps_first_model: std::sync::atomic::AtomicBool,
    /// How many times its list of models was asked for, none of which can be read. None where it has
    /// no list, and every model is taken as it is given.
    unread_lists: Mutex<Option<usize>>,
}

impl Stand {
    pub fn hands_in_by_command(&self) {
        self.by_command.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn launch_count(&self) -> usize {
        self.launches.lock().unwrap().len()
    }

    pub fn access_requests(&self) -> Vec<AccessInputs> {
        self.requests.lock().unwrap().clone()
    }

    /// Hold the private check until the test writes a line. Opening both ends
    /// keeps the test independent of when the shell reaches its read.
    pub fn gate_access_in(&self, scratch: &Path) -> std::fs::File {
        let gate = scratch.join("release");
        assert!(cf_process::Program::new("mkfifo").arg(&gate).output().unwrap().success());
        let release = std::fs::OpenOptions::new().read(true).write(true).open(gate).unwrap();
        *self.access_scratch.lock().unwrap() = Some(scratch.to_owned());
        release
    }

    /// Its records are read as `person|agent|tool\t<ms>\t<text>` lines.
    pub fn records_say(&self) {
        self.parse_tsv_entries.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn keeps_first_model(&self) {
        self.keeps_first_model.store(true, std::sync::atomic::Ordering::SeqCst);
    }

    /// It lists its models from now on, but the list cannot be read.
    pub fn lists_unreadably(&self) {
        *self.unread_lists.lock().unwrap() = Some(0);
    }

    pub fn unread_lists(&self) -> Option<usize> {
        *self.unread_lists.lock().unwrap()
    }

    pub fn takes_up_on_any_model(&self) {
        self.keeps_first_model.store(false, std::sync::atomic::Ordering::SeqCst);
    }

    pub fn on_launch(&self, hook: impl Fn() + Send + Sync + 'static) {
        *self.on_launch.lock().unwrap() = Some(Box::new(hook));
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

    fn keeps_first_model_when_taken_up(&self) -> bool {
        self.keeps_first_model.load(std::sync::atomic::Ordering::SeqCst)
    }

    fn model_read(&self, place: &cf_harness::models::ReadPlace<'_>) -> Option<cf_harness::models::ModelRead> {
        let mut unread_lists = self.unread_lists.lock().unwrap();
        let asked = unread_lists.as_mut()?;
        // Asked without an environment, it only says whether it has a list.
        *asked += usize::from(place.env.is_some());
        Some(cf_harness::models::ModelRead {
            program: "cf4-test-not-installed".to_owned(),
            args: Vec::new(),
            env: Vec::new(),
            cwd: None,
            pre_dirs: Vec::new(),
            pre_steps: Vec::new(),
            post_read_files: Vec::new(),
            bound_ms: 1_000,
            how: "stand",
            exchange: Box::new(cf_harness::models::Whole::new(1, "stand", |_, _| Err("never run".to_owned()))),
        })
    }

    // Stand's own equivalents of resume and fork.
    fn names_a_conversation(&self, args: &[String]) -> bool {
        matches!(args.first().map(String::as_str), Some("pick-up" | "branch-off"))
    }

    fn supports_access_probe(&self, _: &cf_harness::AccessRequest<'_>) -> bool {
        true
    }

    fn access_probe(&self, request: &cf_harness::AccessRequest<'_>) -> Option<cf_harness::AccessProbe> {
        self.requests.lock().unwrap().push(AccessInputs {
            model: request.model.map(str::to_owned),
            effort: request.effort.map(str::to_owned),
            args: request.args.to_vec(),
            prompt: request.prompt.to_owned(),
        });
        let missing = self.missing.load(std::sync::atomic::Ordering::SeqCst);
        let scratch = self.access_scratch.lock().unwrap().clone().unwrap_or_default();
        // Mirror the host's challenge with a bounded local process. No session or grant
        // variable should reach it. Record only the working directory on request.
        let script = r#"
            set -e
            test -z "${CF4_MEMBER+x}${CF4_TASK+x}${CF4_BOARD+x}${CF4_PROJECT+x}${PI_SESSION_ID+x}${CODEX_THREAD_ID+x}"
            if test -n "$2"; then
                pwd -P > "$2/probe-cwd"
                read -r release < "$2/release"
                test "$release" = "release"
            fi
            printf 'OK-%s\n' "${1##* }"
        "#;
        Some(cf_harness::AccessProbe {
            program: if missing { "cf4-test-not-installed" } else { "/bin/sh" }.to_owned(),
            args: vec![
                "-c".into(),
                script.into(),
                "stand".into(),
                request.prompt.to_owned(),
                scratch.to_string_lossy().into_owned(),
            ],
        })
    }

    fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
        if self.names_a_conversation(member.args) {
            assert!(member.conversation.is_none());
        }
        if let Some(hook) = self.on_launch.lock().unwrap().as_ref() {
            hook();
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
            status: StatusSource { settle_ms: 0, first_turn_within_ms: 0, passive_permission_block: None },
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

    fn record_entries(&self, text: &str) -> Vec<cf_harness::record::Entry> {
        if !self.parse_tsv_entries.load(std::sync::atomic::Ordering::SeqCst) {
            return Vec::new();
        }
        text.lines()
            .filter_map(|line| {
                let mut parts = line.splitn(3, '\t');
                let who = match parts.next()? {
                    "person" => cf_harness::record::Who::Person,
                    "agent" => cf_harness::record::Who::Agent,
                    "tool" => cf_harness::record::Who::Tool,
                    _ => return None,
                };
                let at_ms = parts.next()?.parse::<u64>().ok();
                let text = parts.next()?.to_owned();
                Some(cf_harness::record::Entry { who, text, at_ms })
            })
            .collect()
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
        let owner = running_chief(&rt, &project);
        let seat = member_on(&rt, &project, "seat", role, "stand", None);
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
        self.queue_from(Party::Member(self.owner), key, body)
    }

    /// As [`Self::queue`], from `from`: the board's are each read in a turn of their own, in their
    /// place in line, where its owner's about one task come together (`T-415`).
    pub fn queue_from(&self, from: Party, key: PaneKey, body: &str) -> i64 {
        let message = cf_ledger::NewMessage {
            project_id: self.project.id,
            to: Party::Member(key.member),
            from,
            task_id: key.task,
            kind: cf_proto::MessageKind::Note,
            body,
            reply_to: None,
            subject_member_id: None,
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
        let ledger = rt.board.ledger();
        let member = ledger.member(key.member).unwrap().unwrap();
        let runs = rt.runs_on(&member);
        let (model, effort) = (runs.model.as_deref(), runs.effort.as_deref());
        ledger.conversation_set(key.member, key.task, &member.harness, &self.conversation(key), 1).unwrap();
        ledger.conversation_launched(key.member, key.task, model, effort, 1).unwrap();
        let role = rt.role_in(&self.member(), Some(key));
        let mut live = dummy_live_pane(&id, &pass, Telling::new(Way::Typed { enter_after_ms: 250 }, 0, 0));
        live.supports_mcp = true;
        live.telling.status(0, Some(ProgramState::Idle));
        live.link = Some(MemberLink::pending(run_gen, role, rt.wall_now()));
        live.seat = cf_engine::text::BriefRole::of(&member, role);
        live.started_on = (member.harness, runs);
        rt.slots().entry(key).or_default().live = Some(live);
        ControlledPane::new(key, run_gen, pass, role, handle)
    }

    /// The one the board itself started in `key`.
    pub fn started(&self, key: PaneKey) -> ControlledPane {
        let (id, pass) = {
            let slots = self.rt.slots();
            let live = slots[&key].live.as_ref().expect("a terminal the board started");
            (live.pane_id.clone(), live.grant.clone())
        };
        let run_gen = self.rt.board.ledger().run_grant_lookup(&pass).unwrap().unwrap().run_gen;
        let handle = self.rt.panes.get(&id).unwrap();
        self.programs.lock().unwrap().push(handle.program().unwrap());
        let member = self.rt.board.ledger().member(key.member).unwrap().unwrap();
        ControlledPane::new(key, run_gen, pass, self.rt.role_in(&member, Some(key)), handle)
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

/// Paired `_observed` and `_injected` proofs for `SW-01` retire-before-replace on every person
/// Switch path:
/// 1. Immediate `BoardCall::MemberSwitch { now: true }`
/// 2. `BoardCall::MemberSwitchNow`
/// 3. Deferred `switch_when_at_rest`
/// 4. `slot.live.is_none()` lingering-child cleanup
mod sw01_person_switch {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    fn switch_call(now: bool, skip_history: bool) -> BoardCall {
        switch_call_for("seat", "stand", Some("m-next"), now, skip_history)
    }

    fn switch_call_for(name: &str, harness: &str, model: Option<&str>, now: bool, skip_history: bool) -> BoardCall {
        BoardCall::MemberSwitch {
            name: name.into(),
            harness: harness.into(),
            model: model.map(str::to_owned),
            effort: None,
            read: None,
            now,
            skip_history,
        }
    }

    /// Harness scene whose `seat` is the project's actual `Chief` (`name == "chief"`).
    fn chief_scene() -> Ends {
        let mut e = Ends::new(MemberRole::Counsel);
        e.rt.board.ledger().member_set_stopped(e.seat, true).unwrap();
        let chief = e.rt.board.ledger().chief(e.project.id).unwrap().unwrap();
        e.rt.slots().remove(&PaneKey::own(chief.id));
        e.seat = chief.id;
        e.key = PaneKey::own(chief.id);
        e
    }

    fn handover_count(e: &Ends) -> usize {
        e.rt.board
            .ledger()
            .messages_of(e.project.id)
            .unwrap()
            .into_iter()
            .filter(|m| m.kind == cf_proto::MessageKind::Handover && m.to == Party::Member(e.seat))
            .count()
    }

    /// Installs an `on_launch` probe proving the real outgoing child process was already dead
    /// before the replacement terminal's launch began.
    fn prove_child_dead_before_launch(e: &Ends, pane: &ControlledPane, child: &Root) -> Arc<AtomicBool> {
        let saw_dead = Arc::new(AtomicBool::new(false));
        let seen = Arc::clone(&saw_dead);
        let root = pane.root.clone();
        let child_pid = child.pid;
        let child_id = cf_process::identity::of(child_pid);
        e.stand.on_launch(move || {
            let still_under = tree::is_under(child_pid, std::slice::from_ref(&root)) == Some(true);
            let same_identity = child_id.as_ref().is_some_and(|before| {
                cf_process::identity::of(child_pid).is_some_and(|now| now.unique == before.unique)
            });
            assert!(!still_under && !same_identity, "outgoing child {child_pid} still alive when replacement launched");
            seen.store(true, Ordering::SeqCst);
        });
        saw_dead
    }

    #[tokio::test]
    async fn sw01_member_switch_now_reaps_real_child_before_replace_observed() {
        let e = Ends::new(MemberRole::Counsel);
        let (pane, child) = e.tree(e.key).await;
        let saw_dead = prove_child_dead_before_launch(&e, &pane, &child);

        let reply = e.call(switch_call(true, true)).unwrap();
        assert!(
            matches!(reply, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Spawned), .. }),
            "{reply:?}"
        );
        assert!(saw_dead.load(Ordering::SeqCst), "replacement launch hook never ran");
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));
        assert_eq!(e.member().model.as_deref(), Some("m-next"));
        assert!(e.rt.board.ledger().switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
    }

    #[tokio::test]
    async fn sw01_member_switch_now_unconfirmed_keeps_pending_and_blocks_replace_injected() {
        let e = Ends::new(MemberRole::Counsel);
        let ledger = e.rt.board.ledger();
        let (pane, child) = e.tree(e.key).await;
        e.queue(e.key, "waiting work");
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);

        let err = e.call(switch_call(true, false)).unwrap_err();
        assert_eq!(err.code(), "refused");
        assert!(err.to_string().contains(lifecycle::STOP_NOT_CONFIRMED), "{err}");
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));

        // Switch stays pending, start_error is set, nothing committed or launched.
        let pending = ledger.switch_of(e.seat).unwrap().expect("pending switch kept");
        assert_eq!(pending.model.as_deref(), Some("m-next"));
        assert_eq!(e.slot(e.key, |s| s.start_error.clone()).as_deref(), Some(lifecycle::STOP_NOT_CONFIRMED));
        assert_eq!(e.member().model, None);
        assert_eq!(handover_count(&e), 0);
        assert!(e.launches().is_empty());

        // Subsequent deliver() passes never commit or launch. While the stop remains unconfirmed
        // on re-probe, public MemberSwitchNow, MemberStart, and MemberSwitch --now still refuse.
        e.passes();
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        assert!(matches!(e.call(BoardCall::MemberSwitchNow { name: "seat".into() }), Err(BoardError::Refused(_))));
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        assert!(matches!(e.start(), Err(BoardError::Refused(_))));
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
        assert!(matches!(e.call(switch_call(true, false)), Err(BoardError::Refused(_))));
        assert_eq!(ledger.switch_of(e.seat).unwrap().as_ref(), Some(&pending));
        assert_eq!(e.member().model, None);
        assert_eq!(handover_count(&e), 0);
        assert!(e.launches().is_empty());

        // Real public `MemberSwitchNow` re-probes the dead tree off-turn, clears `EndUnconfirmed`,
        // and commits the pending switch cleanly (without calling internal `end_leftovers`).
        let reply = e.call(BoardCall::MemberSwitchNow { name: "seat".into() }).unwrap();
        assert!(
            matches!(reply, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::HandoverQueued), .. }),
            "{reply:?}"
        );
        e.passes();
        assert!(ledger.switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.member().model.as_deref(), Some("m-next"));
        assert_eq!(handover_count(&e), 1);
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
    }

    #[tokio::test]
    async fn sw01_member_switch_now_call_reaps_real_child_before_replace_observed() {
        let e = Ends::new(MemberRole::Counsel);
        let (pane, child) = e.tree(e.key).await;
        e.live(e.key, |live| live.telling.status(0, Some(ProgramState::Working)));

        let deferred = e.call(switch_call(false, true)).unwrap();
        assert!(
            matches!(deferred, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Deferred), .. }),
            "{deferred:?}"
        );
        let saw_dead = prove_child_dead_before_launch(&e, &pane, &child);

        let reply = e.call(BoardCall::MemberSwitchNow { name: "seat".into() }).unwrap();
        assert!(
            matches!(reply, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Spawned), .. }),
            "{reply:?}"
        );
        assert!(saw_dead.load(Ordering::SeqCst), "replacement launch hook never ran");
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));
        assert_eq!(e.member().model.as_deref(), Some("m-next"));
        assert!(e.rt.board.ledger().switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
    }

    #[tokio::test]
    async fn sw01_member_switch_now_call_unconfirmed_keeps_pending_and_blocks_replace_injected() {
        let e = Ends::new(MemberRole::Counsel);
        let ledger = e.rt.board.ledger();
        let (pane, child) = e.tree(e.key).await;
        e.live(e.key, |live| live.telling.status(0, Some(ProgramState::Working)));
        e.queue(e.key, "waiting work");

        let deferred = e.call(switch_call(false, false)).unwrap();
        assert!(
            matches!(deferred, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Deferred), .. }),
            "{deferred:?}"
        );
        let pending = ledger.switch_of(e.seat).unwrap().expect("deferred switch saved");
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);

        let err = e.call(BoardCall::MemberSwitchNow { name: "seat".into() }).unwrap_err();
        assert_eq!(err.code(), "refused");
        assert!(err.to_string().contains(lifecycle::STOP_NOT_CONFIRMED), "{err}");
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));
        assert_eq!(ledger.switch_of(e.seat).unwrap().as_ref(), Some(&pending));
        assert_eq!(e.slot(e.key, |s| s.start_error.clone()).as_deref(), Some(lifecycle::STOP_NOT_CONFIRMED));
        assert_eq!(e.member().model, None);
        assert_eq!(handover_count(&e), 0);
        assert!(e.launches().is_empty());

        e.passes();
        assert_eq!(ledger.switch_of(e.seat).unwrap().as_ref(), Some(&pending));
        assert_eq!(e.member().model, None);
        assert_eq!(handover_count(&e), 0);
        assert!(e.launches().is_empty());

        // Real public `MemberStart` re-probes the dead tree off-turn, clears `EndUnconfirmed`,
        // commits the pending switch, and launches the replacement directly (never calling
        // internal `end_leftovers` or launching the old model).
        assert_eq!(e.start().unwrap(), None);
        assert!(ledger.switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.member().model.as_deref(), Some("m-next"));
        assert_eq!(handover_count(&e), 1);
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
    }

    #[tokio::test]
    async fn sw01_deferred_switch_when_at_rest_reaps_real_child_before_replace_observed() {
        let e = Ends::new(MemberRole::Counsel);
        let (pane, child) = e.tree(e.key).await;
        e.live(e.key, |live| live.telling.status(0, Some(ProgramState::Working)));

        let deferred = e.call(switch_call(false, true)).unwrap();
        assert!(
            matches!(deferred, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Deferred), .. }),
            "{deferred:?}"
        );
        // Terminal comes to rest; `switch_when_at_rest` retires the real child before replacing.
        e.live(e.key, |live| live.telling.status(0, Some(ProgramState::Idle)));
        let saw_dead = prove_child_dead_before_launch(&e, &pane, &child);

        e.rt.switch_when_at_rest(e.seat);
        assert!(saw_dead.load(Ordering::SeqCst), "replacement launch hook never ran");
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));
        assert_eq!(e.member().model.as_deref(), Some("m-next"));
        assert!(e.rt.board.ledger().switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
    }

    #[tokio::test]
    async fn sw01_deferred_switch_when_at_rest_unconfirmed_keeps_pending_and_blocks_replace_injected() {
        let e = Ends::new(MemberRole::Counsel);
        let ledger = e.rt.board.ledger();
        let (pane, child) = e.tree(e.key).await;
        e.live(e.key, |live| live.telling.status(0, Some(ProgramState::Working)));
        e.queue(e.key, "waiting work");

        let deferred = e.call(switch_call(false, false)).unwrap();
        assert!(
            matches!(deferred, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Deferred), .. }),
            "{deferred:?}"
        );
        let pending = ledger.switch_of(e.seat).unwrap().expect("deferred switch saved");
        e.live(e.key, |live| live.telling.status(0, Some(ProgramState::Idle)));
        inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);

        e.rt.switch_when_at_rest(e.seat);
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));
        // Deferred path must NEVER clear `switches` on unconfirmed stop.
        assert_eq!(ledger.switch_of(e.seat).unwrap().as_ref(), Some(&pending));
        assert_eq!(e.slot(e.key, |s| s.start_error.clone()).as_deref(), Some(lifecycle::STOP_NOT_CONFIRMED));
        assert_eq!(e.member().model, None);
        assert_eq!(handover_count(&e), 0);
        assert!(e.launches().is_empty());

        e.passes();
        assert_eq!(ledger.switch_of(e.seat).unwrap().as_ref(), Some(&pending));
        assert_eq!(e.member().model, None);
        assert_eq!(handover_count(&e), 0);
        assert!(e.launches().is_empty());

        // Real public `MemberStop` re-probes the standing seat's `EndUnconfirmed` tree off-turn,
        // confirms `all_ended == true`, clears `EndUnconfirmed`, and lets the pending switch
        // commit on the next pass (remaining stopped until explicit `MemberStart`).
        assert!(e.stop(), "MemberStop must confirm standing seat EndUnconfirmed stop");
        assert!(e.rt.start_blocked(e.key).is_none());
        e.passes();
        assert!(ledger.switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.member().model.as_deref(), Some("m-next"));
        assert_eq!(handover_count(&e), 1);
        assert!(e.launches().is_empty(), "stopped member must not launch until started");
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
    }

    #[tokio::test]
    async fn sw01_no_live_pane_lingering_child_reaped_before_replace_observed() {
        let e = Ends::new(MemberRole::Counsel);
        let (pane, child) = e.tree(e.key).await;
        // Clear `slot.live` so the slot is not live while the real process tree lingers in `programs.known`.
        e.slot(e.key, |slot| {
            slot.live = None;
        });
        let saw_dead = prove_child_dead_before_launch(&e, &pane, &child);

        // Seat already has a recorded conversation (`starts_unasked == true`), so `--fresh` spawns immediately.
        let reply = e.call(switch_call(true, true)).unwrap();
        assert!(
            matches!(reply, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Spawned), .. }),
            "{reply:?}"
        );
        assert!(saw_dead.load(Ordering::SeqCst), "replacement launch hook never ran");
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));
        assert_eq!(e.member().model.as_deref(), Some("m-next"));
        assert!(e.rt.board.ledger().switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
    }

    #[tokio::test]
    async fn sw01_no_live_pane_unconfirmed_leftover_keeps_pending_and_blocks_replace_injected() {
        let e = Ends::new(MemberRole::Counsel);
        let ledger = e.rt.board.ledger();
        let (pane, child) = e.tree(e.key).await;
        e.slot(e.key, |slot| {
            slot.live = None;
        });
        e.queue(e.key, "waiting work");
        // Inject an unconfirmed unknown leftover program alongside the real lingering child.
        e.rt.programs().unknown.push((e.seat, "unnamed-leftover".to_owned()));

        let err = e.call(switch_call(true, false)).unwrap_err();
        assert_eq!(err.code(), "refused");
        assert!(err.to_string().contains(lifecycle::STOP_NOT_CONFIRMED), "{err}");
        // The known lingering child was still reaped cleanly.
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));

        let pending = ledger.switch_of(e.seat).unwrap().expect("pending switch kept");
        assert_eq!(pending.model.as_deref(), Some("m-next"));
        assert!(e.slot(e.key, |s| s.ends_unconfirmed));
        assert_eq!(e.slot(e.key, |s| s.start_error.clone()).as_deref(), Some(lifecycle::STOP_NOT_CONFIRMED));
        assert_eq!(e.member().model, None);
        assert_eq!(handover_count(&e), 0);
        assert!(e.launches().is_empty());

        // Subsequent deliver() passes, retries, and `MemberChange` (`NB-1`) must refuse without
        // mutating runs, clearing `switches`, or starting a replacement.
        e.passes();
        assert!(matches!(e.call(BoardCall::MemberSwitchNow { name: "seat".into() }), Err(BoardError::Refused(_))));
        let change_err = e
            .call(BoardCall::MemberChange {
                name: "seat".into(),
                new_name: None,
                harness: "stand".into(),
                model: Some("m-other".into()),
                effort: None,
                read: None,
                args: Vec::new(),
            })
            .unwrap_err();
        assert!(
            matches!(change_err, BoardError::Refused(ref why) if why.contains(lifecycle::STOP_NOT_CONFIRMED)),
            "{change_err:?}"
        );
        assert_eq!(ledger.switch_of(e.seat).unwrap().as_ref(), Some(&pending));
        assert_eq!(e.member().model, None);
        assert_eq!(handover_count(&e), 0);
        assert!(e.launches().is_empty());

        // Once the unconfirmed leftover is confirmed gone, explicit MemberSwitchNow commits cleanly.
        e.rt.forget_program("unnamed-leftover");
        let reply = e.call(BoardCall::MemberSwitchNow { name: "seat".into() }).unwrap();
        assert!(
            matches!(reply, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::HandoverQueued), .. }),
            "{reply:?}"
        );
        assert!(ledger.switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.member().model.as_deref(), Some("m-next"));
        assert_eq!(handover_count(&e), 1);
        e.passes();
        assert_eq!(e.launches().len(), 1);
        e.started(e.key).assert_runs();
    }

    #[tokio::test]
    async fn sw01_counsel_switch_syncs_transcript_and_specs_and_leaves_peer_running_observed() {
        let e = Ends::new(MemberRole::Counsel);
        let ledger = e.rt.board.ledger();
        let peer = member_on(&e.rt, &e.project, "peer", MemberRole::Counsel, "stand", Some("m-peer"));
        let peer_run = e.pane(PaneKey::own(peer.id));
        let peer_state = Snapshot::of(&e.rt, peer_run.key);
        e.stand.records_say();
        let record = e.record_path(e.key);
        std::fs::write(
            &record,
            format!(
                "{}\nperson\t100\tAudit database connection pooling.\nagent\t200\tPool audit halfway done.\nperson\t300\tOK\n",
                e.conversation(e.key)
            ),
        )
        .unwrap();
        let specs_dir = Path::new(&e.project.dir).join(".specs");
        std::fs::create_dir_all(&specs_dir).unwrap();
        std::fs::write(
            specs_dir.join("registry.md"),
            "| ID | Title | Status | Progress |\n|---|---|---|---|\n| db-pool | DB Pool Audit | active | 1/2 |\n",
        )
        .unwrap();
        ledger.project_specs_set(e.project.id, Some(true), None).unwrap();

        let (pane, child) = e.tree(e.key).await;
        assert!(ledger.said_of(e.seat).unwrap().is_empty());

        let reply = e.call(switch_call(true, false)).unwrap();
        assert!(matches!(reply, BoardReply::MemberSwitched { .. }), "{reply:?}");
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));

        let body = ledger
            .messages_of(e.project.id)
            .unwrap()
            .into_iter()
            .filter(|m| m.kind == cf_proto::MessageKind::Handover && m.to == Party::Member(e.seat))
            .map(|m| m.body)
            .next_back()
            .expect("Counsel switch handover");
        assert_eq!(e.member().model.as_deref(), Some("m-next"));
        assert_eq!(ledger.member(peer.id).unwrap().unwrap(), peer);
        assert_kept(&peer_state, &Snapshot::of(&e.rt, peer_run.key));
        peer_run.assert_runs();
        assert!(body.contains("Audit database connection pooling."), "{body}");
        assert!(body.contains("followed by \"OK\""), "{body}");
        assert!(body.contains("Pool audit halfway done."), "{body}");
        assert!(body.contains("Registry: .specs/registry.md"), "{body}");
        assert!(body.contains("db-pool (active, 1/2): DB Pool Audit"), "{body}");
    }

    /// `BLKR-1`: Chief has no UI Stop button; prove Chief wedged in `StopState::EndUnconfirmed`
    /// after an unconfirmed protected person Switch recovers cleanly via real public calls:
    /// `MemberSwitchNow`, `MemberStart`, `MemberSwitch { now: true }`, and `ProjectClose`.
    #[tokio::test]
    async fn sw01_chief_end_unconfirmed_recovers_via_public_calls_without_stop_injected() {
        for via in ["switch_now", "start", "switch_replace", "project_close"] {
            let e = chief_scene();
            let ledger = e.rt.board.ledger();
            let (pane, child) = e.tree(e.key).await;
            e.queue(e.key, "chief work");
            inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);

            let err = e.call(switch_call_for("chief", "stand", Some("m-next"), true, false)).unwrap_err();
            assert!(err.to_string().contains(lifecycle::STOP_NOT_CONFIRMED), "{via}: {err}");
            pane.assert_ended();
            assert!(matches!(tree::end(&child), Ending::Nothing));
            assert!(e.slot(e.key, |s| s.stop_guard.as_ref().is_some_and(|g| g.state == StopState::EndUnconfirmed)));

            // Still unconfirmed while injection repeats: refused, pending switch preserved.
            inject_unconfirmed(&e.rt, &pane.id, pane.run_gen);
            let retry_err = match via {
                "switch_now" => e.call(BoardCall::MemberSwitchNow { name: "chief".into() }).unwrap_err(),
                "start" => e.call(BoardCall::MemberStart { name: "chief".into() }).unwrap_err(),
                "switch_replace" => e.call(switch_call_for("chief", "stand", Some("m-alt"), true, false)).unwrap_err(),
                _ => {
                    let BoardReply::ProjectClosed { all_ended, .. } = e.call(BoardCall::ProjectClose).unwrap() else {
                        panic!("expected ProjectClosed");
                    };
                    assert!(!all_ended, "{via}: must report all_ended=false while still unconfirmed");
                    BoardError::Refused(lifecycle::STOP_NOT_CONFIRMED.into())
                }
            };
            assert_eq!(retry_err.code(), "refused", "{via}: {retry_err}");
            assert!(ledger.switch_of(e.seat).unwrap().is_some(), "{via}: pending switch lost");
            assert!(e.launches().is_empty(), "{via}");

            // Now dead tree is confirmed on re-probe: public call recovers cleanly without `MemberStop`.
            match via {
                "switch_now" => {
                    let reply = e.call(BoardCall::MemberSwitchNow { name: "chief".into() }).unwrap();
                    assert!(
                        matches!(
                            reply,
                            BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::HandoverQueued), .. }
                        ),
                        "{via}: {reply:?}"
                    );
                    e.passes();
                    assert_eq!(e.member().model.as_deref(), Some("m-next"), "{via}");
                }
                "start" => {
                    let reply = e.call(BoardCall::MemberStart { name: "chief".into() }).unwrap();
                    assert!(matches!(reply, BoardReply::MemberStarted { failed: None, .. }), "{via}: {reply:?}");
                    assert_eq!(e.member().model.as_deref(), Some("m-next"), "{via}");
                }
                "switch_replace" => {
                    let reply = e.call(switch_call_for("chief", "stand", Some("m-alt"), true, false)).unwrap();
                    assert!(
                        matches!(
                            reply,
                            BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::HandoverQueued), .. }
                        ),
                        "{via}: {reply:?}"
                    );
                    e.passes();
                    assert_eq!(e.member().model.as_deref(), Some("m-alt"), "{via}");
                }
                _ => {
                    let BoardReply::ProjectClosed { all_ended, .. } = e.call(BoardCall::ProjectClose).unwrap() else {
                        panic!("expected ProjectClosed");
                    };
                    assert!(all_ended, "{via}: ProjectClose must re-probe Chief EndUnconfirmed and confirm");
                    assert!(e.rt.start_blocked(e.key).is_none(), "{via}");
                    e.call(BoardCall::ProjectResume).unwrap();
                    e.passes();
                    assert_eq!(e.member().model.as_deref(), Some("m-next"), "{via}");
                }
            }
            assert!(ledger.switch_of(e.seat).unwrap().is_none(), "{via}");
            assert_eq!(handover_count(&e), 1, "{via}");
            assert_eq!(e.launches().len(), 1, "{via}");
            e.started(e.key).assert_runs();
        }
    }

    /// `BLKR-2`: `MemberStop` -> `MemberStart` with a pending Switch and a preserved
    /// cut-turn `turns_under_way` marker must commit to the NEW harness without launching the old
    /// harness or wiping `turns_under_way`.
    #[tokio::test]
    async fn sw01_member_stop_then_start_with_pending_switch_preserves_cut_turn_and_never_launches_old_harness() {
        let mut e = Ends::new(MemberRole::Counsel);
        let plain = e.add_plain();
        let ledger = e.rt.board.ledger();
        let brief_id = e.queue(e.key, "Finish the schema migration.");
        let (pane, child) = e.tree(e.key).await;
        // Simulate Counsel mid-turn having read `brief_id`.
        e.live(e.key, |live| {
            live.telling.status(10, Some(ProgramState::Working));
            live.turn_began_ms = Some(EpochMs::from_raw(5_000));
            live.read_this_turn = Some(Brought { messages: vec![brief_id], brief: None, standing: None });
        });

        // Queue deferred Switch to `plain` while Counsel is working.
        let deferred = e.call(switch_call_for("seat", "plain", Some("m-new"), false, false)).unwrap();
        assert!(
            matches!(deferred, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Deferred), .. }),
            "{deferred:?}"
        );

        // Person stops Counsel mid-turn: records `CutBy::Person` in `turns_under_way`, detaches pane.
        assert!(e.stop());
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));
        let marker = ledger.turn_under_way(e.seat).unwrap();
        assert_eq!(marker, Some((5_000, Some(brief_id), text::CutBy::Person.code())));
        assert!(ledger.switch_of(e.seat).unwrap().is_some());
        assert_eq!(e.stand.launch_count(), 0);

        // Immediately call `MemberStart` before any `deliver()` pass ticks: must commit to `plain`,
        // preserve `turns_under_way` into handover, and NEVER launch old `"stand"`.
        assert_eq!(e.start().unwrap(), None);
        assert_eq!(e.stand.launch_count(), 0, "old harness must never be launched");
        assert_eq!(plain.launch_count(), 1, "new harness must launch once");
        assert!(ledger.switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.member().harness, "plain");
        assert_eq!(e.member().model.as_deref(), Some("m-new"));
        assert_eq!(ledger.turn_under_way(e.seat).unwrap(), None, "marker consumed into handover");

        let body = ledger
            .messages_of(e.project.id)
            .unwrap()
            .into_iter()
            .filter(|m| m.kind == cf_proto::MessageKind::Handover && m.to == Party::Member(e.seat))
            .map(|m| m.body)
            .next_back()
            .expect("handover written");
        assert!(body.contains("when the user stopped or closed it, and that turn was cut off"), "{body}");
        assert!(body.contains("Finish the schema migration."), "{body}");
        let live_id = e.slot(e.key, |s| {
            let live = s.live.as_ref().expect("new plain terminal started");
            assert_eq!(live.started_on.0, "plain");
            live.pane_id.clone()
        });
        let handle = e.rt.panes.get(&live_id).expect("plain pane registered");
        e.programs.lock().unwrap().push(handle.program().unwrap());
        assert!(handle.snapshot().alive);
    }

    /// `BLKR-2`: `ProjectClose` -> `ProjectResume` with a pending Switch must commit to
    /// the NEW harness without launching the old outgoing harness or wiping `turns_under_way`.
    #[tokio::test]
    async fn sw01_project_close_then_resume_with_pending_switch_never_launches_old_harness() {
        let mut e = Ends::new(MemberRole::Counsel);
        let plain = e.add_plain();
        let ledger = e.rt.board.ledger();
        // Keep background `"chief"` stopped so `e.stand.launch_count()` reflects `"seat"` alone.
        let chief_id = ledger.chief(e.project.id).unwrap().unwrap().id;
        ledger.member_set_stopped(chief_id, true).unwrap();
        let brief_id = e.queue(e.key, "Ship the release checklist.");
        let (pane, child) = e.tree(e.key).await;
        e.live(e.key, |live| {
            live.telling.status(10, Some(ProgramState::Working));
            live.turn_began_ms = Some(EpochMs::from_raw(6_000));
            live.read_this_turn = Some(Brought { messages: vec![brief_id], brief: None, standing: None });
        });

        let deferred = e.call(switch_call_for("seat", "plain", Some("m-new"), false, false)).unwrap();
        assert!(
            matches!(deferred, BoardReply::MemberSwitched { start: Some(cf_proto::SwitchStart::Deferred), .. }),
            "{deferred:?}"
        );

        let BoardReply::ProjectClosed { all_ended, .. } = e.call(BoardCall::ProjectClose).unwrap() else {
            panic!("expected ProjectClosed");
        };
        assert!(all_ended);
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));
        assert_eq!(ledger.turn_under_way(e.seat).unwrap(), Some((6_000, Some(brief_id), text::CutBy::Person.code())));

        // `ProjectResume` must NEVER launch old `"stand"` or wipe `turns_under_way`.
        let BoardReply::ProjectResumed { started, not_started, .. } = e.call(BoardCall::ProjectResume).unwrap() else {
            panic!("expected ProjectResumed");
        };
        assert!(!started.iter().any(|n| n == "seat"), "{started:?}");
        assert!(not_started.iter().any(|n| n.member == "seat" && n.why.contains("pending switch")), "{not_started:?}");
        assert_eq!(e.stand.launch_count(), 0, "ProjectResume must not launch old harness");
        assert_eq!(plain.launch_count(), 0, "switch commits via switch_when_at_rest");
        assert_eq!(ledger.turn_under_way(e.seat).unwrap(), Some((6_000, Some(brief_id), text::CutBy::Person.code())));

        // Delivery pass runs `switch_when_at_rest`, committing to `plain` with cut-turn handover.
        e.passes();
        assert_eq!(e.stand.launch_count(), 0, "old harness must never be launched");
        assert_eq!(plain.launch_count(), 1, "new harness must launch once");
        assert!(ledger.switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.member().harness, "plain");
        assert_eq!(e.member().model.as_deref(), Some("m-new"));
        let body = ledger
            .messages_of(e.project.id)
            .unwrap()
            .into_iter()
            .filter(|m| m.kind == cf_proto::MessageKind::Handover && m.to == Party::Member(e.seat))
            .map(|m| m.body)
            .next_back()
            .expect("handover written");
        assert!(body.contains("when the user stopped or closed it, and that turn was cut off"), "{body}");
        assert!(body.contains("Ship the release checklist."), "{body}");
        let live_id = e.slot(e.key, |s| {
            let live = s.live.as_ref().expect("new plain terminal started");
            assert_eq!(live.started_on.0, "plain");
            live.pane_id.clone()
        });
        let handle = e.rt.panes.get(&live_id).expect("plain pane registered");
        e.programs.lock().unwrap().push(handle.program().unwrap());
        assert!(handle.snapshot().alive);
    }

    /// `BLKR-2` & `NB-1`: while a `switches` row is pending with `slot.live.is_none()`,
    /// `start_for`, `start_as_new`, and `start_pane` must never launch the outgoing harness or
    /// touch `turns_under_way`; and `MemberChange` refuses when `person_switch.waiting == true`.
    #[tokio::test]
    async fn sw01_pending_switch_blocks_pre_switch_launches_and_member_change_while_stopping() {
        let mut e = Ends::new(MemberRole::Counsel);
        let plain = e.add_plain();
        let ledger = e.rt.board.ledger();
        let brief_id = e.queue(e.key, "Keep this brief.");
        ledger.turn_cut(e.seat, 7_000, Some(brief_id), text::CutBy::Host.code()).unwrap();
        let pending = cf_ledger::Switch {
            harness: "plain".into(),
            model: Some("m-new".into()),
            effort: None,
            model_name: None,
            asked_at_ms: NOW,

            skip_history: false,
        };
        ledger.switch_set(e.seat, &pending).unwrap();
        e.slot(e.key, |slot| {
            slot.live = None;
            slot.start_as_new = true;
        });

        let member = e.member();
        e.rt.start_for(e.key);
        e.rt.start_as_new(e.key);
        e.rt.start_pane(&member, e.key);
        assert_eq!(e.stand.launch_count(), 0, "old harness must never launch while switch is pending");
        assert_eq!(plain.launch_count(), 0);
        assert_eq!(ledger.turn_under_way(e.seat).unwrap(), Some((7_000, Some(brief_id), text::CutBy::Host.code())));

        // `NB-1`: `MemberChange` refuses while `person_switch.waiting == true` without clearing `switches`.
        e.slot(e.key, |slot| {
            slot.person_switch = Some(lifecycle::PersonSwitch {
                request: pending.clone(),
                run: None,
                had_terminal: true,
                live_cut: None,
                waiting: true,
            });
        });
        let err = e
            .call(BoardCall::MemberChange {
                name: "seat".into(),
                new_name: None,
                harness: "stand".into(),
                model: Some("m-other".into()),
                effort: None,
                read: None,
                args: Vec::new(),
            })
            .unwrap_err();
        assert!(matches!(err, BoardError::Refused(ref why) if why.contains(lifecycle::STILL_ENDING)), "{err:?}");
        assert_eq!(ledger.switch_of(e.seat).unwrap().as_ref(), Some(&pending));
        assert_eq!(e.member().model, None);
    }

    /// Regression proof for macOS CI `sw_a7_9` failure: once `end_person_switch` has proved the
    /// outgoing process tree gone (`Some(true)`), a concurrent off-turn waiter (`watch` ->
    /// `end_leftovers` -> `finish_tree`) momentarily holding `GuardedTree::result` must NEVER
    /// cause `persist_proof` (`try_lock`) to return `false` and demote the proven stop to
    /// `EndUnconfirmed` / `"its terminal did not confirm its stop"`.
    #[tokio::test]
    async fn sw01_person_switch_proven_stop_not_demoted_when_watcher_holds_tree_lock_observed() {
        let e = chief_scene();
        let ledger = e.rt.board.ledger();
        let (pane, child) = e.tree(e.key).await;
        let request = cf_ledger::Switch {
            harness: "stand".into(),
            model: Some("m-next".into()),
            effort: None,
            model_name: None,
            asked_at_ms: NOW,

            skip_history: false,
        };
        let member = e.member();
        let taken = {
            let _turn = e.rt.turn.lock().unwrap();
            match e.rt.take_person_switch(&member, request, true, lifecycle::ConvCheck::Unchecked, false).unwrap() {
                lifecycle::TakePersonSwitch::Taken(taken) => taken,
                lifecycle::TakePersonSwitch::Contended => panic!("unexpected contention"),
            }
        };

        // Run the real off-turn process-tree teardown to completion (`*tree.result = Some(true)`).
        let outcome = e.rt.end_person_switch(&taken);
        assert!(outcome.gone, "real child teardown must succeed");
        pane.assert_ended();
        assert!(matches!(tree::end(&child), Ending::Nothing));

        let tree = e.slot(e.key, |s| s.guarded_tree.clone()).expect("guarded tree retained before stop_guard_end");

        // Simulate `watch -> end_leftovers -> finish_tree` holding `tree.result` at the exact
        // instant `finish_person_switch` calls `stop_guard_end -> persist_proof` under `self.turn`.
        let (locked_tx, locked_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let reply = std::thread::scope(|scope| {
            let watcher = scope.spawn(move || {
                let guard = tree.result.lock().unwrap();
                assert_eq!(*guard, Some(true));
                locked_tx.send(()).unwrap();
                let _ = release_rx.recv_timeout(PATIENCE);
                drop(guard);
            });
            locked_rx.recv_timeout(PATIENCE).unwrap();
            let res = {
                let _turn = e.rt.turn.lock().unwrap();
                e.rt.finish_person_switch(*taken, outcome)
            };
            let _ = release_tx.send(());
            watcher.join().unwrap();
            res
        });

        let start = reply.expect("proven stop must never be demoted to EndUnconfirmed by watcher mutex contention");
        assert_eq!(start, Some(cf_proto::SwitchStart::HandoverQueued));
        assert!(ledger.switch_of(e.seat).unwrap().is_none());
        assert_eq!(e.member().model.as_deref(), Some("m-next"));
        assert!(e.rt.start_blocked(e.key).is_none());
        assert_eq!(handover_count(&e), 1);
    }
}
