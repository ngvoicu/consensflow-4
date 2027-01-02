//! The board's copy of each conversation: what was said in it, copied from its harness's own
//! record, and its name where the harness names it itself, read in its log or record or found
//! among the sessions it keeps on disk (`A2-16`).
use super::*;

/// What a coordinator said is copied as its turn ends, and once more this much later: a harness
/// may write the turn's last words to its record after it says the turn ended.
const SAID_COPY_AGAIN: Duration = Duration::from_secs(3);

#[derive(PartialEq, Eq)]
struct Launch {
    key: PaneKey,
    of_task: Option<i64>,
    harness: String,
    pane: String,
    grant: String,
    launch_dir: PathBuf,
    owner: said::Owner,
}

/// One turn's log and export can race to name their session. The next turn
/// can inherit just the outstanding first export, never a chain of turns.
pub(super) struct LogName {
    launch: Arc<Launch>,
    generation: u64,
    learned: std::sync::OnceLock<Arc<said::Pending>>,
    // Same-turn log readers can wait for a capture, including a retry.
    export: Mutex<std::sync::Weak<said::Snapshot>>,
    // A turn start holds board locks. Take only an already captured first
    // export, without waiting on the file reader or inheriting a later retry.
    first: std::sync::OnceLock<std::sync::Weak<said::Snapshot>>,
    previous: Option<Arc<said::Snapshot>>,
}

/// Whether `key`'s terminal may still run on `harness`: a task's goes on there whatever its member
/// was changed to since, for as long as its run is granted.
fn may_run_on(member: &Member, key: PaneKey, harness: &str) -> bool {
    key.task.is_some() || member.harness == harness
}

struct Naming {
    launch: Arc<Launch>,
    generation: u64,
    runs: (Option<String>, Option<String>),
    named_in: NamedIn,
    dir: String,
    known: Option<Arc<said::Pending>>,
    log: Option<Arc<LogName>>,
}

impl Launch {
    fn granted(&self, ledger: &Ledger) -> Result<bool, cf_ledger::LedgerError> {
        Ok(ledger.run_grant_lookup(&self.grant)?.is_some_and(|run| {
            run.member_id == self.key.member && run.task_id == self.key.task && run.revoked_at_ms.is_none()
        }))
    }

    fn session_used(&self, rt: &BoardRuntime, generation: u64) -> Option<bool> {
        let slots = rt.slots();
        let live = slots.get(&self.key)?.live.as_ref()?;
        (live.pane_id == self.pane
            && live.grant == self.grant
            && live.refusal_seq == generation
            && live.launch_dir == self.launch_dir
            && !rt.closing.load(std::sync::atomic::Ordering::SeqCst))
        .then_some(live.session_used)
    }
}

impl BoardRuntime {
    /// Keep the member incarnation, task and conversation lifetime together from selection
    /// through both passes. Register before yielding the turn to a retirement or replacement.
    pub(super) fn active_copy(&self, key: PaneKey) -> Option<Arc<said::Pending>> {
        let ledger = self.board.ledger();
        ledger
            .atomic(|| -> Result<_, cf_ledger::LedgerError> {
                let Some(member) = ledger.member(key.member)?.filter(|m| !m.left) else { return Ok(None) };
                let Some((harness, name)) = ledger.conversation_of(key.member, key.task)? else { return Ok(None) };
                let began = ledger.conversation_began(key.member, key.task)?;
                Ok(Some(self.pending_copies.register(
                    said::Conversation::new(&member, harness, name, key.task),
                    began,
                    true,
                )))
            })
            .ok()
            .flatten()
    }

