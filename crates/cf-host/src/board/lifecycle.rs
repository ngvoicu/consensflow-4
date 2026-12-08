use super::*;

/// Pre-checked conversation record status resolved outside `self.turn` (rules T1–T5).
#[derive(Debug, Clone)]
pub(super) enum ConvCheck {
    /// Not pre-checked (falls back to `record_exists` only if no candidate check was done).
    Unchecked,
    /// Pre-checked off-turn for `(conversation_name, exists_on_disk)`.
    Checked(String, bool),
    /// Skip resume and start a fresh conversation (`start_as_new` after an unresumable exit).
    ForceNew,
}

impl From<Option<(String, bool)>> for ConvCheck {
    fn from(value: Option<(String, bool)>) -> Self {
        match value {
            Some((name, ok)) => Self::Checked(name, ok),
            None => Self::Unchecked,
        }
    }
}

impl BoardRuntime {
    /// The person's start of one terminal of a member's (Start, or a project resumed): what was
    /// said of what did not reach it is said anew; a terminal not running is started, and a
    /// worker in the middle of that terminal's task with nothing to read there is written one
    /// line, so that it reads its task with it (a terminal is told only of what is unread).
    /// Says why it did not come up, when it did not: of a task's terminal, with the task.
    pub(super) fn start_by_the_person(
        self: &Arc<Self>,
        member: &Member,
        key: PaneKey,
        pre_conv: ConvCheck,
    ) -> Result<Option<String>, BoardError> {
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.told_unread = false;
        }
        let has_pane = self.slots().get(&key).is_some_and(|slot| slot.live.is_some());
        if !has_pane {
            self.board.started_again(member.id, key.task)?;
            self.start_pane_with(member, key, None, pre_conv);
        }
        let failed = self
            .slots()
            .get(&key)
            .filter(|slot| slot.live.is_none())
            .map(|slot| slot.start_error.clone().unwrap_or_else(|| "terminal failed to start".to_owned()));
        Ok(failed.map(|why| match key.task {
            Some(task) => format!("{}'s terminal: {why}", cf_proto::board::task_label(task)),
            None => why,
        }))
    }

    /// Ends every terminal of a member's, as a Stop or a Close does, with everything they
    /// started; what was said of their starts is over. Says whether any of them was running,
    /// and whether all of what they started is seen to be gone.
    pub(super) fn end_panes_of(&self, member_id: i64) -> (bool, bool) {
        let mut keys: Vec<PaneKey> = self.slots().keys().filter(|key| key.member == member_id).copied().collect();
        let had_pane = keys.iter().any(|key| self.slots().get(key).is_some_and(|slot| slot.live.is_some()));
        // Its own last, pane or no pane: what its earlier terminals left is ended there too.
        keys.retain(|key| *key != PaneKey::own(member_id));
        keys.push(PaneKey::own(member_id));
        let mut gone = true;
        for key in keys {
            gone &= self.end_pane(key);
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.failed_starts = 0;
                slot.start_error = None;
                slot.move_to_backup_at_rest = None;
            }
        }
        (had_pane, gone)
    }

    // Panes

    /// Frees an ended pane from `PaneRegistry` and drops its per-pane input gate (`ARCH-09`).
    pub(super) fn drop_ended_pane(&self, ended: Option<String>) {
        if let Some(pane_id) = ended {
            self.panes.kill(&pane_id);
            self.input_owner.forget(&pane_id);
        }
    }

    /// Removes one slot and frees any ended pane buffer it still held (`ARCH-09`).
    pub(super) fn forget_slot(&self, key: PaneKey) {
        let ended = self.slots().remove(&key).and_then(|slot| slot.ended_pane);
        self.drop_ended_pane(ended);
    }

    /// Removes all slots of `member_id` and frees every ended pane buffer they held (`ARCH-09`).
    pub(super) fn forget_slots_of(&self, member_id: i64) {
        let ended: Vec<String> = {
            let mut slots = self.slots();
            let keys: Vec<PaneKey> = slots.keys().filter(|key| key.member == member_id).copied().collect();
            keys.into_iter().filter_map(|key| slots.remove(&key).and_then(|slot| slot.ended_pane)).collect()
        };
        for pane_id in ended {
            self.drop_ended_pane(Some(pane_id));
        }
    }

    /// Ends a terminal's pane and comes back only when everything it started has ended; so
    /// too for whatever an earlier pane of the member left running, but never what a pane of
    /// the member that runs now in another terminal (another task's) started. Says whether
    /// all of it is seen to be gone.
    pub(super) fn end_pane(&self, key: PaneKey) -> bool {
        let member_id = key.member;
        let live = self.slots().get_mut(&key).and_then(|slot| slot.live.take());
        // Revoke the outgoing run's board grant immediately before signalling its process tree
        // so any late CLI/MCP call during shutdown is rejected (`ARCH-02`).
        let now = SystemClock.now_ms();
        if let Some(live) = &live {
            warn_err("revoke_live_grant", self.board.ledger().run_grant_revoke_token(&live.grant, now));
        }
        warn_err("revoke_slot_grants", self.board.ledger().run_grant_revoke_for(member_id, key.task, now));
        // A terminal ended in the middle of its turn: keep the cut marker with the message read
        // until the member's next start consumes it (a Switch before then includes it in handover).
        // When `end_pane` runs directly it is person-initiated unless the Switch caller overrides.
        match live.as_ref().filter(|live| live.telling.in_turn()) {
            Some(live) => {
                warn_err(
                    "turn_cut",
                    self.board.ledger().turn_cut(
                        member_id,
                        live.turn_began_ms.unwrap_or_else(|| SystemClock.now_ms()),
                        live.read_this_turn.as_ref().and_then(|brought| brought.message),
                        text::CutBy::Person.code(),
                    ),
                );
            }
            None => {
                warn_err("turn_ended_on_end_pane", self.board.ledger().turn_ended(member_id));
            }
        }
        let live = live.map(|live| live.pane_id);
        // The member's panes that run on in its other terminals: what they started is theirs.
        let others: HashSet<String> = self
            .slots()
            .iter()
            .filter(|(other, _)| other.member == member_id && **other != key)
            .filter_map(|(_, slot)| slot.live.as_ref().map(|live| live.pane_id.clone()))
            .collect();
        // The terminal the host is about to end, when its own program still runs: one
        // that ended by itself already is not the host's doing, whatever is ended below.
        let ends_now: Option<u64> = live.as_ref().and_then(|pane_id| {
            self.programs()
                .known
                .iter()
                .find(|known| &known.pane_id == pane_id)
                .and_then(|known| known.identity)
                .filter(|its| cf_process::identity::of(its.pid).is_some_and(|now| now.unique == its.unique))
                .map(|its| its.unique)
        });
        let mut gone = true;
        let mut done_with = None;
        if let Some(pane_id) = live {
            match self.panes.kill_and_wait(&pane_id) {
                Some(true) => {
                    self.forget_program(&pane_id);
                    self.input_owner.forget(&pane_id);
                }
                Some(false) => {
                    gone = false;
                    done_with = Some(pane_id);
                }
                // No longer held as a pane: its program is ended below, by what the system
                // knows of it.
                None => {
                    self.input_owner.forget(&pane_id);
                }
            }
        }
        // Every program a terminal of this member was started with and that is not yet seen
        // to be gone, pane or no pane: the last one's when it ended by itself, and any
        // before it that left something the board could not end then. Not those of the
        // member's panes that run on.
        let programs: Vec<(String, cf_process::tree::Root)> = self
            .programs()
            .known
            .iter()
            .filter(|known| {
                known.member_id == member_id
                    && Some(&known.pane_id) != done_with.as_ref()
                    && !others.contains(&known.pane_id)
            })
            .map(|known| (known.pane_id.clone(), known.program.clone()))
            .collect();
        for (pane_id, program) in programs {
            if end_program(&program) {
                self.forget_program(&pane_id);
            } else {
                gone = false;
            }
        }
        // A terminal whose program the system could not name: nothing can be looked for
        // under it, so nothing is known to be gone.
        if self.programs().unknown.iter().any(|(member, pane_id)| *member == member_id && !others.contains(pane_id)) {
            gone = false;
        }
        self.ended_by_the_host(member_id, ends_now);
        gone
    }

    /// Ends whatever a pane's program left running, and says whether all of it is gone.
    pub(super) fn end_leftovers(&self, pane: &PaneHandle) -> bool {
        pane.kill();
        let gone = pane.wait_ended();
        if gone {
            self.forget_program(pane.pane_id());
        }
        gone
    }

    /// Ends the terminals of tasks their members no longer hold, and forgets them: one whose
    /// task was accepted is ended by the accept itself; this is for whatever else took a task
    /// out of a member's hand. Not waited for: whoever holds the board's turn may be doing it.
    pub(super) fn end_what_is_held_no_more(&self) {
        let of_tasks: Vec<PaneKey> = self.slots().keys().filter(|key| key.task.is_some()).copied().collect();
        let held_no_more: Vec<PaneKey> = of_tasks
            .into_iter()
            .filter(|key| {
                let held = self
                    .board
                    .ledger()
                    .open_tasks_of(key.member)
                    .map(|open| open.iter().any(|task| Some(task.id) == key.task));
                matches!(held, Ok(false))
            })
            .collect();
        if held_no_more.is_empty() {
            return;
        }
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                return;
            }
        };
        for key in held_no_more {
            let still = self
                .board
                .ledger()
                .open_tasks_of(key.member)
                .map(|open| open.iter().any(|task| Some(task.id) == key.task));
            if matches!(still, Ok(false)) {
                self.end_pane(key);
                self.forget_slot(key);
                self.announce(key.member);
            }
        }
    }

    /// Does the Switch that waits in the store for a Chief or a lead: its terminal, if it has
    /// one, is ended as a Close ends one (whether a turn was under way, and what it had read in
    /// it, are noted first); then the board's change is made in one go
    /// (`Board::member_switch`): the conversation it leaves kept for its history, what it runs
    /// on changed, and the hand-over written to it. The board then starts it on a new
    /// conversation for the hand-over, as for anything it is to read, unless the person stopped
    /// it or its project is paused. Called with the board's turn held.
    pub(super) fn switch_member(self: &Arc<Self>, member_id: i64) -> Result<(), BoardError> {
        self.switch_member_with(member_id, None)
    }

    pub(super) fn switch_member_with(
        self: &Arc<Self>,
        member_id: i64,
        failed_cooldown_until_ms: Option<u64>,
    ) -> Result<(), BoardError> {
        let ledger = self.board.ledger();
        let Some(switch) = ledger.switch_of(member_id)? else {
            return Ok(());
        };
        let Some(member) = ledger.member(member_id)? else {
            ledger.switch_clear(member_id)?;
            return Ok(());
        };
        let key = PaneKey::own(member_id);
        let live_backup = if switch.swap {
            match ledger.backup_of(member.id)?.filter(|b| !b.left && !b.stopped) {
                Some(backup) => Some(backup),
                None => {
                    // Backup row was removed or stopped while the swap waited: clear switch, change nothing.
                    ledger.switch_clear(member_id)?;
                    if let Some(slot) = self.slots().get_mut(&key) {
                        slot.swap_by = None;
                        slot.moving = false;
                    }
                    self.announce(member_id);
                    return Ok(());
                }
            }
        } else {
            None
        };
        let was = self.runs_on(&member);
        let live_cut = self.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|live| {
            let cut = live.telling.in_turn();
            (
                cut,
                live.turn_began_ms.filter(|_| cut),
                live.read_this_turn.as_ref().and_then(|brought| brought.message).filter(|_| cut),
            )
        });
        let had_terminal = live_cut.is_some();
        let (cut, cut_began_ms, read_in_cut_turn, cut_by) = match live_cut {
            Some((cut, began, read)) => (cut, began, read, text::CutBy::Switch),
            None => match ledger.turn_under_way(member_id)? {
                Some((began, read, by)) => (true, Some(began), read, text::CutBy::from_code(by)),
                None => (false, None, None, text::CutBy::Host),
            },
        };
        if had_terminal {
            self.end_pane(key);
        }
        let swap_by = self.slots().get_mut(&key).and_then(|slot| slot.swap_by.take()).unwrap_or(Party::Person);
        let cause = if live_backup.is_some() {
            match switch.why.as_deref() {
                Some(why) => {
                    let now = SystemClock.now_ms();
                    let cooldown_until_ms =
                        failed_cooldown_until_ms.unwrap_or_else(|| now.saturating_add(DEFAULT_QUOTA_COOLDOWN_MS));
                    cf_engine::SwitchCause::Failed { why: why.to_owned(), cooldown_until_ms }
                }
                None => cf_engine::SwitchCause::ToBackup { by: swap_by },
            }
        } else {
            cf_engine::SwitchCause::Person
        };
        let (to_harness, to_model, to_effort, to_model_name, to_args, to_words) = match &live_backup {
            Some(backup) => {
                let b_runs = self.runs_on(backup);
                (
                    backup.harness.as_str(),
                    backup.model.as_deref(),
                    backup.effort.as_deref(),
                    backup.model_name.as_deref(),
                    backup.args.as_slice(),
                    b_runs.words(&backup.harness),
                )
            }
            None => {
                let next = RunsOn {
                    model: switch.model.clone(),
                    model_name: switch.model_name.clone(),
                    effort: switch.effort.clone(),
                    args: Vec::new(),
                };
                (
                    switch.harness.as_str(),
                    switch.model.as_deref(),
                    switch.effort.as_deref(),
                    switch.model_name.as_deref(),
                    was.args.as_slice(),
                    next.words(&switch.harness),
                )
            }
        };
        // The conversation the Switch ends: what was said in it to the last is copied after.
        let ended = ledger.conversation_of(member_id, None)?;
        self.board.member_switch(
            member_id,
            &cf_engine::Switching {
                to: cf_engine::Runs {
                    harness: to_harness,
                    model: to_model,
                    effort: to_effort,
                    model_name: to_model_name,
                    args: to_args,
                },
                from_words: &was.words(&member.harness),
                to_words: &to_words,
                from_model: was.model_name.as_deref().or(was.model.as_deref()),
                from_effort: was.effort.as_deref(),
                cut,
                cut_began_ms,
                cut_by,
                read_in_cut_turn,
                cause: &cause,
                exchange_with: live_backup.as_ref().map(|b| b.id),
            },
        )?;
        if let Some((harness, name)) = ended {
            self.copy_said_soon(vec![said::Conversation { member_id, harness, name, task_id: None }]);
        }
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.failed_starts = 0;
            slot.start_error = None;
            slot.note = None;
            slot.change_at_rest = false;
            slot.moving = false;
            slot.told_unread = false;
            slot.attention_until_ms = None;
        }
        self.wake.notify_one();
        self.announce(member_id);
        if let Some(backup) = &live_backup {
            self.announce(backup.id);
        }
        Ok(())
    }

    /// A Switch asked for after the turn: done once the Chief's or lead's terminal is at rest,
    /// or at once where it has none (a host started again has none).
    pub(super) fn switch_when_at_rest(self: &Arc<Self>, member_id: i64) {
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                return;
            }
        };
        let now = self.now_ms();
        let waits = self
            .slots()
            .get(&PaneKey::own(member_id))
            .and_then(|slot| slot.live.as_ref())
            .is_some_and(|live| live.command_running || !live.telling.at_rest(now));
        if !waits {
            if let Err(why) = self.switch_member(member_id) {
                tracing::error!(member_id, error = %why, "deferred member switch failed; clearing pending switch");
                warn_err("switch_clear_after_failure", self.board.ledger().switch_clear(member_id));
                self.slots().entry(PaneKey::own(member_id)).or_default().start_error =
                    Some(format!("its Switch could not be done: {why}"));
                self.announce(member_id);
            }
        }
    }

    /// A Chief or a lead changed within its harness while its terminal runs (its model, its
    /// effort, or the arguments it runs with): that terminal is to be started again on its own
    /// conversation, which goes on with what the harness is given now (a flag wins over the
    /// conversation's own model: ConsensFlow 3's probe), as soon as it is at rest. Not where
    /// its conversation is not kept (a new terminal would begin a new one), nor for another
    /// harness (that is a Switch), nor for a member that takes tasks (each task's terminal is
    /// started on what its member runs on then).
    pub(super) fn change_when_at_rest(&self, member: &Member) {
        let runs = self.runs_on(member);
        // Its conversation is written down once its harness has reported idle; until then the
        // terminal holds its name.
        let written = self
            .board
            .ledger()
            .conversation_of(member.id, None)
            .ok()
            .flatten()
            .is_some_and(|(on, _)| on == member.harness);
        let mut slots = self.slots();
        let Some(slot) = slots.get_mut(&PaneKey::own(member.id)) else {
            return;
        };
        slot.change_at_rest = member.standing()
            && slot.live.as_ref().is_some_and(|live| {
                let (harness, was) = &live.started_on;
                *harness == member.harness
                    && *was != runs
                    && (written
                        || live.to_keep.is_some()
                        || live.named_by_the_agent.is_some()
                        || live.named_by_its_record.is_some())
            });
        drop(slots);
        self.wake.notify_one();
    }

    /// Starts a changed Chief's or lead's terminal again on its own conversation, if it is at
    /// rest now; one that is not is looked at again on the next pass. A conversation that is
    /// not written down by now (its harness never named it) is not taken up: the terminal goes
    /// on as it was started, and the member's line says so.
    pub(super) fn change_at_rest(self: &Arc<Self>, member_id: i64) {
        let key = PaneKey::own(member_id);
        let ready = {
            let now = self.now_ms();
            self.slots()
                .get(&key)
                .and_then(|slot| slot.live.as_ref())
                .is_some_and(|live| !live.command_running && live.telling.at_rest(now))
        };
        if !ready {
            return;
        }
        // Check saved record presence outside `self.turn` (rules T1–T5).
        let pre_conv = ConvCheck::from(self.check_conversation_off_turn(key));
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                return;
            }
        };
        let now = self.now_ms();
        let Ok(Some(member)) = self.board.ledger().member(member_id) else {
            return;
        };
        let kept = self
            .board
            .ledger()
            .conversation_of(member_id, None)
            .ok()
            .flatten()
            .is_some_and(|(on, _)| on == member.harness);
        let key = PaneKey::own(member_id);
        {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else {
                return;
            };
            let Some(live) = slot.live.as_ref() else {
                slot.change_at_rest = false;
                return;
            };
            if live.command_running || !live.telling.at_rest(now) {
                return;
            }
            slot.change_at_rest = false;
            if !kept || member.stopped || !member.standing() {
                drop(slots);
                self.announce(member_id);
                return;
            }
        }
        self.end_pane(key);
        self.start_pane_with(&member, key, None, pre_conv);
    }

    pub(super) fn start_as_new(self: &Arc<Self>, key: PaneKey) {
        // Not waited for: whoever holds the turn may be changing this member, and the next
        // pass comes in a moment.
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                return;
            }
        };
        let wanted = self
            .slots()
            .get_mut(&key)
            .is_some_and(|slot| slot.live.is_none() && std::mem::take(&mut slot.start_as_new));
        if !wanted {
            return;
        }
        if let Ok(Some(member)) = self.board.ledger().member(key.member) {
            if !member.stopped && self.has_place_for(&member, key) {
                self.start_pane_with(&member, key, None, ConvCheck::ForceNew);
            }
        }
    }

    /// Starts a terminal that has something to read and no pane running. This is a change of
    /// the board, made with the board's turn held from the look to the terminal being the
    /// member's: a task is never accepted in between. Leftover cleanup runs before taking
    /// `self.turn` so waiting on stubborn earlier processes never stalls concurrent board calls.
    pub(super) fn start_for(self: &Arc<Self>, key: PaneKey) {
        let can_start = || -> Option<Member> {
            if self.slots().get(&key).is_some_and(|slot| slot.live.is_some() || slot.failed_starts >= START_TRIES) {
                return None;
            }
            self.next_unread(key)?;
            if let Some(task_id) = key.task {
                // Do not auto-restart a task whose failover is held pending human stop confirmation.
                if self.board.ledger().pending_handoff_get(task_id).ok().flatten().is_some() {
                    return None;
                }
            }
            let member = self.board.ledger().member(key.member).ok().flatten()?;
            (!member.stopped && self.has_place_for(&member, key) && !self.is_paused(member.project_id))
                .then_some(member)
        };
        // Claim start eligibility under a quick `self.turn.try_lock()` first so we NEVER race
        // with `ProjectResume` / `MemberStart` (which hold `self.turn` while starting members),
        // then drop `self.turn` during `see_to_what_was_left` so slow leftover cleanup never
        // stalls concurrent board calls (`ARCH-09`).
        {
            let _turn = match self.turn.try_lock() {
                Ok(turn) => turn,
                Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                    return;
                }
            };
            if can_start().is_none() {
                return;
            }
        }
        // Clean up leftovers and check record existence OUTSIDE `self.turn` (`ARCH-09`, rules T1–T5).
        let seen_to = self.see_to_what_was_left(key.member).unwrap_or_default();
        let pre_conv = ConvCheck::from(self.check_conversation_off_turn(key));
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // Looked at again, now that nothing else changes.
        if let Some(member) = can_start() {
            self.start_pane_with(&member, key, Some(seen_to), pre_conv);
        } else if !seen_to.ended.is_empty() {
            // Preserve any processes we just ended so the next start still tells the agent.
            self.slots().entry(key).or_default().ended_before.extend(seen_to.ended);
        }
    }

    /// Whether a standing seat's terminal is started unasked when its project starts or resumes,
    /// or when it is added. Chief and Counsel always start unasked; a Lead starts unasked once it
    /// has a saved conversation, an open feature, or a reopened feature (`CCB-13`).
    pub(super) fn starts_unasked(&self, member: &Member) -> bool {
        if !member.standing() {
            return false;
        }
        match member.role {
            MemberRole::Chief | MemberRole::Counsel => true,
            MemberRole::Lead => {
                let ledger = self.board.ledger();
                ledger.conversation_of(member.id, None).ok().flatten().is_some()
                    || ledger.open_task_of(member.id).ok().flatten().is_some()
                    || !ledger.reopened_of(member.id).unwrap_or_default().is_empty()
            }
            _ => false,
        }
    }

    /// Whether a member has work to be started for: a standing seat (Chief, Lead, Counsel — never
    /// a Lead's backup row) always, or a taking member while it holds a task.
    pub(super) fn has_place(&self, member: &Member) -> bool {
        if member.standing() {
            return true;
        }
        if member.role.outlives_tasks() {
            return false;
        }
        self.board.ledger().open_task_of(member.id).is_ok_and(|task| task.is_some())
    }

    /// Whether this terminal of a member's has work to be started for: a standing seat's own
    /// terminal always; a Lead backup never; a task's terminal while its member holds the task.
    pub(super) fn has_place_for(&self, member: &Member, key: PaneKey) -> bool {
        if member.standing() {
            return key.task.is_none();
        }
        if member.role.outlives_tasks() {
            return false;
        }
        key.task.is_some_and(|task| {
            self.board.ledger().open_tasks_of(member.id).is_ok_and(|open| open.iter().any(|held| held.id == task))
        })
    }

    /// Where a member's pane runs: in the project's folder, every member. The board makes no
    /// folder for anybody. A worker's terminal is a task's, for as long as it holds the task.
    pub(super) fn place(&self, member: &Member, project: &Project, key: PaneKey) -> Result<PathBuf, String> {
        if !self.has_place_for(member, key) {
            return Err(match key.task {
                Some(task) => format!("it does not hold {}", cf_proto::board::task_label(task)),
                None => "it holds no task".to_owned(),
            });
        }
        Ok(PathBuf::from(&project.dir))
    }

    /// Where a terminal's launch writes its own files: the member's folder for the Chief's or
    /// a lead's own; one beside it for each task's (`w1.T-7`), so that two terminals of a
    /// member never write over each other's.
    pub(super) fn launch_dir(&self, project: &Project, member: &Member, key: PaneKey) -> PathBuf {
        let name = match key.task {
            Some(task) => format!("{}.{}", member.name, cf_proto::board::task_label(task)),
            None => member.name.clone(),
        };
        self.cfg.launches_root.join(&project.slug).join(name)
    }

    pub(super) fn start_pane(self: &Arc<Self>, member: &Member, key: PaneKey) {
        self.start_pane_with(member, key, None, ConvCheck::Unchecked);
    }

    pub(super) fn start_pane_with(
        self: &Arc<Self>,
        member: &Member,
        key: PaneKey,
        pre_seen: Option<SeenTo>,
        pre_conv: ConvCheck,
    ) {
        // A Chief or a lead taking its conversation up keeps the model the person picked in its
        // terminal (the harness's own /model), as ConsensFlow 3 does.
        let own = self.own_model_at_reopen(member);
        let member = own.as_ref().unwrap_or(member);
        if self.slots().get(&key).is_some_and(|slot| slot.failed_starts >= START_TRIES) {
            return;
        }
        #[cfg(windows)]
        let muse_seed = self.muse_log_seed(member, key);
        let started = self.try_start(member, key, pre_seen, &pre_conv);
        // Recover any unacted message read right before a host crash / restart (`CutBy::Host`)
        // and consume `turns_under_way` atomically before locking `slots` (maintains strict
        // `ledger -> slots()` lock order and ensures `cut_turn_at_start` is visible before the
        // terminal's first inbox call, `REL-04`).
        let mut wake_requeued = false;
        let cut_turn_notice = if started.is_ok() {
            match recover_cut_turn(self.board.ledger(), member.id, key.task) {
                Ok(Some(CutTurnRecovery::Requeued(msg_id))) => {
                    tracing::info!(
                        member_id = member.id,
                        task_id = key.task,
                        message_id = msg_id,
                        "re-queued message from host-cut turn on reopen"
                    );
                    wake_requeued = true;
                    None
                }
                Ok(Some(CutTurnRecovery::StandingNotice { message_id, notice })) => {
                    tracing::info!(
                        member_id = member.id,
                        task_id = key.task,
                        message_id,
                        "attached host-cut turn notice to reopened terminal's first read"
                    );
                    Some(notice)
                }
                Ok(None) => None,
                Err(err) => {
                    tracing::warn!(op = "recover_cut_turn", error = %err, "board side-effect failed");
                    None
                }
            }
        } else {
            None
        };
        let mut slots = self.slots();
        let slot = slots.entry(key).or_default();
        match started {
            Ok((live, pane)) => {
                tracing::info!(
                    member_id = member.id,
                    task_id = key.task,
                    pane_id = %live.pane_id,
                    harness = %member.harness,
                    "member terminal started"
                );
                let old = slot.ended_pane.take();
                slot.start_error = None;
                slot.told_unread = false;
                // Started on what the member runs on now: a change waiting for rest is in it.
                slot.change_at_rest = false;
                let mut live = live;
                let mut ended = std::mem::take(&mut slot.ended_before);
                if !ended.is_empty() {
                    ended.append(&mut live.ended_at_start);
                    live.left = said_line(&ended, &live.others_at_start);
                    live.ended_at_start = ended;
                }
                live.cut_turn_at_start = slot.cut_turn_before.take().or(cut_turn_notice);
                #[cfg(windows)]
                let muse_watch = (member.harness == "muse").then(|| {
                    (live.launched_at_ms, (live.started_on.1.model.clone(), live.started_on.1.effort.clone()))
                });
                slot.live = Some(live);
                drop(slots);
                if wake_requeued {
                    self.wake.notify_one();
                }
                self.drop_ended_pane(old);
                self.rt.spawn(Arc::clone(self).watch(key, Arc::clone(&pane)));
                #[cfg(windows)]
                if let Some((launched_at_ms, runs)) = muse_watch {
                    self.rt.spawn(Arc::clone(self).watch_muse_session_log(key, pane, muse_seed, launched_at_ms, runs));
                }
            }
            Err(why) => {
                tracing::warn!(
                    member_id = member.id,
                    task_id = key.task,
                    harness = %member.harness,
                    failed_starts = slot.failed_starts + 1,
                    "member terminal start failed"
                );
                // Counted like a harness that ended at start: not tried over and over.
                slot.failed_starts += 1;
                // On one line, whatever the system wrote: a member is shown on one.
                let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
                slot.start_error = Some(why.clone());
                // Given up on: its member cannot run the task, which goes to its backup.
                // `start_pane` is always invoked with `self.turn` held, so use `_under_turn`.
                if slot.failed_starts >= START_TRIES {
                    slot.moving = key.task.is_some() || (member.standing() && member.role == MemberRole::Lead);
                    drop(slots);
                    let reason = format!("terminal failed to start: {why}");
                    self.moved_to_backup_under_turn(key, &reason);
                }
            }
        }
    }

    /// Two-phase stop-confirmed backup failover (`ARCH-03`) for callers NOT holding `self.turn`:
    ///
    /// - Phase A (short `self.turn`): verify failover eligibility, persist `pending_handoffs`,
    ///   and revoke outgoing `run_grants`.
    /// - Phase B (no `self.turn`): call `end_pane(key)` and inspect its confirmation `bool`.
    /// - Phase C (short `self.turn`): re-verify the pending handoff wasn't superseded by `accept`,
    ///   `MemberStop`, or `ProjectClose`. If exit was NOT confirmed, keep `pending_handoffs` and
    ///   emit a durable `failover_blocked_notice` to the person & owner. Only when exit IS
    ///   confirmed, commit `moved_to_backup` + clear `pending_handoffs` atomically.
    pub(super) fn moved_to_backup(self: &Arc<Self>, key: PaneKey, why: &str) -> FailoverOutcome {
        self.moved_to_backup_for(key, why, None, None)
    }

    /// Automatic failover for a live pane trigger, verifying `expected_pane_id` and applying any
    /// refusal `cooldown` `(until_ms, reason)` atomically under `self.turn`.
    pub(super) fn moved_to_backup_for(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        expected_pane_id: Option<&str>,
        cooldown: Option<(u64, &str)>,
    ) -> FailoverOutcome {
        let outcome = self.move_to_backup_core(key, why, false, false, expected_pane_id, cooldown);
        self.finish_failover_slot(key, outcome);
        outcome
    }

    /// Same two-phase stop-confirmed failover for callers that already hold `self.turn`
    /// (`start_pane` when `try_start` failed `START_TRIES` times).
    pub(super) fn moved_to_backup_under_turn(self: &Arc<Self>, key: PaneKey, why: &str) -> FailoverOutcome {
        let outcome = self.move_to_backup_core(key, why, true, false, None, None);
        self.finish_failover_slot(key, outcome);
        outcome
    }

    /// Manual worker backup move (`cf4 team use-backup`), supporting both routed and named
    /// (`--to`) tasks and permitting (while clearing) a resting backup (rule B5).
    pub(super) fn move_worker_to_backup_manual(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        holds_turn: bool,
    ) -> FailoverOutcome {
        let outcome = self.move_to_backup_core(key, why, holds_turn, true, None, None);
        self.finish_failover_slot(key, outcome);
        outcome
    }

    /// Sends a coordinator attention note at most once per rest window (`until_ms`, rule B3),
    /// announcing and waking delivery so idle recipients receive it immediately.
    pub(super) fn notify_coordinator_attention(
        &self,
        op: &'static str,
        key: PaneKey,
        why: &str,
        said: Option<&str>,
        until_ms: u64,
    ) {
        let now = SystemClock.now_ms();
        {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            if slot.attention_until_ms.is_some_and(|prev| prev > now) {
                return;
            }
            slot.attention_until_ms = Some(until_ms);
        }
        match self.board.tell_coordinator_attention(key.member, why, said) {
            Ok(true) => {
                self.announce(key.member);
                self.wake.notify_one();
            }
            Ok(false) => {}
            Err(err) => {
                tracing::warn!(op, error = %err, "board side-effect failed");
            }
        }
    }

    /// Executes a deferred manual worker backup move once its terminal is at rest.
    pub(super) fn move_worker_to_backup_at_rest(self: &Arc<Self>, key: PaneKey) {
        let now = self.now_ms();
        let why = {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else {
                return;
            };
            let busy = slot.live.as_ref().is_some_and(|live| live.command_running || !live.telling.at_rest(now));
            if busy {
                return;
            }
            slot.move_to_backup_at_rest.take()
        };
        if let Some(why) = why {
            self.move_worker_to_backup_manual(key, &why, false);
        }
    }

    pub(super) fn finish_failover_slot(&self, key: PaneKey, outcome: FailoverOutcome) {
        if outcome == FailoverOutcome::NotEligible {
            let was_moving = self.slots().get_mut(&key).is_some_and(|slot| std::mem::take(&mut slot.moving));
            if was_moving {
                self.announce(key.member);
            }
        }
    }

    fn move_to_backup_core(
        self: &Arc<Self>,
        key: PaneKey,
        why: &str,
        holds_turn: bool,
        allow_named: bool,
        expected_pane_id: Option<&str>,
        cooldown: Option<(u64, &str)>,
    ) -> FailoverOutcome {
        let pane_matches = |expected: &str| {
            self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.pane_id == expected)
        };
        let ledger = self.board.ledger();
        let Some(task) = key.task else {
            // Standing seat automatic failover: Leads exchange runs + args in place with their
            // backup row; Chief and Counsel have no backups.
            let _turn = (!holds_turn).then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            if let Some(expected) = expected_pane_id {
                if !pane_matches(expected) {
                    return FailoverOutcome::Stale;
                }
            }
            if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
                return FailoverOutcome::NotEligible;
            }
            let Ok(Some(member)) = ledger.member(key.member) else {
                return FailoverOutcome::NotEligible;
            };
            let record_standing_cooldown = || {
                if let Some((until, reason)) = cooldown {
                    warn_err("record_cooldown_standing", self.board.record_cooldown(member.id, until, reason));
                }
            };
            if !member.standing()
                || member.role != MemberRole::Lead
                || member.stopped
                || self.is_paused(member.project_id)
            {
                if member.standing() {
                    record_standing_cooldown();
                }
                return FailoverOutcome::NotEligible;
            }
            if ledger.switch_of(member.id).ok().flatten().is_some() {
                record_standing_cooldown();
                return FailoverOutcome::NotEligible;
            }
            let Ok(Some(backup)) = self.board.backup_to_use(&member) else {
                record_standing_cooldown();
                return FailoverOutcome::NotEligible;
            };
            let now = SystemClock.now_ms();
            let failed_until = cooldown.map_or_else(|| now.saturating_add(DEFAULT_QUOTA_COOLDOWN_MS), |(u, _)| u);
            let switch = cf_ledger::Switch {
                harness: backup.harness.clone(),
                model: backup.model.clone(),
                effort: backup.effort.clone(),
                model_name: backup.model_name.clone(),
                asked_at_ms: now,
                swap: true,
                why: Some(why.to_owned()),
            };
            if ledger.switch_set(member.id, &switch).is_err() {
                record_standing_cooldown();
                return FailoverOutcome::NotEligible;
            }
            return match self.switch_member_with(member.id, Some(failed_until)) {
                Ok(()) => {
                    tracing::info!(
                        member_id = member.id,
                        backup_id = backup.id,
                        why,
                        "lead automatic backup exchange committed"
                    );
                    FailoverOutcome::Moved
                }
                Err(err) => {
                    tracing::warn!(member_id = member.id, error = %err, "lead backup exchange failed");
                    warn_err("lead_swap_clear", ledger.switch_clear(member.id));
                    record_standing_cooldown();
                    FailoverOutcome::NotEligible
                }
            };
        };

        // Phase A: validate eligibility, persist pending_handoffs, and revoke outgoing grant.
        let prepared: Option<Member> = {
            let _turn = (!holds_turn).then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
            if let Some(expected) = expected_pane_id {
                if !pane_matches(expected) {
                    return FailoverOutcome::Stale;
                }
            }
            if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
                return FailoverOutcome::NotEligible;
            }
            if let Some((until, reason)) = cooldown {
                warn_err("record_cooldown_worker", self.board.record_cooldown(key.member, until, reason));
            }
            let Ok(Some(member)) = ledger.member(key.member) else {
                return FailoverOutcome::NotEligible;
            };
            if !allow_named && (member.stopped || self.is_paused(member.project_id)) {
                return FailoverOutcome::NotEligible;
            }
            let candidate = if allow_named {
                let Ok(Some(t)) = ledger.task(task) else {
                    return FailoverOutcome::NotEligible;
                };
                let under_way = matches!(
                    t.state,
                    cf_proto::TaskState::Queued | cf_proto::TaskState::Working | cf_proto::TaskState::Waiting
                );
                if t.assignee != Some(key.member)
                    || !under_way
                    || !member.role.takes_tasks()
                    || member.backup_of.is_some()
                {
                    None
                } else {
                    ledger
                        .backup_of(member.id)
                        .ok()
                        .flatten()
                        .filter(|b| !b.left && !b.stopped && ledger.open_task_of(b.id).ok().flatten().is_none())
                }
            } else {
                self.board.failover_candidate(key.member, task).ok().flatten()
            };
            let Some(backup) = candidate else {
                return FailoverOutcome::NotEligible;
            };
            let now = SystemClock.now_ms();
            let staged = ledger.atomic(|| -> Result<(), cf_ledger::LedgerError> {
                ledger.pending_handoff_set(task, key.member, backup.id, why, now)?;
                ledger.run_grant_revoke_for(key.member, Some(task), now)
            });
            if staged.is_err() {
                return FailoverOutcome::NotEligible;
            }
            Some(backup)
        };
        let Some(backup) = prepared else {
            return FailoverOutcome::NotEligible;
        };

        // Phase B: stop the outgoing terminal and verify its process tree exited (`self.turn` free
        // unless caller already held it).
        let stopped = self.end_pane(key);

        // Phase C: commit assignment ONLY if stop was confirmed and state was not superseded.
        let _turn = (!holds_turn).then(|| self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            warn_err("pending_handoff_clear_closing", ledger.pending_handoff_clear(task));
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(pending)) = ledger.pending_handoff_get(task) else {
            // Superseded while stopping (e.g. task accepted or cancelled).
            return FailoverOutcome::NotEligible;
        };
        if pending.from_member != key.member || pending.to_member != backup.id {
            return FailoverOutcome::NotEligible;
        }
        let Ok(Some(member)) = ledger.member(key.member) else {
            warn_err("pending_handoff_clear_missing_member", ledger.pending_handoff_clear(task));
            return FailoverOutcome::NotEligible;
        };
        if !allow_named && (member.stopped || self.is_paused(member.project_id)) {
            warn_err("pending_handoff_clear_paused", ledger.pending_handoff_clear(task));
            return FailoverOutcome::NotEligible;
        }
        if !stopped {
            tracing::warn!(
                member_id = key.member,
                task_id = task,
                backup_id = backup.id,
                "failover blocked: outgoing terminal process tree not confirmed stopped"
            );
            warn_err(
                "failover_blocked_notice",
                self.board.failover_blocked_notice(key.member, task, &backup.name, why),
            );
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.moving = false;
                slot.told_unread = true;
                slot.start_error = Some(format!(
                    "failover to {} held: previous terminal processes could not be confirmed stopped",
                    backup.name
                ));
            }
            self.announce(key.member);
            return FailoverOutcome::Blocked;
        }
        // Capture active worker task conversation before archiving so we copy its record off-turn (`A2-16`).
        let ended_conv = ledger.conversation_of(key.member, Some(task)).ok().flatten();
        let now = SystemClock.now_ms();
        let committed = ledger.atomic(|| -> Result<Option<Member>, BoardError> {
            let moved = self.board.moved_to_backup_with(key.member, task, why, allow_named)?;
            if moved.is_some() && !allow_named {
                // Rule B2: every automatic move rests the failed primary runs at least `target_until`.
                let (target_until, reason) = cooldown.unwrap_or((now.saturating_add(DEFAULT_QUOTA_COOLDOWN_MS), why));
                let existing = ledger.member_cooldown_active(key.member, now)?.map_or(0, |c| c.until_ms);
                if target_until > existing {
                    ledger.member_cooldown_set(key.member, target_until, reason)?;
                }
            }
            ledger.pending_handoff_clear(task)?;
            Ok(moved)
        });
        let Ok(Some(backup)) = committed else {
            warn_err("pending_handoff_clear_uncommitted", ledger.pending_handoff_clear(task));
            return FailoverOutcome::NotEligible;
        };
        if let Some((harness, name)) = ended_conv {
            self.copy_said_soon(vec![said::Conversation { member_id: key.member, harness, name, task_id: Some(task) }]);
        }
        self.forget_slot(key);
        tracing::info!(
            from_member = key.member,
            to_member = backup.id,
            task_id = task,
            manual = allow_named,
            "failover committed after confirmed stop"
        );
        self.announce(key.member);
        self.announce(backup.id);
        self.wake.notify_one();
        FailoverOutcome::Moved
    }

    /// Reads the candidate conversation `(name, from_after_task_id)` for `(member, of_task)`
    /// without mutating the ledger or touching the filesystem.
    fn candidate_conversation(
        &self,
        member: &Member,
        of_task: Option<i64>,
    ) -> Result<Option<(String, Option<i64>)>, String> {
        let ledger = self.board.ledger();
        if let Some(name) = ledger
            .conversation_of(member.id, of_task)
            .map_err(|e| e.to_string())?
            .filter(|(on, _)| *on == member.harness)
            .map(|(_, name)| name)
        {
            return Ok(Some((name, None)));
        }
        if let Some(task_id) = of_task {
            if let Some(prev_id) =
                ledger.task(task_id).map_err(|e| e.to_string())?.and_then(|t| t.continue_from_task_id)
            {
                if let Some(prev_name) = ledger
                    .earlier_conversation_for_task(member.id, prev_id, &member.harness)
                    .map_err(|e| e.to_string())?
                {
                    return Ok(Some((prev_name, Some(prev_id))));
                }
            }
        }
        Ok(None)
    }

    /// Checks on disk whether `key`'s candidate conversation record exists, intended to be called
    /// **outside** `self.turn` so filesystem lookups never block concurrent board calls.
    pub(super) fn check_conversation_off_turn(&self, key: PaneKey) -> Option<(String, bool)> {
        let ledger = self.board.ledger();
        let member = ledger.member(key.member).ok().flatten()?;
        let (name, prev_task) = self.candidate_conversation(&member, key.task).ok().flatten()?;
        let harness = self.harnesses.get(member.harness.as_str())?;
        if harness.names_a_conversation(&member.args) {
            return None;
        }
        let folders = crate::history::Folders::of(&self.cfg.env)?;
        let project = ledger.project(member.project_id).ok().flatten()?;
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let record_key = PaneKey { member: member.id, task: prev_task.or(key.task) };
        let launch_dir = self.launch_dir(&project, &member, record_key);
        let exists = crate::history::record_exists(harness.as_ref(), &folders.place(&cwd, Some(&launch_dir)), &name);
        Some((name, exists))
    }

    /// Prefetches on-disk conversation record existence outside `self.turn` for board calls that
    /// launch existing terminals (`ProjectResume`, `MemberStart`).
    pub(super) fn prefetch_conversations(
        &self,
        caller: &Caller,
        project: Option<&str>,
        call: &BoardCall,
    ) -> HashMap<PaneKey, (String, bool)> {
        let mut out = HashMap::new();
        let Ok(proj) = self.project_for(caller, project) else {
            return out;
        };
        let ledger = self.board.ledger();
        let keys: Vec<PaneKey> = match call {
            BoardCall::ProjectResume => ledger
                .members(proj.id)
                .unwrap_or_default()
                .into_iter()
                .filter(|m| !m.stopped)
                .flat_map(|m| self.keys_of(&m))
                .collect(),
            BoardCall::MemberStart { name } => ledger
                .member_by_name(proj.id, name)
                .ok()
                .flatten()
                .map(|m| {
                    let mut ks = self.keys_of(&m);
                    // Include lined `--after` tasks that `member_started` may immediately dispatch.
                    if m.role.takes_tasks() {
                        for t in ledger.tasks(proj.id).unwrap_or_default() {
                            if t.state == cf_proto::TaskState::Lined
                                && t.continue_from_task_id.is_some()
                                && (t.assignee.is_none() || t.assignee == Some(m.id))
                            {
                                ks.push(PaneKey { member: m.id, task: Some(t.id) });
                            }
                        }
                    }
                    ks
                })
                .unwrap_or_default(),
            _ => return out,
        };
        for key in keys {
            if let Some(res) = self.check_conversation_off_turn(key) {
                out.insert(key, res);
            }
        }
        out
    }

    /// Resolves the conversation to resume for `(member, of_task)` under rules T1–T5.
    ///
    /// Uses `pre_checked` when it matches the candidate name (so production callers run zero disk
    /// lookups under `self.turn`). Missing records are silently forgotten so the terminal starts
    /// fresh with zero note.
    fn conversation_to_take_up(
        &self,
        project: &Project,
        member: &Member,
        of_task: Option<i64>,
        cwd: &Path,
        harness: &dyn cf_harness::Harness,
        pre_checked: &ConvCheck,
    ) -> Result<Option<String>, String> {
        if matches!(pre_checked, ConvCheck::ForceNew) {
            return Ok(None);
        }
        let Some((name, prev_task)) = self.candidate_conversation(member, of_task)? else {
            return Ok(None);
        };
        let exists = match pre_checked {
            ConvCheck::Checked(checked, ok) if *checked == name => *ok,
            _ => crate::history::Folders::of(&self.cfg.env).is_none_or(|f| {
                let record_key = PaneKey { member: member.id, task: prev_task.or(of_task) };
                let record_dir = self.launch_dir(project, member, record_key);
                crate::history::record_exists(harness, &f.place(cwd, Some(&record_dir)), &name)
            }),
        };
        let ledger = self.board.ledger();
        if !exists {
            if prev_task.is_none() {
                ledger.conversation_forget(member.id, of_task).map_err(|e| e.to_string())?;
            }
            return Ok(None);
        }
        if prev_task.is_some() {
            ledger
                .conversation_set(member.id, of_task, &member.harness, &name, SystemClock.now_ms())
                .map_err(|e| e.to_string())?;
        }
        Ok(Some(name))
    }

    pub(super) fn try_start(
        &self,
        member: &Member,
        key: PaneKey,
        pre_seen: Option<SeenTo>,
        pre_checked: &ConvCheck,
    ) -> Result<(LivePane, Arc<PaneHandle>), String> {
        let ledger = self.board.ledger();
        let project = ledger.project(member.project_id).map_err(|e| e.to_string())?.ok_or("its project is gone")?;
        let place = self.place(member, &project, key)?;
        // A member works in its own folder or is not started: a harness started anywhere else
        // would do there whatever it may do without asking.
        if !place.is_dir() {
            return Err(format!("its project's folder, {}, is not a folder", place.display()));
        }
        let harness = self
            .harnesses
            .get(member.harness.as_str())
            .ok_or_else(|| format!("this host has no harness named {}", member.harness))?;

        let launch_dir = self.launch_dir(&project, member, key);

        let socket = self.socket_path.to_string_lossy().into_owned();
        let cf4_dir = self.cfg.cf4.parent().unwrap_or(Path::new("/"));
        let path = cf_base::paths::with_first(cf4_dir, Some(&crate::found::programs_path(&self.cfg.env)));
        let role_in = self.role_in(member, Some(key));
        let role = role_in.word();
        // Whether it does the work with its own hands, as it was at this start: told to the
        // board's tools too, which hand the role's text to a harness that reads it there.
        let own_hands = if member.own_hands { "1" } else { "0" };
        // Issue an opaque revocable per-run grant (`ARCH-02`) bound to `(member.id, key.task, gen)`
        // so a worker terminal can neither forge a sibling task's pass nor call the board after
        // its terminal is accepted, stopped, or failed over.
        let run_gen = self.run_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let grant = format!("rg-{}", Uuid::new_v4());
        let grant_now = SystemClock.now_ms();
        ledger
            .atomic(|| -> Result<(), cf_ledger::LedgerError> {
                ledger.run_grant_revoke_for(member.id, key.task, grant_now)?;
                ledger.run_grant_issue(&grant, member.id, key.task, run_gen, grant_now)
            })
            .map_err(|e| e.to_string())?;
        let mut agent_env = vec![
            ("CF4_SOCKET".to_owned(), socket.clone()),
            ("CF4_MEMBER".to_owned(), grant.clone()),
            ("CF4_ROLE".to_owned(), role.to_owned()),
            ("CF4_OWN_HANDS".to_owned(), own_hands.to_owned()),
            ("PATH".to_owned(), path.to_string_lossy().into_owned()),
        ];
        if let Some(task) = key.task {
            // Informational task number for scripts/diagnostics; never trusted for auth.
            agent_env.push(("CF4_TASK".to_owned(), task.to_string()));
        }
        let held = self.roles_held(member.project_id);
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: self.cfg.cf4.to_string_lossy().into_owned(),
            args: vec!["mcp".to_owned()],
            env: vec![
                ("CF4_SOCKET".to_owned(), socket),
                ("CF4_MEMBER".to_owned(), grant.clone()),
                ("CF4_ROLE".to_owned(), role.to_owned()),
                ("CF4_OWN_HANDS".to_owned(), own_hands.to_owned()),
                // The roles its team holds, for a coordinator's text the board's tools give.
                ("CF4_ROLES".to_owned(), held.iter().map(|role| role.word()).collect::<Vec<_>>().join(",")),
            ],
        };
        let (brief, placed_specs) = self.role_brief_for(&project, member, role_in, &held, true);
        let brief_revision = fnv1a_64(brief.as_bytes());
        let roster_revision = self.roster_revision(project.id);
        // As the harness itself will resolve it: a folder trusted for the launch is named so.
        let cwd = cf_base::paths::canonical(&place).unwrap_or_else(|_| place.clone());
        // The conversation it comes back to: its own for a member that outlives its tasks (the
        // Chief, a lead across its features), its task's for a worker's terminal of that task.
        // For `--after <T-prev>` (`A2-04`), if T-k has no pointer yet, look up T-prev's archived
        // row in `earlier_conversations` for the same `(member, harness)` and persist it onto T-k
        // before launching so chained `--after` tasks need no chain walk.
        let of_task = key.task;
        let fresh = Uuid::new_v4().to_string();
        let kept = if harness.names_a_conversation(&member.args) {
            None
        } else {
            self.conversation_to_take_up(&project, member, of_task, &cwd, harness.as_ref(), pre_checked)?
        };
        let conversation = if harness.names_a_conversation(&member.args) {
            None
        } else {
            Some(match &kept {
                Some(name) => Conversation::TakeUp { name },
                None => Conversation::New { name: &fresh },
            })
        };
        let runs = self.runs_on(member);
        // The person's own settings, for a harness whose launch carries them along: read now,
        // never written.
        let own = crate::launch_files::OwnRead::of(
            crate::history::Folders::of(&self.cfg.env)
                .and_then(|folders| harness.own_settings(&folders.host_env()))
                .as_deref(),
        );
        // Resolve the harness executable BEFORE calling `harness.launch` so launcher wrappers
        // (such as Muse Code's `muse.cmd` -> `muse-bin-<version>.exe`) resolve to their pinned
        // native binary and remaining Windows `.cmd`/`.bat` batch shims are detected up front
        // (`A2-05`, `#14`): Codex and Claude omit multi-KB CLI briefs under a batch shim and
        // return `briefed: false` for safe first-inbox delivery.
        let meta_program = harness.meta().program;
        let pre_resolved = (!meta_program.is_empty())
            .then(|| find_program(&self.cfg.env, meta_program).map(|p| harness.resolve_executable(p)))
            .flatten();
        let via_batch_shim = pre_resolved.as_deref().is_some_and(cf_harness::is_batch_shim);
        let spec = harness.launch(&MemberLaunch {
            conversation,
            model: runs.model.as_deref(),
            effort: runs.effort.as_deref(),
            args: &runs.args,
            cwd: &cwd,
            launch_dir: &launch_dir,
            cf4: &self.cfg.cf4,
            agent_env: &agent_env,
            mcp: Some(&mcp),
            role_brief: &brief,
            own_settings: own.as_own(),
            via_batch_shim,
            specmint: placed_specs.as_ref(),
        });
        let resolved = if spec.program == meta_program {
            pre_resolved.or_else(|| find_program(&self.cfg.env, &spec.program).map(|p| harness.resolve_executable(p)))
        } else {
            find_program(&self.cfg.env, &spec.program).map(|p| cf_harness::resolve_executable(&spec.program, p))
        };
        let Some(program) = resolved else {
            warn_err("revoke_grant_missing_program", ledger.run_grant_revoke_token(&grant, SystemClock.now_ms()));
            return Err(format!("{} is not installed", spec.program));
        };
        if cfg!(windows) && harness.id() == "muse" && cf_harness::is_batch_shim(&program) {
            warn_err("revoke_grant_muse_batch", ledger.run_grant_revoke_token(&grant, SystemClock.now_ms()));
            return Err(format!(
                "Muse Code's Windows launcher ({}) is a batch file with no pinned muse-bin-<version>.exe beside it (cmd.exe/PowerShell strip JSON quotes from -c flags): run `muse --version` once to finish its install or update",
                program.display()
            ));
        }
        // The launch's own files, written fresh each time, its owner's alone (a copy of the
        // person's settings may be among them). A file may be in a folder of the launch
        // folder's (agy's role rule is).
        if let Err(err) = std::fs::remove_dir_all(&launch_dir) {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(op = "remove_launch_dir", error = %err, "board side-effect failed");
            }
        }
        if let Err(e) = crate::launch_files::make_folder(&launch_dir) {
            warn_err("revoke_grant_make_folder", ledger.run_grant_revoke_token(&grant, SystemClock.now_ms()));
            return Err(format!("its launch folder could not be made: {e}"));
        }
        for file in &spec.files {
            if let Err(e) = crate::launch_files::write_file(&file.path, &file.contents) {
                warn_err("revoke_grant_write_file", ledger.run_grant_revoke_token(&grant, SystemClock.now_ms()));
                return Err(format!("{} could not be written: {e}", file.path.display()));
            }
        }

        let mut config = PaneConfig::new(program.to_string_lossy().into_owned(), cwd.to_string_lossy().into_owned())
            .with_env(&self.cfg.env);
        config.args = spec.args;
        config.env = spec.env;
        // The program is written down as a member's in the same moment it is started: nobody
        // who asks whose a caller is gets an answer while it is half done.
        // What the member's earlier terminals left running is seen to first: see
        // [`BoardRuntime::see_to_what_was_left`]. The member is started whatever comes of it.
        let seen_to = pre_seen.unwrap_or_else(|| self.see_to_what_was_left(member.id).unwrap_or_default());
        // What was written down of the member's earlier terminals is forgotten when nothing
        // of theirs is running; while something is, it stays, and this terminal's is added.
        if self.running_of(member.id).is_some_and(|running| running.is_empty()) {
            warn_err("member_processes_forget", self.board.ledger().member_processes_forget(member.id));
        }
        let mut programs = self.programs();
        let pane_id = match self.panes.spawn(config) {
            Ok(id) => id,
            Err(e) => {
                drop(programs);
                warn_err("revoke_grant_spawn", ledger.run_grant_revoke_token(&grant, SystemClock.now_ms()));
                return Err(e.to_string());
            }
        };
        let Some(pane) = self.panes.get(&pane_id) else {
            drop(programs);
            warn_err("revoke_grant_gone", ledger.run_grant_revoke_token(&grant, SystemClock.now_ms()));
            return Err("its pane ended at once".to_owned());
        };
        let mut started_as = None;
        match pane.program() {
            Some(program) => {
                // Read at once, and taken only if it names this host as its starter: a
                // number that has already passed to another process names someone else.
                let identity = self.identities.as_ref().and_then(|identities| {
                    cf_process::identity::of(program.pid).filter(|its| its.starter == identities.me)
                });
                started_as = identity;
                programs.known.push(MemberProgram {
                    member_id: member.id,
                    pane_id: pane_id.clone(),
                    program,
                    identity,
                });
            }
            None => programs.unknown.push((member.id, pane_id.clone())),
        }
        drop(programs);
        // Written down in the store as it starts: everything it starts is known by it, to
        // this host and to one that comes after it.
        if let (Some(identities), Some(its)) = (self.identities.as_ref(), started_as) {
            warn_err(
                "member_process_seen",
                self.board.ledger().member_process_seen(
                    member.id,
                    &cf_ledger::SeenProcess {
                        boot: identities.boot.clone(),
                        pid: its.pid,
                        unique: its.unique,
                        version: its.version,
                        closed: cf_ledger::Closed::No,
                        // The terminal's own program: its rows are known by it.
                        terminal: its.unique,
                    },
                ),
            );
        }
        // The conversation it is started on is written down once its harness has got as far
        // as idle, where the harness is in the one the launch asked for: one that ended as
        // it started began no conversation to come back to.
        let to_keep = match (spec.conversation, conversation) {
            (Named::AsAsked, Some(Conversation::New { name })) => {
                Some((of_task, member.harness.clone(), name.to_owned()))
            }
            _ => None,
        };
        // A conversation taken up: what this terminal is started on is written down with it, to
        // tell the person's own /model in it from the board's at the next reopen.
        if spec.conversation != Named::NotKept && matches!(conversation, Some(Conversation::TakeUp { .. })) {
            warn_err(
                "conversation_launched_take_up",
                ledger.conversation_launched(
                    member.id,
                    of_task,
                    runs.model.as_deref(),
                    runs.effort.as_deref(),
                    SystemClock.now_ms(),
                ),
            );
        }
        Ok((
            LivePane {
                pane_id,
                grant,
                telling: Telling::with_enter_again(
                    way_of(&spec.door),
                    spec.status.settle_ms,
                    harness.meta().timing.enter_again,
                    self.now_ms(),
                ),
                door: spec.door,
                command_running: false,
                refusal_check: false,
                refusal_seq: 0,
                error_check: false,
                error_seq: 0,
                briefed: spec.briefed,
                brief_revision,
                roster_revision,
                has_read: false,
                had_person_input: false,
                started_on: (member.harness.clone(), runs),
                supports_mcp: harness.meta().capabilities.supports_mcp,
                last_reply: spec.last_reply,
                last_seen_reply: None,
                read_this_turn: None,
                to_keep,
                named_by_the_agent: (spec.conversation == Named::FromTheAgent && conversation.is_some())
                    .then(|| (of_task, member.harness.clone())),
                named_by_its_record: (spec.conversation == Named::FromItsRecord && conversation.is_some())
                    .then(|| (of_task, member.harness.clone())),
                launched_at_ms: SystemClock.now_ms(),
                took_up: (spec.conversation != Named::NotKept
                    && matches!(conversation, Some(Conversation::TakeUp { .. })))
                .then_some(of_task),
                turn_began_ms: None,
                left: said_line(&seen_to.ended, &seen_to.others),
                ended_at_start: seen_to.ended,
                cut_turn_at_start: None,
                others_at_start: seen_to.others,
                told_trust: false,
            },
            pane,
        ))
    }
}

