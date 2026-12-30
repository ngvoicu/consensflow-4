//! Tasks: written, given, edited, finished, accepted, reworked, cancelled and deleted. A move of a held
//! or an exhausted task is in `board/held_assignment.rs` and `board/exhausted_assignment.rs`.

use super::*;

impl BoardRuntime {
    /// `Show`, and every `Task*` call.
    pub(super) fn task_call(
        self: &Arc<Self>,
        on: &OnProject<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let task = |t| self.task_reply(&t);
        match call {
            // What changed of the team is told with a coordinator's next read alone (`BFR-08`):
            // looking at the board takes nothing of it.
            BoardCall::Show { tasks } => {
                let mut board = self.view(project, caller)?;
                if let Some(filter) = tasks {
                    board.tasks.retain(|t| cf_engine::task_matches_filter(t.state, filter));
                }
                Ok(BoardReply::Board { board })
            }
            BoardCall::TaskNew { .. } => self.task_new(on, call),
            BoardCall::TaskAssign { task_id, member, role, tier } => {
                if caller != &Caller::Person {
                    return Err(BoardError::NotAllowed("only the person may reassign tasks".into()));
                }
                let id = Self::task_id(&task_id)?;
                if changes.held.is_none() && changes.exhausted.is_none() && member.is_none() {
                    return task(board.assign_routed(caller, project, id, role, tier)?);
                }
                let target = board.assignment_target(caller, project, id, member.as_deref(), role, tier)?;
                match (changes.held.as_mut(), changes.exhausted.as_mut()) {
                    (Some(ask), _) => self.assign_held(caller, project, id, &target, ask),
                    (_, Some(ask)) => self.assign_exhausted(caller, project, id, &target, ask),
                    (None, None) => task(self.assign(caller, project, id, &target)?),
                }
            }
            BoardCall::TaskEdit { task_id, brief, needs, checks } => {
                let need_ids = needs
                    .map(|needs| needs.iter().map(|t| Self::task_id(t)).collect::<Result<Vec<_>, _>>())
                    .transpose()?;
                let check_ids = checks
                    .map(|checks| {
                        checks
                            .iter()
                            .map(|t| Self::task_id_no_echo(t, "check target task id"))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .transpose()?;
                let id = Self::task_id(&task_id)?;
                let edited = board.task_edit_with_checks(
                    caller,
                    project,
                    id,
                    brief.as_deref(),
                    need_ids.as_deref(),
                    check_ids.as_deref(),
                )?;
                // A task in line its edit let go may have been given: its terminal comes up.
                self.wake.notify_one();
                task(edited)
            }
            BoardCall::TaskShow { task_id } => self.task_show(on, task_id.as_deref()),
            BoardCall::TaskAccept { task_id, outcome } => {
                let tid = Self::task_id(&task_id)?;
                let assignee = board.ledger().task(tid)?.and_then(|t| t.assignee);
                let reply = self.accept_with_outcome(caller, project, tid, outcome)?;
                if let Some(assignee_id) = assignee {
                    if board.ledger().member(assignee_id)?.is_some_and(|m| !m.standing()) {
                        changes.desktop_revocations.push(self.desktop.fence_member(
                            assignee_id,
                            Some(tid),
                            "task accepted",
                        ));
                    }
                }
                Ok(reply)
            }
            BoardCall::TaskRework { task_id, note } => {
                task(board.rework(caller, project, Self::task_id(&task_id)?, &note)?)
            }
            BoardCall::TaskCancel { task_id, reason } => {
                let id = Self::task_id(&task_id)?;
                // Capture the active conversation before cancellation archives it.
                let pre_conv = board
                    .ledger()
                    .task(id)?
                    .filter(|t| t.project_id == project.id)
                    .and_then(|t| t.assignee)
                    .and_then(|member| self.active_copy(PaneKey { member, task: Some(id) }));
                let cancelled = board.task_cancel(caller, project, id, reason.as_deref())?;
                self.browser.remove_login_requesters_for_task(project.id, id);
                if let Some(rev) = self.cancelled_terminal_ended(project, &cancelled, pre_conv)? {
                    changes.desktop_revocations.push(rev);
                }
                self.wake.notify_one();
                let mut task = board.task_view(&cancelled)?;
                task.checks.clear();
                Ok(BoardReply::TaskCancelled { task })
            }
            BoardCall::TaskDelete { task_id } => {
                let id = Self::task_id(&task_id)?;
                let deleted_label = board.task_delete(caller, project, id)?;
                self.browser.remove_login_requesters_for_task(project.id, id);
                let stale_keys: Vec<PaneKey> = self
                    .slots()
                    .iter()
                    .filter(|(key, slot)| key.task == Some(id) && slot.live.is_none())
                    .map(|(key, _)| *key)
                    .collect();
                for key in stale_keys {
                    self.forget_slot(key);
                }
                Ok(BoardReply::TasksDeleted { deleted: vec![deleted_label], kept: Vec::new() })
            }
            BoardCall::TasksDeleteFinished => {
                let (deleted_ids, kept) = board.tasks_delete_finished(caller, project)?;
                for tid in &deleted_ids {
                    self.browser.remove_login_requesters_for_task(project.id, *tid);
                }
                if !deleted_ids.is_empty() {
                    let id_set: HashSet<i64> = deleted_ids.iter().copied().collect();
                    let stale_keys: Vec<PaneKey> = self
                        .slots()
                        .iter()
                        .filter(|(key, slot)| key.task.is_some_and(|t| id_set.contains(&t)) && slot.live.is_none())
                        .map(|(key, _)| *key)
                        .collect();
                    for key in stale_keys {
                        self.forget_slot(key);
                    }
                }
                let deleted = deleted_ids.into_iter().map(cf_proto::board::task_label).collect();
                Ok(BoardReply::TasksDeleted { deleted, kept })
            }
            BoardCall::TaskFinish { task_id, result, outcome, memory } => {
                self.task_finish(on, task_id.as_deref(), &result, outcome, memory.as_ref())
            }
            _ => Err(misrouted("task")),
        }
    }

    /// A task as any call but `task show` gives it.
    pub(super) fn task_reply(&self, task: &cf_ledger::Task) -> Result<BoardReply, BoardError> {
        let mut view = self.board.task_view(task)?;
        view.checks.clear();
        Ok(BoardReply::Task { task: view })
    }

    /// Writes a task: given to a member, by role and tier or after another task, or to nobody yet.
    fn task_new(&self, on: &OnProject<'_>, call: BoardCall) -> Result<BoardReply, BoardError> {
        let BoardCall::TaskNew { title, brief, assignee, tier, role, needs, after, checks, specs, blind } = call else {
            return Err(misrouted("new task"));
        };
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let task = |t| self.task_reply(&t);
        if let Some(role) = role {
            cf_engine::require_selectable_role(role)?;
        }
        let need_ids: Vec<i64> =
            needs.unwrap_or_default().iter().map(|t| Self::task_id(t)).collect::<Result<_, _>>()?;
        let check_ids: Vec<i64> = checks
            .unwrap_or_default()
            .iter()
            .map(|t| Self::task_id_no_echo(t, "check target task id"))
            .collect::<Result<_, _>>()?;
        let specs: Vec<_> = specs.iter().flatten().map(String::as_str).collect();
        let opts = cf_engine::TaskNewOptions { needs: &need_ids, checks: &check_ids, specs: &specs, blind };
        if let Some(prev_label) = after {
            if assignee.is_some() || tier.is_some() {
                // Said in no channel's own words: an MCP caller has no `--` flags (`T-415`).
                return Err(refused("use after alone (with optional role and needs), not together with to or tier"));
            }
            let prev_id = Self::task_id(&prev_label)?;
            let given = board.task_new_after_with_options(caller, project, &title, &brief, prev_id, role, opts)?;
            return task(given);
        }
        match (assignee, tier) {
            (Some(_), Some(_)) => Err(refused("specify either a member (to) or a tier, not both")),
            // Written and given in one change, optionally selecting one of the member's roles (`ARCH-21`).
            (Some(member), None) => {
                if blind {
                    if let Some(target) = board.ledger().member_by_name(project.id, &member)? {
                        if self.member_names_a_conversation(&target) {
                            return Err(refused(format!(
                                "cannot assign a blind task to @{}: its harness arguments specify a \
                                 conversation or resume flag",
                                target.name
                            )));
                        }
                    }
                }
                let given = board.task_new_given_with_options(caller, project, &title, &brief, &member, role, opts)?;
                task(given)
            }
            // The board picks the member: by role and tier (defaulting role to worker).
            (None, Some(tier)) => {
                let given = board.task_new_routed_with_options(
                    caller,
                    project,
                    &title,
                    &brief,
                    role.unwrap_or_default(),
                    Some(tier),
                    opts,
                )?;
                task(given)
            }
            // A role alone can resolve to its only configured tier.
            (None, None) => {
                let given = if let Some(role) = role {
                    board.task_new_routed_with_options(caller, project, &title, &brief, role, None, opts)?
                } else {
                    board.task_new_with_options(caller, project, &title, &brief, opts)?
                };
                task(given)
            }
        }
    }

    /// The task named, or the caller's own.
    fn task_show(&self, on: &OnProject<'_>, task_id: Option<&str>) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        // `task show`'s alone: who owns the task, and whether its caller does, so that the next
        // step it may take is said (`BCC-04`). `checks` (IDs only) are kept ONLY for the person
        // and the Chief.
        let shown = |t| -> Result<BoardReply, BoardError> {
            let mut view = board.task_view(&t)?;
            if !views::may_see_checks(caller) {
                view.checks.clear();
            }
            let owner = board.owner_of(&t)?;
            view.owner = Some(board.party_name(owner)?);
            view.caller_owns = owner == caller.party();
            Ok(BoardReply::Task { task: view })
        };
        if let Some(own_blind) = board.blind_caller_task(caller)? {
            if task_id.is_some_and(|raw| parse_label('T', raw) != Some(own_blind.id)) {
                return Err(BoardError::NotAllowed(BLIND_DENIED.to_owned()));
            }
            return Ok(BoardReply::Task { task: board.blind_task_view(&own_blind)? });
        }
        let Some(task_id) = task_id else {
            return match caller {
                // With none named, a member's own.
                Caller::Member(member) => shown(board.task_of(member)?),
                Caller::Person => Err(refused("name the task (T-<n>)")),
            };
        };
        let id = Self::task_id(task_id)?;
        // Whoever reads the project's log finds a deleted task's messages by its id there.
        let reads_the_log = match caller {
            Caller::Person => true,
            Caller::Member(member) => member.role.is_counsel(),
        };
        let found = board.ledger().task(id)?.filter(|t| t.project_id == project.id).ok_or_else(|| {
            BoardError::NotFound(if reads_the_log {
                format!(
                    "{task_id} is not on this board (if deleted, its messages are still in the \
                     project's message log: read it by task {task_id})"
                )
            } else {
                format!("{task_id} is not on this board (if deleted, search history for \"{task_id}\" and read by message_id)")
            })
        })?;
        shown(found)
    }

    fn task_finish(
        &self,
        on: &OnProject<'_>,
        task_id: Option<&str>,
        result: &str,
        outcome: Option<cf_proto::TaskOutcome>,
        memory: Option<&cf_proto::MemoryContribution>,
    ) -> Result<BoardReply, BoardError> {
        let caller = on.caller;
        let board = &self.board;
        if let Some(raw) = memory.and_then(|m| m.supersedes.as_deref()) {
            Self::memory_handle_no_echo(raw)?;
        }
        let id = task_id.map(Self::task_id).transpose()?;
        match board.task_finish_with_memory(caller, id, result, outcome, memory) {
            Ok(done) => {
                // A result: its member got over any harness errors in a row.
                if let Caller::Member(member) = caller {
                    self.error_streaks.clear(member.id);
                }
                // A Chief or a Counsel that finished its work on a fresh
                // conversation is shown to be well on it.
                if let Caller::Member(member) = caller {
                    if member.standing() {
                        let key = self.key_of_caller(member);
                        if let Some(slot) = self.slots().get_mut(&key) {
                            slot.fresh_proven();
                        }
                    }
                }
                // Persisted `--blind` (`B2` / T-1500): return strictly the neutral
                // `blind_task_view` BEFORE building a full `TaskView` and BEFORE
                // serializing `operation_receipts` so neither the raw reply, stored
                // receipt, nor `op_id` replay ever exposes `needs`,
                // `checks`, `refusal`, `outcome`, or `result`.
                if done.blind == Some(true) {
                    return Ok(BoardReply::Task { task: board.blind_task_view(&done)? });
                }
                self.task_reply(&done)
            }
            Err(err @ BoardError::UnreadBeforeFinish(_)) => {
                if let Caller::Member(member) = caller {
                    let key = self.key_of_caller(member);
                    if let Some(live) = self.slots().get_mut(&key).and_then(|s| s.live.as_mut()) {
                        live.read_this_turn = None;
                    }
                }
                Err(err)
            }
            Err(err) => Err(err),
        }
    }

    /// A cancelled task's terminal is over: its handoff, grant, pane and slot (with any quota
    /// wait of the pane's) are gone, and what it said is copied before its launch folder is
    /// removed. The member retains its account cooldown.
    fn cancelled_terminal_ended(
        self: &Arc<Self>,
        project: &Project,
        cancelled: &cf_ledger::Task,
        pre_conv: Option<Arc<said::Pending>>,
    ) -> Result<Option<crate::lease::DesktopRevocation>, BoardError> {
        let board = &self.board;
        let Some(assignee_id) = cancelled.assignee else {
            return Ok(None);
        };
        let now = board.now();
        let desktop_rev = self.desktop.fence_member(assignee_id, Some(cancelled.id), "task cancelled");
        warn_err("revoke_grant_cancel", board.ledger().run_grant_revoke_for(assignee_id, Some(cancelled.id), now));
        let key = PaneKey { member: assignee_id, task: Some(cancelled.id) };
        let member = board.ledger().member(assignee_id).ok().flatten();
        let own_dir = || member.as_ref().map(|m| self.launch_dir(project, m, key));
        // A terminal the host holds is ended. One with no slot (in line behind its member's other
        // task, not read yet, or run before the host started again) has no pane to end: ending
        // one would end its member's turn under way in another. What it said is copied all the
        // same, and the launch folder it ran in removed: found as its start found it, an agy task
        // that took up an earlier task's conversation in that task's.
        let ran_in = || {
            let kept = pre_conv.as_ref().map(|conv| conv.of.name.as_str());
            member.as_ref().map(|m| self.launch_dir_for_start(project, m, key, kept))
        };
        let cleanup = if self.slots().contains_key(&key) {
            // The folder its pane ran in, read before the pane is ended: a task that took up an
            // earlier task's agy conversation ran in that task's.
            let live_dir = self.live_launch_dir(key);
            let gone = self.end_pane(key);
            self.forget_slot(key);
            if gone {
                live_dir.or_else(own_dir)
            } else {
                None
            }
        } else {
            ran_in()
        };
        if let Some(conv) = pre_conv {
            self.copy_scheduled(vec![conv], cleanup);
        } else if let Some(dir) = cleanup {
            self.remove_launch_dir_if_unused(&dir);
        }
        Ok(Some(desktop_rev))
    }

    fn assign(
        &self,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        member: &str,
    ) -> Result<cf_ledger::Task, BoardError> {
        let (task, member) = self.board.may_assign(caller, project, task_id, member)?;
        if task.blind == Some(true) && self.member_names_a_conversation(&member) {
            return Err(refused(format!(
                "cannot assign blind task {} to @{}: its harness arguments specify a conversation or resume flag",
                cf_proto::board::task_label(task.id),
                member.name
            )));
        }
        self.board.assigned(caller, &task, &member)
    }

    /// Whether the caller may accept the task it names comes first: one who may not is
    /// told so at once. Then the member's turn is waited for, before the board's own
    /// turn is taken: a member that is finishing its turn makes board calls of its own.
    pub(super) fn wait_to_accept(
        &self,
        caller: &Caller,
        project: Option<&str>,
        task_id: &str,
    ) -> Result<(), BoardError> {
        let in_project = self.project_for(caller, project)?;
        let task = self.board.may_accept(caller, &in_project, Self::task_id(task_id)?)?;
        self.wait_for_task_turn(self.key_of_task(&task), task_id)
    }

    /// Only a Working agent holds up acceptance. Blocked and Error can still be in
    /// the turn, and an open prompt can still have background jobs running.
    fn task_at_work(&self, key: PaneKey) -> bool {
        self.slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .is_some_and(|live| live.telling.is_working() && live.telling.at_work())
    }

    /// Waits, for a while, until the terminal of a task has ended its turn. A member reports its
    /// task from inside its turn, so whoever accepts at once arrives a moment before that turn
    /// is over. Only that terminal is waited for: its member's other tasks' go on as they are.
    fn wait_for_task_turn(&self, key: Option<PaneKey>, task_id: &str) -> Result<(), BoardError> {
        let Some(key) = key else {
            return Ok(());
        };
        let give_up = Instant::now() + ACCEPT_WAIT;
        while self.task_at_work(key) {
            if Instant::now() >= give_up {
                return Err(refused(format!(
                    "the team member that holds {task_id} is still working; accept it when its turn \
                     has ended"
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        Ok(())
    }

    /// Accepts a done task's result: the task is finished. The work is where its worker
    /// did it, in the project's folder: nothing there is changed, and nothing is merged.
    /// The terminal that was started for this task is ended with it; its member's other
    /// tasks' terminals go on.
    #[cfg(test)]
    pub(in crate::board) fn accept(
        self: &Arc<Self>,
        caller: &Caller,
        project: &Project,
        task_id: i64,
    ) -> Result<BoardReply, BoardError> {
        self.accept_with_outcome(caller, project, task_id, None)
    }

    fn accept_with_outcome(
        self: &Arc<Self>,
        caller: &Caller,
        project: &Project,
        task_id: i64,
        outcome: Option<cf_proto::TaskOutcome>,
    ) -> Result<BoardReply, BoardError> {
        let task = self.board.may_accept(caller, project, task_id)?;
        let label = cf_proto::board::task_label(task.id);
        let key = self.key_of_task(&task);
        // The agent may have begun another turn since wait_to_accept returned.
        if key.is_some_and(|key| self.task_at_work(key)) {
            return Err(refused(format!(
                "the team member that holds {label} is working again; accept it when its turn has ended"
            )));
        }
        // Capture the active worker task conversation before `accepted()` archives it (`A2-16`, `#9`).
        let pre_conv = key.filter(|k| k.task.is_some()).and_then(|k| self.active_copy(k));
        let finished = self.board.accepted_with_outcome(task.id, outcome)?;
        self.browser.remove_login_requesters_for_task(project.id, finished.id);
        // The task terminal ends with its task.
        if let Some(key) = key.filter(|key| key.task.is_some()) {
            // The folder its pane ran in, read before the pane is ended: a task that took up an
            // earlier task's agy conversation ran in that task's.
            let live_dir = self.live_launch_dir(key);
            // No new terminal is started for the task meanwhile: that is a change of the
            // board, and this call holds the board's turn.
            let gone = self.end_pane(key);
            // The task is held no longer: its terminal (and any ended pane buffer) is forgotten,
            // and a start that failed for it is not held against its member.
            self.forget_slot(key);
            // Schedule off-turn copy BEFORE deleting the task's launch dir so exports beside it
            // (e.g. Devin) are preserved for Worker History (`A2-16`, `#9`).
            let cleanup = if gone {
                live_dir.or_else(|| {
                    self.board
                        .ledger()
                        .member(key.member)
                        .ok()
                        .flatten()
                        .map(|member| self.launch_dir(project, &member, key))
                })
            } else {
                None
            };
            if let Some(conv) = pre_conv {
                self.copy_scheduled(vec![conv], cleanup);
            } else if let Some(dir) = cleanup {
                self.remove_launch_dir_if_unused(&dir);
            }
        }
        let mut view = self.board.task_view(&finished)?;
        view.checks.clear();
        Ok(BoardReply::Accept { task: view })
    }

    pub(in crate::board) fn task_id(text: &str) -> Result<i64, BoardError> {
        parse_label('T', text).ok_or_else(|| BoardError::NotFound(format!("{text:?} does not name a task (T-<n>)")))
    }

    pub(super) fn task_id_no_echo(text: &str, what: &str) -> Result<i64, BoardError> {
        parse_label('T', text).ok_or_else(|| refused(format!("invalid {what} (expected T-<n>)")))
    }
}