    /// Before members are changed to another harness, copies what was said in their tasks'
    /// conversations on the one they leave, off the turn: one that begins again there is started
    /// in the same launch folder, where the record of the conversation it left may be.
    pub(super) fn copy_before_leaving_harness(&self, caller: &Caller, project: Option<&str>, call: &BoardCall) {
        if *caller != Caller::Person {
            return;
        }
        let ledger = self.board.ledger();
        let changed = match call {
            BoardCall::MemberChange { name, harness, .. } => self
                .project_for(caller, project)
                .and_then(|project| Ok(ledger.member_by_name(project.id, name)?))
                .map(|member| member.map(|member| (member.id, vec![harness.clone()])).into_iter().collect()),
            _ => self.members_to_change(caller, project, call),
        };
        let mut left = Vec::new();
        for (member, to) in changed.unwrap_or_default() {
            for one in ledger.conversations_of_member(member).unwrap_or_default() {
                if one.task_id.is_some() && to.iter().any(|harness| *harness != one.harness) {
                    left.extend(self.active_copy(PaneKey { member, task: one.task_id }));
                }
            }
        }
        self.copy_said(&left);
    }

    /// Before a fork, copies what was just said in its source's standing terminals, off the turn: the
    /// Chief and the Consensus Coordinator of the new thread keep it in their history, and the hand-over
    /// of each standing member quotes its own. Gives the active specs its Chief is told of. Any other
    /// call copies nothing.
    pub(super) fn capture_for_fork(&self, caller: &Caller, project: Option<&str>, call: &BoardCall) -> Option<String> {
        if !matches!(call, BoardCall::ProjectThreadStart { fork: true, .. }) {
            return None;
        }
        let source = self.project_for(caller, project).ok().filter(|source| !source.archived)?;
        let mut standing = self.board.ledger().members(source.id).ok()?;
        standing.retain(Member::standing);
        let said: Vec<_> = standing
            .iter()
            .map(|member| PaneKey::own(member.id))
            .filter(|key| !self.holds_nothing_yet(*key))
            .filter_map(|key| self.active_copy(key))
            .collect();
        self.copy_said(&said);
        let chief = standing.iter().find(|member| member.role == MemberRole::Chief)?;
        self.active_specs_for_handover(chief.id)
    }

    /// Whether nothing was said yet in the conversation `key`'s terminal is in, by what [`left_unused`] goes by:
    /// that its harness has no record of it is then no gap. Looks on disk, so never with the board's turn held.
    fn holds_nothing_yet(&self, key: PaneKey) -> bool {
        let used = self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_none_or(|live| live.session_used);
        if used {
            return false;
        }
        let ledger = self.board.ledger();
        let Ok(Some((on, name))) = ledger.conversation_of(key.member, key.task) else { return false };
        let checked = self.check_conversation_off_turn(key).unwrap_or_default();
        left_unused(ledger, key.member, (&on, &name), used, &checked).unwrap_or(false)
    }

    pub(super) fn copy_standing_soon(self: &Arc<Self>, member_id: i64) {
        if let Some(copy) = self.active_copy(PaneKey::own(member_id)) {
            self.copy_scheduled(vec![copy], None);
        }
    }

    /// Copies what was said in each of `conversations` into the store, from each harness's own
    /// record ([`said::copy`]). It reads files, so never with the board's turn held: a history
    /// told (a call that only looks) copies first, and so do coordinator turn ends, Switches,
    /// and worker task accept/cancel/failover off-turn (`A2-16`, `#9`).
    pub(super) fn copy_said(&self, conversations: &[Arc<said::Pending>]) {
        let Some(folders) = crate::history::Folders::of(&self.cfg.env) else {
            return;
        };
        let ledger = self.board.ledger();
        for copy in conversations {
            let one = &copy.of;
            let Ok(Some((member, project))) = ledger.atomic(|| -> Result<_, cf_ledger::LedgerError> {
                let Some(member) = one.owner.member(ledger, one.member_id)? else { return Ok(None) };
                Ok(ledger.project(member.project_id)?.map(|project| (member, project)))
            }) else {
                continue;
            };
            let cwd =
                cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
            let harness = self.harnesses.get(one.harness.as_str()).cloned();
            let key = PaneKey { member: member.id, task: one.task_id };
            let launch_dir = self.launch_dir(&project, &member, key);
            warn_err(
                "said_copy",
                said::copy(ledger, harness.as_deref(), &folders.place(&cwd, Some(&launch_dir)), copy, self.board.now()),
            );
        }
    }