/// Outcome of recovering an unacted message read immediately before a host crash or restart
/// (`CutBy::Host`, `REL-04`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CutTurnRecovery {
    /// No unread message was waiting on this pane, so the cut message was marked unread for direct
    /// re-delivery once.
    Requeued(i64),
    /// An unread message is already queued on this pane, so the cut message was NOT pushed ahead
    /// of it; instead, a single notice is attached to the terminal's first inbox `standing` block.
    StandingNotice { message_id: i64, notice: String },
}

/// Recovers an unacted message read immediately before a host crash or restart (`CutBy::Host`)
/// and consumes the `turns_under_way` marker atomically so it never loops twice (`REL-04`).
///
/// - When no unread message is waiting on `task`, marks the cut message unread so the reopened
///   terminal receives it automatically.
/// - When an unread message is already waiting (e.g. a newer message from the person or a worker's
///   `started_again` nudge), keeps FIFO order intact and returns a single deduplicated notice
///   referencing `m-<n>` to attach to the terminal's first `cf4 inbox` `standing` output.
pub(super) fn recover_cut_turn(
    ledger: &cf_ledger::Ledger,
    member_id: i64,
    task: Option<i64>,
) -> Result<Option<CutTurnRecovery>, cf_ledger::LedgerError> {
    ledger.atomic(|| {
        let Some((_began_ms, read_msg, cut_by)) = ledger.turn_under_way(member_id)? else {
            return Ok(None);
        };
        let loaded = match read_msg {
            Some(msg_id) => ledger.message(msg_id)?,
            None => None,
        };
        let belongs_to_pane = match (task, &loaded) {
            (Some(tid), Some(msg)) => msg.task_id == Some(tid),
            _ => true,
        };
        if !belongs_to_pane {
            return Ok(None);
        }
        let mut recovery = None;
        if cut_by == text::CutBy::Host.code() {
            if let Some(msg) = loaded {
                if msg.to == cf_ledger::Party::Member(member_id)
                    && msg.read_at_ms.is_some()
                    && msg.withheld.is_none()
                    && message_still_needs_turn(ledger, task, &msg)?
                {
                    let unread = ledger.unread_for_member(member_id)?;
                    let has_unread = match task {
                        Some(tid) => unread.iter().any(|m| m.task_id == Some(tid)),
                        None => !unread.is_empty(),
                    };
                    if has_unread {
                        recovery = Some(CutTurnRecovery::StandingNotice {
                            message_id: msg.id,
                            notice: cut_turn_notice_body(&msg),
                        });
                    } else {
                        ledger.mark_unread(msg.id)?;
                        recovery = Some(CutTurnRecovery::Requeued(msg.id));
                    }
                }
            }
        }
        ledger.turn_ended(member_id)?;
        Ok(recovery)
    })
}

