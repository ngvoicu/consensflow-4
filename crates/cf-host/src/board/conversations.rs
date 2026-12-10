//! The board's copy of each conversation: what was said in it, copied from its harness's own
//! record, and its name where the harness names it itself, read in its log or record or found
//! among the sessions it keeps on disk (`A2-16`).
use super::*;

/// What a coordinator said is copied as its turn ends, and once more this much later: a harness
/// may write the turn's last words to its record after it says the turn ended.
const SAID_COPY_AGAIN: Duration = Duration::from_secs(3);

impl BoardRuntime {
    /// Copies what was said in each of `conversations` into the store, from each harness's own
    /// record ([`said::copy`]). It reads files, so never with the board's turn held: a history
    /// told (a call that only looks) copies first, and so do coordinator turn ends, Switches,
    /// and worker task accept/cancel/failover off-turn (`A2-16`, `#9`).
    pub(super) fn copy_said(&self, conversations: &[said::Conversation]) {
        let Some(folders) = crate::history::Folders::of(&self.cfg.env) else {
            return;
        };
        let ledger = self.board.ledger();
        for one in conversations {
            let Ok(Some(member)) = ledger.member(one.member_id) else { continue };
            let Ok(Some(project)) = ledger.project(member.project_id) else { continue };
            let cwd =
                cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
            let harness = self.harnesses.get(one.harness.as_str()).cloned();
            let key = PaneKey { member: member.id, task: one.task_id };
            let launch_dir = self.launch_dir(&project, &member, key);
            warn_err(
                "said_copy",
                said::copy(ledger, harness.as_deref(), &folders.place(&cwd, Some(&launch_dir)), one, self.board.now()),
            );
        }
    }

    /// [`BoardRuntime::copy_said`] off the board's own work: now, and once more a little later.
    pub(super) fn copy_said_soon(self: &Arc<Self>, conversations: Vec<said::Conversation>) {
        self.copy_said_soon_with_cleanup(conversations, None);
    }