    /// Copy off-turn, immediately and again after the harness can flush. Keep a finished
    /// task's launch folder until the final pass for exports stored beside it.
    pub(super) fn copy_scheduled(
        self: &Arc<Self>,
        conversations: Vec<Arc<said::Pending>>,
        cleanup_dir: Option<PathBuf>,
    ) {
        self.copy_scheduled_waits(conversations, cleanup_dir, &[Duration::ZERO, SAID_COPY_AGAIN]);
    }

    /// Schedule only the delayed [`SAID_COPY_AGAIN`] follow-up flush after a synchronous
    /// off-turn [`Self::copy_said`] pass already ran before a Switch commit (`SW-01`/`SW-03`).
    pub(super) fn copy_again_later(self: &Arc<Self>, conversations: Vec<Arc<said::Pending>>) {
        self.copy_scheduled_waits(conversations, None, &[SAID_COPY_AGAIN]);
    }

    fn copy_scheduled_waits(
        self: &Arc<Self>,
        conversations: Vec<Arc<said::Pending>>,
        cleanup_dir: Option<PathBuf>,
        waits: &'static [Duration],
    ) {
        if conversations.is_empty() {
            // Called with the board's turn held (a task accepted or cancelled): no start meanwhile.
            if let Some(dir) = cleanup_dir {
                self.remove_launch_dir_if_unused(&dir);
            }
            return;
        }
        let runtime = Arc::clone(self);
        self.rt.spawn(async move {
            for &wait in waits {
                if !wait.is_zero() {
                    tokio::time::sleep(wait).await;
                }
                let (runtime, conversations) = (Arc::clone(&runtime), conversations.clone());
                let _ = tokio::task::spawn_blocking(move || runtime.copy_said(&conversations)).await;
            }
            if let Some(dir) = cleanup_dir {
                let _ = tokio::task::spawn_blocking(move || {
                    // Off the board's turn by now: taken, so that no start makes this folder
                    // between the look and the delete ([`BoardRuntime::remove_launch_dir_if_unused`]).
                    let _turn = runtime.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                    if conversations.iter().all(|c| c.of.owner.can_clean_launch(runtime.board.ledger(), c.of.member_id))
                    {
                        runtime.remove_launch_dir_if_unused(&dir);
                    }
                })
                .await;
            }
        });
    }

    /// Called with the board turn held. Carry the original launch and active session
    /// through both passes. A replacement pane must never lend its authority to a retry.
    pub(super) fn name_from_its_record_soon(
        self: &Arc<Self>,
        key: PaneKey,
        of_task: Option<i64>,
        harness: String,
        runs: (Option<String>, Option<String>),
        named_in: NamedIn,
    ) {
        let (pane, grant, generation, launch_dir) = {
            let slots = self.slots();
            let Some(live) = slots.get(&key).and_then(|slot| slot.live.as_ref()) else { return };
            if live.named_by_its_record.as_ref() != Some(&(of_task, harness.clone())) {
                return;
            }
            (live.pane_id.clone(), live.grant.clone(), live.refusal_seq, live.launch_dir.clone())
        };
        let ledger = self.board.ledger();
        let start = ledger.atomic(|| -> Result<_, cf_ledger::LedgerError> {
            let Some(member) = ledger.member(key.member)?.filter(|m| !m.left && may_run_on(m, key, &harness)) else {
                return Ok(None);
            };
            let Some(project) = ledger.project(member.project_id)? else { return Ok(None) };
            let launch =
                Arc::new(Launch { key, of_task, harness, pane, grant, launch_dir, owner: said::Owner::of(&member) });
            let mut work = Naming { launch, generation, runs, named_in, dir: project.dir, known: None, log: None };
            if !work.launch.granted(ledger)? {
                return Ok(None);
            }
            if let Some((on, name)) = ledger.conversation_of(key.member, of_task)? {
                let began = ledger.conversation_began(key.member, of_task)?;
                work.known = Some(self.pending_copies.register(
                    said::Conversation::new(&member, on, name, of_task),
                    began,
                    true,
                ));
            }
            Ok(Some(work))
        });
        let Ok(Some(mut work)) = start else { return };
        {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else { return };
            let old = slot.naming_log.upgrade().filter(|l| l.launch == work.launch && l.learned.get().is_none());
            let log = match old {
                Some(log) if named_in == NamedIn::Record && log.generation == generation => log,
                _ => {
                    let previous = old
                        .filter(|l| work.known.is_none() && l.generation.wrapping_add(1) == generation)
                        .and_then(|l| l.first.get()?.upgrade());
                    Arc::new(LogName {
                        launch: work.launch.clone(),
                        generation,
                        learned: Default::default(),
                        export: Mutex::default(),
                        first: Default::default(),
                        previous,
                    })
                }
            };
            slot.naming_log = Arc::downgrade(&log);
            work.log = Some(log);
        }
        let runtime = Arc::clone(self);
        self.rt.spawn(async move {
            for wait in [Duration::ZERO, SAID_COPY_AGAIN] {
                tokio::time::sleep(wait).await;
                let runtime = Arc::clone(&runtime);
                let Ok(next) = tokio::task::spawn_blocking(move || {
                    warn_err("record_conversation_set", runtime.name_from_its_record(&mut work));
                    work
                })
                .await
                else {
                    break;
                };
                work = next;
            }
        });
    }