fn cut_turn_notice_body(msg: &cf_ledger::Message) -> String {
    let label = cf_proto::board::message_label(msg.id);
    let preview: String = msg.body.lines().next().unwrap_or_default().trim().chars().take(160).collect();
    if preview.is_empty() {
        format!(
            "Your earlier terminal stopped before finishing its turn on {label}. \
             Check whether anything from {label} still needs your attention."
        )
    } else {
        format!(
            "Your earlier terminal stopped before finishing its turn on {label} ({preview:?}). \
             Check whether anything from {label} still needs your attention."
        )
    }
}

fn message_still_needs_turn(
    ledger: &cf_ledger::Ledger,
    pane_task: Option<i64>,
    msg: &cf_ledger::Message,
) -> Result<bool, cf_ledger::LedgerError> {
    if msg.kind == cf_proto::MessageKind::Nudge {
        return Ok(false);
    }
    if let Some(tid) = pane_task {
        // `Board::standing_task` already re-delivers every `MessageKind::Task` (the initial brief
        // and any sent-back rework notes) on the worker's first inbox read after restart;
        // re-queuing the initial Task would suppress `You hold T-<n>`.
        if msg.kind == cf_proto::MessageKind::Task {
            return Ok(false);
        }
        return Ok(ledger.task(tid)?.is_some_and(|t| t.state == cf_proto::TaskState::Working));
    }
    match msg.kind {
        cf_proto::MessageKind::Question => {
            Ok(!ledger.answered_question_ids_for_person(msg.project_id)?.contains(&msg.id))
        }
        cf_proto::MessageKind::Result => match msg.task_id {
            Some(tid) => Ok(ledger
                .task(tid)?
                .is_some_and(|t| matches!(t.state, cf_proto::TaskState::Done | cf_proto::TaskState::Finished))),
            None => Ok(true),
        },
        _ => Ok(true),
    }
}