    /// [`BoardRuntime::copy_said`] off the board's own work, optionally deleting a finished task's
    /// launch folder ONLY after the final copy completes so harnesses storing exports beside
    /// `launch_dir` (Devin) are captured first (`A2-16`, `#9`).
    pub(super) fn copy_said_soon_with_cleanup(
        self: &Arc<Self>,
        conversations: Vec<said::Conversation>,
        cleanup_dir: Option<PathBuf>,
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
            for wait in [Duration::ZERO, SAID_COPY_AGAIN] {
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
                    runtime.remove_launch_dir_if_unused(&dir);
                })
                .await;
            }
        });
    }

    /// A turn of a harness that names its conversation itself began, or ended
    /// ([`Named::FromItsRecord`]): the name is read in its log, or in its record, off the
    /// board's own work, now and once more a little later
    /// ([`BoardRuntime::name_from_its_record`]).
    pub(super) fn name_from_its_record_soon(
        self: &Arc<Self>,
        key: PaneKey,
        of_task: Option<i64>,
        harness: String,
        runs: (Option<String>, Option<String>),
        named_in: NamedIn,
    ) {
        let runtime = Arc::clone(self);
        self.rt.spawn(async move {
            for wait in [Duration::ZERO, SAID_COPY_AGAIN] {
                tokio::time::sleep(wait).await;
                let (runtime, harness, runs) = (Arc::clone(&runtime), harness.clone(), runs.clone());
                let _ = tokio::task::spawn_blocking(move || {
                    runtime.name_from_its_record(key, of_task, &harness, &runs, named_in);
                })
                .await;
            }
        });
    }

    /// The name of the conversation the terminal of `key` is in, read in the log its harness
    /// writes in the launch folder as a turn begins (the harness has taken a line in it: there
    /// is something to take up), or in the record its launch told the harness to keep as a turn
    /// ends; written down where it is not the one written already: the first turn of a new
    /// conversation, or one begun anew in its terminal. With it, what that terminal was started
    /// on, as for a name heard from the agent. A Chief's or a lead's is copied as its turn ends.
    /// Not where the member has moved to another harness since. One begun anew (`/new`) keeps
    /// the one it left for its history, as [`BoardRuntime::keep_the_agents_session`] does, and
    /// copies what was said in it: read in the log, at once, before the harness's one record
    /// (Devin's export) is written again for the new one as its first turn ends.
    fn name_from_its_record(
        self: &Arc<Self>,
        key: PaneKey,
        of_task: Option<i64>,
        harness_id: &str,
        (model, effort): &(Option<String>, Option<String>),
        named_in: NamedIn,
    ) {
        let ledger = self.board.ledger();
        let Ok(Some(member)) = ledger.member(key.member) else { return };
        if member.harness != harness_id {
            return;
        }
        let Ok(Some(project)) = ledger.project(member.project_id) else { return };
        let (Some(harness), Some(folders)) =
            (self.harnesses.get(harness_id), crate::history::Folders::of(&self.cfg.env))
        else {
            return;
        };
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let launch_dir = self.launch_dir(&project, &member, key);
        let name = match named_in {
            NamedIn::Log => crate::history::name_in_log(harness.as_ref(), &launch_dir),
            NamedIn::Record => {
                crate::history::name_in_record(harness.as_ref(), &folders.place(&cwd, Some(&launch_dir)))
            }
        };
        let Some(name) = name else {
            return;
        };
        let written = ledger.conversation_of(member.id, of_task).ok().flatten();
        if written.as_ref().is_none_or(|(on, was)| on != harness_id || *was != name) {
            // Whether the session it leaves was used in its terminal (a terminal that is gone:
            // taken for used), and, where it was not, what is on disk of it, looked at here,
            // off the board's turn.
            let session_used =
                self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_none_or(|live| live.session_used);
            let checked = if !session_used && conversation_left(written.as_ref(), (harness_id, &name)).is_some() {
                lifecycle::ConvCheck::from(self.check_conversation_off_turn(key))
            } else {
                lifecycle::ConvCheck::Unchecked
            };
            let now = self.board.now();
            type Kept = (Option<(String, String)>, Option<(String, String)>);
            let kept = ledger.atomic(|| -> Result<Kept, cf_ledger::LedgerError> {
                let written = ledger.conversation_of(member.id, of_task)?;
                let began_at_ms = ledger.conversation_began(member.id, of_task)?;
                let left = conversation_left(written.as_ref(), (harness_id, &name));
                let unused = match &left {
                    Some((on, was)) => left_unused(ledger, member.id, (on, was), session_used, &checked)?,
                    None => false,
                };
                let archived = keep_the_conversation_left(
                    ledger,
                    &member,
                    key,
                    (harness_id, &name),
                    written,
                    began_at_ms,
                    (model.as_deref(), effort.as_deref()),
                    now,
                    unused,
                )?;
                ledger.conversation_set(member.id, of_task, harness_id, &name, now)?;
                ledger.conversation_launched(member.id, of_task, model.as_deref(), effort.as_deref(), now)?;
                Ok((left, archived))
            });
            match kept {
                Ok((left, archived)) => {
                    if let Some((on, was)) = archived {
                        let conversation =
                            said::Conversation { member_id: member.id, harness: on, name: was, task_id: None };
                        if named_in == NamedIn::Log {
                            self.copy_said(&[conversation]);
                        } else {
                            self.copy_said_soon(vec![conversation]);
                        }
                    }
                    if left.is_some() {
                        self.on_session_switched(key, &name);
                        self.announce(member.id);
                        // What waits for it may be told to its new session now.
                        self.wake.notify_one();
                    }
                }
                Err(err) => tracing::warn!(op = "record_conversation_set", error = %err, "board side-effect failed"),
            }
        }
        if key.task.is_none() && named_in == NamedIn::Record {
            self.copy_said(&[said::Conversation {
                member_id: member.id,
                harness: harness_id.to_owned(),
                name,
                task_id: None,
            }]);
        }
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
    /// name: Codex paused mid-turn before `-c notify` fires, or the person kept their own
    /// `notify`; Muse Code on Windows, where no `SessionStart` hook is added. Whose a session is
    /// is the adapter's to say ([`cf_harness::scan::SessionOwner`]): by the folder it runs in,
    /// unsure while another unnamed terminal of the harness runs in the same project; or by the
    /// harness's process, exact anywhere on the host. A name heard from the agent, or from its
    /// hook, always wins. Says whether there is nothing more to look for.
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
        if member.harness != harness_id {
            return true;
        }
        let Some(scan) = self.harnesses.get(harness_id).and_then(|h| h.session_scan()) else { return true };
        if ledger.conversation_of(member.id, of_task).ok().flatten().is_some() {
            return true;
        }
        let Ok(Some(project)) = ledger.project(member.project_id) else { return true };
        // Who else may own a session found: the project's members, or anyone's on the host.
        let in_reach: Option<HashSet<i64>> = match scan.owner {
            SessionOwner::Cwd => Some(ledger.members(project.id).unwrap_or_default().iter().map(|m| m.id).collect()),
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
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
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
            if let Some(live) =
                self.slots().get_mut(&key).and_then(|s| s.live.as_mut()).filter(|l| l.launched_at_ms == launched_at_ms)
            {
                live.telling.session(&session_id);
            }
            return true;
        }
        ledger.conversation_of(member.id, of_task).ok().flatten().is_some()
    }
}