    /// Read the original launch's log or export without board locks. The name and
    /// transcript must come from the same bytes, even if a later launch overwrites the file.
    fn name_from_its_record(self: &Arc<Self>, work: &mut Naming) -> Result<(), cf_ledger::LedgerError> {
        let ledger = self.board.ledger();
        let launch = &work.launch;
        let Some(member) = launch.owner.member(ledger, launch.key.member)? else { return Ok(()) };
        let (Some(harness), Some(folders)) =
            (self.harnesses.get(launch.harness.as_str()), crate::history::Folders::of(&self.cfg.env))
        else {
            return Ok(());
        };
        if let Some(copy) = &work.known {
            if ledger.session_boundary(member.id, &copy.of.harness, &copy.of.name)?.is_some() {
                self.copy_said(std::slice::from_ref(copy));
                return Ok(());
            }
        }
        let harness = harness.as_ref();
        let cwd = cf_base::paths::canonical(Path::new(&work.dir)).unwrap_or_else(|_| PathBuf::from(&work.dir));
        let place = folders.place(&cwd, Some(&launch.launch_dir));
        let mut snapshot = None;
        let name = match work.named_in {
            NamedIn::Log => crate::history::name_in_log(harness, &launch.launch_dir),
            NamedIn::Record => {
                let Ok(cf_harness::record::RecordAt::File(path)) = harness.record_at(&place, "") else { return Ok(()) };
                let read = || {
                    let bytes = crate::history::record_bytes(&path, &place, said::COPY_MOST).ok()?;
                    Some(said::Snapshot::export(bytes, self.board.now()))
                };
                // The log and export can arrive in either order. If the log wins,
                // read directly into the lifetime it registered. Otherwise let the
                // log publish this exact snapshot when it learns the name.
                let first = || {
                    let mut waiting =
                        work.log.as_ref().map(|l| l.export.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
                    if work.log.as_ref().is_some_and(|l| l.learned.get().is_some()) {
                        return None;
                    }
                    let snapshot = read()?;
                    if let (Some(slot), Some(log)) = (&mut waiting, &work.log) {
                        **slot = Arc::downgrade(&snapshot);
                        if launch.key.task.is_none() && work.known.is_none() {
                            let _ = log.first.set(slot.clone());
                        }
                    }
                    Some(snapshot)
                };
                snapshot = match &work.known {
                    Some(copy) if launch.key.task.is_none() && copy.of.harness == launch.harness => {
                        copy.capture(ledger, Some(harness), first)?
                    }
                    _ if launch.owner.member(ledger, member.id)?.is_some() => first(),
                    _ => None,
                };
                if snapshot.is_none() {
                    let Some(learned) = work.log.as_ref().and_then(|l| l.learned.get()) else { return Ok(()) };
                    snapshot = learned.capture(ledger, Some(harness), read)?;
                    work.known = Some(learned.clone());
                    work.log = None;
                }
                let Some(name) = snapshot.as_ref().and_then(|s| s.name(harness)) else { return Ok(()) };
                if launch.owner.member(ledger, member.id)?.is_none() {
                    return Ok(());
                }
                let log = crate::history::name_in_log(harness, &launch.launch_dir);
                // Even a detached launch can finish copying its own positively named
                // export. It has no authority to name the current session.
                if let Some(copy) = &work.known {
                    if copy.of.harness == launch.harness && copy.of.name == name {
                        if launch.key.task.is_none() {
                            if let Some(snapshot) = &snapshot {
                                copy.finish(ledger, Some(harness), snapshot)?;
                            }
                        }
                        return Ok(());
                    }
                }
                log.is_none_or(|current| current == name).then_some(name)
            }
        };
        let Some(name) = name else { return Ok(()) };
        if ledger.session_boundary(member.id, &launch.harness, &name)?.is_some() {
            return Ok(());
        }
        if work.known.as_ref().is_some_and(|c| c.of.name == name && c.of.harness == launch.harness) {
            return Ok(());
        }
        let Some(used) = launch.session_used(self, work.generation) else { return Ok(()) };
        if !launch.granted(ledger)? {
            return Ok(());
        }
        let checked = match &work.known {
            Some(old)
                if !used && old.of.harness == launch.harness && launch.owner.member(ledger, member.id)?.is_some() =>
            {
                lifecycle::ConvCheck::Checked(
                    old.of.name.clone(),
                    crate::history::record_exists(harness, &place, &old.of.name),
                )
            }
            _ => lifecycle::ConvCheck::Unchecked,
        };
        // Parse the prior turn's capture before taking any locks. Only an
        // authorized first registration can commit it, ahead of this turn's
        // snapshot. A different or absent export name yields no lines.
        let previous = work
            .log
            .as_ref()
            .filter(|_| work.known.is_none())
            .and_then(|log| log.previous.as_ref())
            .and_then(|s| s.parse(Some(harness), &name));
        // Acquire this gate before the turn. No file read or parse holds a board lock.
        let waiting = work
            .log
            .as_ref()
            .filter(|_| work.named_in == NamedIn::Log)
            .map(|l| l.export.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if let Some(slot) = &waiting {
            snapshot = slot.upgrade();
        }
        let turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let Some(used) = launch.session_used(self, work.generation) else { return Ok(()) };
        let key = launch.key;
        let change = ledger.atomic(|| -> Result<_, cf_ledger::LedgerError> {
            let Some(member) = launch.owner.member(ledger, key.member)? else { return Ok(None) };
            if !may_run_on(&member, key, &launch.harness) || !launch.granted(ledger)? {
                return Ok(None);
            }
            // Persisted `--blind` (`B2` / T-1500): NEVER adopt an externally discovered record
            // session name onto a blind task.
            if self.key_is_blind_task(launch.of_task) {
                return Ok(None);
            }
            let written = ledger.conversation_of(key.member, launch.of_task)?;
            let began = ledger.conversation_began(key.member, launch.of_task)?;
            let expected = work.known.as_ref().map(|c| (c.of.harness.clone(), c.of.name.clone()));
            if written != expected || began != work.known.as_ref().and_then(|c| c.began_at_ms) {
                return Ok(None);
            }
            let now = self.board.now();
            let left = conversation_left(written.as_ref(), (&launch.harness, &name));
            let unused = match &left {
                Some((on, was)) => left_unused(ledger, member.id, (on, was), used, &checked)?,
                None => false,
            };
            let runs = (work.runs.0.as_deref(), work.runs.1.as_deref());
            let archived = keep_the_conversation_left(
                ledger,
                &member,
                key,
                (&launch.harness, &name),
                written,
                began,
                runs,
                now,
                unused,
            )?;
            ledger.conversation_set(member.id, launch.of_task, &launch.harness, &name, now)?;
            ledger.conversation_launched(member.id, launch.of_task, runs.0, runs.1, now)?;
            let of = said::Conversation::new(&member, launch.harness.clone(), name.clone(), launch.of_task);
            if let Some(previous) = &previous {
                previous.save(ledger, &of)?;
            }
            let first = snapshot.as_ref().filter(|_| key.task.is_none());
            let new = self.pending_copies.register_with(of, Some(now), true, first);
            Ok(Some((left.is_some(), archived.is_some(), new)))
        })?;
        let Some((switched, archived, new)) = change else { return Ok(()) };
        if work.named_in == NamedIn::Log {
            if let Some(log) = &work.log {
                let _ = log.learned.set(new.clone());
            }
        }
        drop(waiting);
        work.log = None;
        let old = work.known.replace(new.clone());
        if switched {
            self.on_session_switched(key, &name);
            self.announce(member.id);
            self.wake.notify_one();
        } else {
            // Written down after its pane was told the team: a start on it again has seen that
            // team (`BCC-05`).
            self.told_kept(key);
        }
        drop(turn);
        if let Some(copy) = old.filter(|_| archived) {
            if work.named_in == NamedIn::Log {
                self.copy_said(&[copy]);
            } else {
                self.copy_scheduled(vec![copy], None);
            }
        }
        if let Some(snapshot) = snapshot.filter(|_| key.task.is_none()) {
            new.finish(ledger, Some(harness), &snapshot)?;
        }
        Ok(())
    }

    /// Whether `harness` names its own session in a way the host can find, read-only, on disk
    /// ([`cf_harness::Harness::session_scan`]).
    pub(super) fn scans_sessions(&self, harness: &str) -> bool {
        self.harnesses.get(harness).is_some_and(|h| h.session_scan().is_some())
    }

    /// Finds the session an unnamed terminal's harness began on its own
    /// ([`BoardRuntime::discover_session`]), off the board's own work: a moment from now, and
    /// twice more a little later, until it is found.
    pub(super) fn discover_session_soon(
        self: &Arc<Self>,
        key: PaneKey,
        of_task: Option<i64>,
        harness: String,
        launched_at_ms: EpochMs,
        runs: (Option<String>, Option<String>),
    ) {
        let runtime = Arc::clone(self);
        self.rt.spawn(async move {
            for wait in [Duration::from_millis(400), Duration::from_millis(1_500), SAID_COPY_AGAIN] {
                tokio::time::sleep(wait).await;
                let (rt, harness, runs) = (Arc::clone(&runtime), harness.clone(), runs.clone());
                let captured = tokio::task::spawn_blocking(move || {
                    rt.discover_session(key, of_task, &harness, launched_at_ms, &runs)
                })
                .await
                .unwrap_or(false);
                if captured {
                    break;
                }
            }
        });
    }

    /// Best-effort read-only discovery of the session the terminal of `key` (launched at
    /// `launched_at_ms`) is in, where its harness names its own and the board has not heard the
    /// name: Codex started through a batch file, which has none of the board's hooks, or not
    /// prompted yet; Muse Code whose own settings name a file of hooks, which leaves the board's out.
    /// Whose a session is is the adapter's to say ([`cf_harness::scan::SessionOwner`]): by the
    /// folder it runs in, unsure while another unnamed terminal of the harness runs in the same
    /// folder (across all projects sharing that folder); or by the harness's process, exact
    /// anywhere on the host. A name heard from the agent, or from its hook, always wins. Says
    /// whether there is nothing more to look for.
    pub(super) fn discover_session(
        &self,
        key: PaneKey,
        of_task: Option<i64>,
        harness_id: &str,
        launched_at_ms: EpochMs,
        (model, effort): &(Option<String>, Option<String>),
    ) -> bool {
        use cf_harness::scan::SessionOwner;
        let ledger = self.board.ledger();
        let Ok(Some(member)) = ledger.member(key.member) else { return true };
        if !may_run_on(&member, key, harness_id) {
            return true;
        }
        if self.key_is_blind_task(of_task) {
            return true;
        }
        let Some(scan) = self.harnesses.get(harness_id).and_then(|h| h.session_scan()) else { return true };
        if ledger.conversation_of(member.id, of_task).ok().flatten().is_some() {
            return true;
        }
        let Ok(Some(project)) = ledger.project(member.project_id) else { return true };
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        // Who else may own a session found: the members of every project in this very folder
        // (several boards may share one), or anyone's on the host.
        let in_reach: Option<HashSet<i64>> = match scan.owner {
            SessionOwner::Cwd => {
                let Ok(boards) = self.boards_in_folder(&project.dir) else { return false };
                let mut members = HashSet::new();
                for other in &boards {
                    let Ok(of) = ledger.members(other.id) else { return false };
                    members.extend(of.into_iter().map(|m| m.id));
                }
                Some(members)
            }
            SessionOwner::Pid => None,
        };
        // Its pane and the other live terminals of the harness within reach, under `slots()`,
        // dropped before `programs()` or SQLite (canonical lock order, never nested).
        let (pane_id, others): (String, Vec<(PaneKey, Option<i64>)>) = {
            let slots = self.slots();
            let Some(live) = slots.get(&key).and_then(|s| s.live.as_ref()) else {
                return true;
            };
            if live.launched_at_ms != launched_at_ms {
                return true;
            }
            let others = slots
                .iter()
                .filter(|(other, _)| {
                    **other != key && in_reach.as_ref().is_none_or(|members| members.contains(&other.member))
                })
                .filter_map(|(other, slot)| {
                    let (task_id, harness) = slot.live.as_ref()?.named_by_the_agent.as_ref()?;
                    (harness == harness_id).then_some((*other, *task_id))
                })
                .collect();
            (live.pane_id.clone(), others)
        };
        let others_unnamed = others
            .iter()
            .any(|(other, task_id)| ledger.conversation_of(other.member, *task_id).ok().flatten().is_none());
        let owner = match scan.owner {
            SessionOwner::Cwd => crate::history::Owner::Cwd(&cwd),
            SessionOwner::Pid => crate::history::Owner::Pid(
                self.programs()
                    .known
                    .iter()
                    .find(|entry| entry.pane_id == pane_id)
                    .map(|entry| u64::from(entry.program.pid)),
            ),
        };
        let Some(folders) = crate::history::Folders::of(&self.cfg.env) else { return false };
        let Ok(known) = ledger.known_conversation_names(harness_id) else { return false };
        let Some(session_id) = crate::history::unclaimed_session(
            &scan,
            &folders.host_env(),
            owner,
            launched_at_ms.as_u64(),
            others_unnamed,
            &known,
        ) else {
            return false;
        };
        // Re-check under the transaction so an authoritative MCP/CLI/hook call always wins.
        let now = self.board.now();
        let saved = ledger.atomic(|| -> Result<bool, cf_ledger::LedgerError> {
            if ledger.conversation_of(member.id, of_task)?.is_some() {
                return Ok(false);
            }
            ledger.conversation_set(member.id, of_task, harness_id, &session_id, now)?;
            ledger.conversation_launched(member.id, of_task, model.as_deref(), effort.as_deref(), now)?;
            Ok(true)
        });
        if matches!(saved, Ok(true)) {
            let still_running = match self
                .slots()
                .get_mut(&key)
                .and_then(|s| s.live.as_mut())
                .filter(|l| l.launched_at_ms == launched_at_ms)
            {
                Some(live) => {
                    live.telling.session(&session_id);
                    true
                }
                None => false,
            };
            // Found after its pane was told the team: a start on it again has seen that team
            // (`BCC-05`).
            if still_running {
                self.told_kept(key);
            }
            return true;
        }
        ledger.conversation_of(member.id, of_task).ok().flatten().is_some()
    }
}
