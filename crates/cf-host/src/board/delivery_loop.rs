use super::*;

impl BoardRuntime {
    /// Runs the delivery passes for as long as the host lives, sleeping indefinitely on `Notify`
    /// when idle and using exact next-deadline `sleep_until` when timers are active (`ARCH-23`).
    pub async fn run(self: Arc<Self>, mut shutdown: tokio::sync::watch::Receiver<bool>) {
        loop {
            if *shutdown.borrow() {
                break;
            }
            let deadline = {
                let me = Arc::clone(&self);
                match tokio::task::spawn_blocking(move || {
                    let pass_instant = Instant::now();
                    let pass_now = me.uptime_ms();
                    me.deliver();
                    me.next_delivery_deadline(pass_now, pass_instant)
                })
                .await
                {
                    Ok(deadline) => deadline,
                    Err(_) => break,
                }
            };
            match deadline {
                Some(until) => {
                    let sleep_at = tokio::time::Instant::from_std(until);
                    tokio::select! {
                        _ = shutdown.changed() => break,
                        _ = self.wake.notified() => {}
                        _ = tokio::time::sleep_until(sleep_at) => {}
                    }
                }
                None => {
                    tokio::select! {
                        _ = shutdown.changed() => break,
                        _ = self.wake.notified() => {}
                    }
                }
            }
        }
    }

    /// Computes the earliest future instant at which a time-based delivery or process-recording
    /// transition may become due without any external event (`ARCH-23`), or a cooldown that
    /// holds work back in line ends (`A11-06`). Returns `None` when the host is idle so `run()`
    /// sleeps indefinitely on `Notify`.
    pub(super) fn next_delivery_deadline(&self, pass_now: UptimeMs, pass_instant: Instant) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        let mut consider = |at: Instant| {
            earliest = Some(earliest.map_or(at, |cur| cur.min(at)));
        };
        let mut any_in_turn = false;
        let mut file_doors = Vec::new();
        // The earliest end of a spent quota's rest that a terminal left in its error waits for
        // (board clock), whether or not anything waits in line for it.
        let mut quota_error_until: Option<EpochMs> = None;
        {
            let slots = self.slots();
            for slot in slots.values() {
                let Some(live) = slot.live.as_ref() else {
                    continue;
                };
                if live.telling.in_turn() {
                    any_in_turn = true;
                }
                if let Some(at) = live.quota_error_until_ms {
                    quota_error_until = Some(quota_error_until.map_or(at, |was| was.min(at)));
                }
                if let Some(deadline_ms) = live.telling.next_deadline_ms(pass_now.as_u64()) {
                    let delta = UptimeMs::from_raw(deadline_ms).saturating_sub(pass_now);
                    consider(pass_instant + Duration::from_millis(delta));
                }
                if let Some(early) = live.early_read.filter(|early| early.deliver_at > pass_now) {
                    consider(pass_instant + Duration::from_millis(early.deliver_at.saturating_sub(pass_now)));
                }
                if let DeliveryDoor::File { path } = &live.door {
                    file_doors.push(path.clone());
                }
            }
        }
        if file_doors.iter().any(|path| path.exists()) {
            consider(Instant::now() + DOOR_POLL);
        }
        if any_in_turn && self.identities.is_some() {
            let last = *self.written_down.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            consider(last + recovery::WRITE_DOWN_EVERY);
        }
        if self.turn_contended.swap(false, std::sync::atomic::Ordering::AcqRel) {
            consider(Instant::now() + Duration::from_millis(25));
        }
        // A cooldown is kept by the board's wall clock (epoch ms); `pass_now` counts from this
        // host's start. Always schedule from the merged `rest_ends_at` so a timer wakeup just
        // before `until_ms` that crosses `until_ms` during `deliver()` is never dropped (`T-134 F-03`).
        let next_until = {
            let found = self.board.next_cooldown_expiry().ok().flatten().map(EpochMs::from_raw);
            let mut rest_ends_at = self.rest_ends_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(until_ms) = found {
                *rest_ends_at = Some(match *rest_ends_at {
                    Some(at) if at > EpochMs::from_raw(0) => at.min(until_ms),
                    _ => until_ms,
                });
            }
            rest_ends_at.filter(|&at| at > EpochMs::from_raw(0))
        };
        if let Some(until_ms) = next_until {
            let wait_ms = until_ms.saturating_sub(self.wall_now());
            consider(Instant::now() + Duration::from_millis(wait_ms));
        }
        // Kept by the board's wall clock too. Each pass takes every one that is due
        // ([`Self::quota_recoveries_due`]), so one in the past never wakes a pass again.
        if let Some(until_ms) = quota_error_until {
            let wait_ms = until_ms.saturating_sub(self.wall_now());
            consider(Instant::now() + Duration::from_millis(wait_ms));
        }
        earliest
    }

    /// The terminals left in a spent quota's error whose quota has reset, to be started again on
    /// their conversations now ([`Self::recover_after_quota_rest`]): each with something to
    /// read, or holding a task under way (a worker cut off in the middle of its turn, which is
    /// written one line as it starts again). Each that is due (or waits for something unread,
    /// `quota_recover_on_unread`) is taken here, whatever comes of it, so it is tried once for
    /// the refusal that set it. Passed over (and forgotten): a terminal no longer in its error,
    /// and one of a member gone, stopped or of a paused project. One whose member still rests
    /// (a later refusal on the same quota bucket made the rest longer) is looked at again when
    /// that rest ends; one with nothing to read and no task under way (a Chief's or a lead's,
    /// whose workers' results and questions come later) waits for the first thing that arrives.
    pub(super) fn quota_recoveries_due(&self) -> Vec<(PaneKey, String)> {
        let now = self.wall_now();
        let due: Vec<(PaneKey, String)> = {
            let mut slots = self.slots();
            slots
                .iter_mut()
                .filter_map(|(key, slot)| {
                    let live = slot.live.as_mut()?;
                    let due = live.quota_error_until_ms.is_some_and(|at| at <= now) || live.quota_recover_on_unread;
                    if !due {
                        return None;
                    }
                    live.quota_error_until_ms = None;
                    live.quota_recover_on_unread = false;
                    (live.telling.state() == Some(ProgramState::Error)).then(|| (*key, live.pane_id.clone()))
                })
                .collect()
        };
        if due.is_empty() || self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return Vec::new();
        }
        // Looked at outside `slots()`: the ledger first, never under it.
        let mut recover = Vec::new();
        for (key, pane_id) in due {
            let Ok(Some(member)) = self.board.ledger().member(key.member) else {
                continue;
            };
            if member.left || member.stopped || self.is_paused(member.project_id) {
                continue;
            }
            match self.board.active_cooldown(member.id) {
                Ok(None) => {}
                Ok(Some(rest)) => {
                    self.quota_rearm(key, &pane_id, EpochMs::from_raw(rest.until_ms));
                    continue;
                }
                Err(err) => {
                    tracing::warn!(member_id = member.id, error = %err, "quota recovery: cooldown unread");
                    continue;
                }
            }
            if self.next_unread(key).is_some() || self.holds_working_task(&member, key) {
                recover.push((key, pane_id));
                continue;
            }
            let mut slots = self.slots();
            let live = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| {
                live.pane_id == pane_id
                    && live.quota_error_until_ms.is_none()
                    && live.telling.state() == Some(ProgramState::Error)
            });
            if let Some(live) = live {
                live.quota_recover_on_unread = true;
            }
        }
        recover
    }

    /// Sets `key`'s terminal, while it is still `pane_id` and nothing set it anew, to be looked
    /// at again as its member's rest ends at `until_ms`.
    fn quota_rearm(&self, key: PaneKey, pane_id: &str, until_ms: EpochMs) {
        let mut slots = self.slots();
        let live = slots
            .get_mut(&key)
            .and_then(|slot| slot.live.as_mut())
            .filter(|live| live.pane_id == pane_id && live.quota_error_until_ms.is_none());
        if let Some(live) = live {
            live.quota_error_until_ms = Some(until_ms);
            live.quota_recover_on_unread = false;
        }
    }

    /// Whether `key` is a task's terminal of a member that takes tasks, and that task is held by
    /// the member and under way (`Working`): cut off in the middle of its turn, with nothing to
    /// read there, it is what `Board::started_again` writes a line for.
    pub(super) fn holds_working_task(&self, member: &Member, key: PaneKey) -> bool {
        let Some(task_id) = key.task else {
            return false;
        };
        member.role.takes_tasks()
            && self
                .board
                .ledger()
                .task(task_id)
                .ok()
                .flatten()
                .is_some_and(|task| task.assignee == Some(member.id) && task.state == cf_proto::TaskState::Working)
    }

    /// Ends a terminal left in a spent quota's error once its rest is over, so that the next
    /// pass starts it again on its conversation ([`Self::start_for`]) and it reads what waits
    /// for it; a worker cut off in the middle of its task, with nothing to read there, is
    /// written one line about it (`Board::started_again`) once its terminal is ended. Looked at
    /// again under a short hold of the board's turn (nothing the person does comes between the
    /// look and itself), then ended with the turn let go, and only while `pane_id` is still the
    /// pane there: a terminal the person started again meanwhile is never ended, nor written
    /// to. A member that rests again is looked at again when that rest ends. Says whether it
    /// was ended.
    pub(super) fn recover_after_quota_rest(&self, key: PaneKey, pane_id: &str) -> bool {
        let detached = {
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
                return false;
            }
            let still = self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| {
                live.pane_id == pane_id && !live.command_running && live.telling.state() == Some(ProgramState::Error)
            });
            let Ok(Some(member)) = self.board.ledger().member(key.member) else {
                return false;
            };
            if !still || member.left || member.stopped || self.is_paused(member.project_id) {
                return false;
            }
            match self.board.active_cooldown(member.id) {
                Ok(None) => {}
                Ok(Some(rest)) => {
                    self.quota_rearm(key, pane_id, EpochMs::from_raw(rest.until_ms));
                    return false;
                }
                Err(_) => return false,
            }
            if self.next_unread(key).is_none() && !self.holds_working_task(&member, key) {
                return false;
            }
            let Some(live) =
                self.slots().get_mut(&key).and_then(|slot| slot.live.take_if(|live| live.pane_id == pane_id))
            else {
                return false;
            };
            self.detach_pane(key, Some(live))
        };
        self.end_taken_pane(key, detached);
        tracing::info!(
            member_id = key.member,
            task_id = key.task,
            pane_id,
            "quota rest over: terminal ended to start again on its conversation"
        );
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.failed_starts = 0;
            slot.start_error = None;
            slot.told_unread = false;
            slot.attention_until_ms = None;
        }
        // Cut off in the middle of its task with nothing to read: the line that has it read
        // its task as it stands, and that the next pass starts its terminal for.
        if self.next_unread(key).is_none() {
            warn_err("started_again", self.board.started_again(key.member, key.task));
        }
        self.wake.notify_one();
        self.announce(key.member);
        true
    }

    /// The person's "Try again now" (`MemberStart`) for `members`, their rests just cleared: a
    /// terminal of theirs left in its error is started again by the next pass
    /// ([`Self::quota_recoveries_due`]): one on a spent quota not at its reset, and one on credit
    /// spent or another error, which is never started again by itself, now that the person asks.
    pub(super) fn quota_recovery_now(&self, members: &[i64]) {
        let mut slots = self.slots();
        for (key, slot) in slots.iter_mut().filter(|(key, _)| members.contains(&key.member)) {
            if let Some(live) = slot
                .live
                .as_mut()
                .filter(|live| live.quota_error_until_ms.is_some() || live.telling.state() == Some(ProgramState::Error))
            {
                tracing::debug!(member_id = key.member, task_id = key.task, "quota recovery due now");
                live.quota_error_until_ms = Some(EpochMs::from_raw(0));
            }
        }
    }

    /// A cooldown that held work back in line has ended: each free slot is given what waits
    /// for it, and whoever is given something is started by this same pass (`A11-06`).
    pub(super) fn give_after_rest(&self) {
        let due = {
            let rest_ends_at = self.rest_ends_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            rest_ends_at.is_some_and(|at| at <= self.wall_now())
        };
        if !due {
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
        let given = self.board.give_all_in_line();
        if let Ok(projects) = &given {
            *self.rest_ends_at.lock().unwrap_or_else(std::sync::PoisonError::into_inner) = None;
            for project in projects {
                self.touched(project);
            }
        }
        warn_err("give_after_rest", given);
    }

    /// Writes human input to a pane and updates `Telling`/`UnsentInput` atomically under the
    /// pane's `PaneInputOwner` gate so automated Enter can never race with human typing (`ARCH-04`).
    pub fn write_person_input(&self, pane_id: &str, bytes: &[u8]) -> Result<(), (&'static str, String)> {
        let Some(pane) = self.panes.get(pane_id) else {
            return Err(("pane-not-found", format!("unknown pane {pane_id}")));
        };
        let gate = self.input_owner.gate(pane_id);
        let _held = gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        pane.write_input(bytes).map_err(|e| ("write-failed", e.to_string()))?;
        // What the window's terminal reports by itself (focus, the pointer) reaches the harness
        // that asked for it, and is not the person typing.
        if !cf_engine::is_report(bytes) {
            let submitted = {
                let mut slots = self.slots();
                slots.values_mut().filter_map(|slot| slot.live.as_mut()).find(|live| live.pane_id == pane_id).and_then(
                    |live| {
                        live.had_person_input = true;
                        let early =
                            live.early_read.filter(|read| read.next_line && live.telling.line_waits_for_enter());
                        live.telling.keys(self.uptime_ms().as_u64(), bytes);
                        early.filter(|_| !live.telling.line_waits_for_enter())
                    },
                )
            };
            if let Some(read) = submitted {
                let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(live) =
                    self.slots().values_mut().filter_map(|slot| slot.live.as_mut()).find(|live| live.pane_id == pane_id)
                {
                    live.submitted_after_read(read);
                }
            }
            self.wake.notify_one();
        }
        Ok(())
    }

    /// Resizes a pane serialized with human and automated writes through `PaneInputOwner` (`ARCH-04`).
    pub fn resize_pane(&self, pane_id: &str, cols: u16, rows: u16) -> Result<(), (&'static str, String)> {
        let Some(pane) = self.panes.get(pane_id) else {
            return Err(("pane-not-found", format!("unknown pane {pane_id}")));
        };
        let gate = self.input_owner.gate(pane_id);
        let _held = gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        pane.resize(cols, rows).map_err(|e| ("resize-failed", e.to_string()))
    }

    /// The newest message that waits in a terminal.
    pub(super) fn newest_unread(&self, key: PaneKey) -> Option<i64> {
        self.board.newest_unread(key.member, key.task).ok().flatten()
    }

    /// The message a terminal is brought next: the head of what waits there. It is told of
    /// this one, reads this one, and is told of the next when its turn has ended.
    pub(super) fn next_unread(&self, key: PaneKey) -> Option<i64> {
        self.board.next_unread(key.member, key.task).ok().flatten()
    }

    /// Looks whether whoever leads a member wrote to it, in this terminal of its, since the
    /// last pass: the person, or the Chief to a worker. That is a new try at a terminal that
    /// was told and did not read: it is told again of what waits at its head, and if that
    /// comes to nothing too, it is said again. What others write behind an unread message is
    /// not a new try: a Chief that does not read is not typed to again for each result that
    /// arrives, at a turn each, and the person is told of it once, however many wait.
    pub(super) fn more_may_have_arrived(&self, key: PaneKey) {
        let newest = self.newest_unread(key);
        {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            if newest <= slot.newest_seen {
                return;
            }
            slot.newest_seen = newest;
        }
        let ledger = self.board.ledger();
        // Whoever leads the member: the person, or the owner of the work it holds there. The
        // board's rule says who that is.
        let from_who_leads_it =
            match (newest.and_then(|id| ledger.message(id).ok().flatten()), ledger.member(key.member).ok().flatten()) {
                (Some(message), Some(member)) => {
                    let member = cf_ledger::Member { scope: key.task, ..member };
                    self.board.leads_it(&member, message.from).unwrap_or(false)
                }
                _ => false,
            };
        if !from_who_leads_it {
            return;
        }
        if let Some(slot) = self.slots().get_mut(&key) {
            if let Some(live) = slot.live.as_mut() {
                live.telling.more_arrived();
            }
            if slot.told_kind == Some(GaveUp::NotRead) {
                slot.told_unread = false;
            }
        }
    }

    /// One pass: every terminal that has something unread is started, told, or left as it
    /// is. What to do is the telling's to say; this only does it.
    pub(super) fn deliver(self: &Arc<Self>) {
        self.write_down_those_in_a_turn();
        // Expired operation receipts: on the first pass, then once an hour of uptime.
        self.prune_receipts_when_due();
        self.give_after_rest();
        // A terminal left in a spent quota's error, its rest over, is ended off this pass and
        // the board's turn, and a later pass starts it again on its conversation. Not told
        // anything by this pass meanwhile. One that was not ended after all, with something to
        // read, has a pass of its own: what this one passed over is not left waiting.
        let mut recovering = HashSet::new();
        for (key, pane_id) in self.quota_recoveries_due() {
            recovering.insert(key);
            let me = Arc::clone(self);
            self.rt.spawn_blocking(move || {
                let ended = me.recover_after_quota_rest(key, &pane_id);
                let closing = me.closing.load(std::sync::atomic::Ordering::SeqCst);
                if !ended && !closing && me.next_unread(key).is_some() {
                    me.wake.notify_one();
                }
            });
        }
        // A terminal of a task its member no longer holds (accepted, or given to another by a
        // path that did not end it) is ended, and forgotten.
        self.end_what_is_held_no_more();
        // A terminal that could not take its conversation up is started once more, on a new
        // one: whether or not anything waits for it, and in a paused project too, for it is
        // the same start the person asked for.
        let again: Vec<PaneKey> = self
            .slots()
            .iter()
            .filter(|(_, slot)| slot.start_as_new && slot.live.is_none())
            .map(|(key, _)| *key)
            .collect();
        for key in again {
            self.start_as_new(key);
        }
        // A Switch that waits for its Chief's or lead's turn to end.
        for (member_id, _) in self.board.ledger().switches().unwrap_or_default() {
            self.switch_when_at_rest(member_id);
        }
        // A manual worker backup move (`cf4 team use-backup` without `--now`) waiting for rest.
        let deferred_moves: Vec<PaneKey> = self
            .slots()
            .iter()
            .filter(|(key, slot)| key.task.is_some() && slot.move_to_backup_at_rest.is_some())
            .map(|(key, _)| *key)
            .collect();
        for key in deferred_moves {
            self.move_worker_to_backup_at_rest(key);
        }
        // A Chief or a lead changed within its harness, once its terminal is at rest.
        let changed: Vec<i64> = self
            .slots()
            .iter()
            .filter(|(key, slot)| key.task.is_none() && slot.change_at_rest)
            .map(|(key, _)| key.member)
            .collect();
        for member_id in changed {
            self.change_at_rest(member_id);
        }
        let Ok(members) = self.board.ledger().members_with_unread() else {
            return;
        };
        for member_id in members {
            let Ok(Some(member)) = self.board.ledger().member(member_id) else {
                continue;
            };
            for key in self.keys_of(&member) {
                if recovering.contains(&key) || self.next_unread(key).is_none() {
                    continue;
                }
                let has_pane = self.slots().get(&key).is_some_and(|slot| slot.live.is_some());
                self.more_may_have_arrived(key);
                if has_pane {
                    self.step(key);
                } else {
                    self.start_for(key);
                }
                self.tell_of_what_did_not_arrive(key);
            }
        }
    }

    /// When the board has stopped trying to get what is unread to a worker's terminal, whoever
    /// decides on its task is told, once: it told the terminal as often as it does and nothing
    /// came of it, or the terminal could not be started. Reasons that wait on the person, on
    /// work under way or on a moment passing are not this.
    pub(super) fn tell_of_what_did_not_arrive(&self, key: PaneKey) {
        let newest = self.next_unread(key);
        let Ok(Some(member)) = self.board.ledger().member(key.member) else {
            return;
        };
        // A worker that holds no task reads what waits with its next task: that is how it
        // is, nobody is at fault, and nothing anybody could run would change it.
        if !self.has_place_for(&member, key) {
            return;
        }
        // In a paused project nothing was tried: nobody is told that a member was not reached
        // while its terminal is not there. The project's own line says it is paused.
        let has_pane = self.slots().get(&key).is_some_and(|slot| slot.live.is_some());
        if has_pane && self.sibling_owns_turn(key).unwrap_or(true) {
            // A sibling's turn is a temporary hold, never failed delivery.
            return;
        }
        if !has_pane && self.is_paused(member.project_id) {
            return;
        }
        // A member the person stopped is never started by the board: what is written to it
        // waits, and whoever wrote hears of it.
        let stopped = member.stopped;
        let gave_up: Option<(String, GaveUp)> = {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            let gave_up = match &slot.live {
                Some(live) => live
                    .telling
                    .held(self.uptime_ms().as_u64(), newest)
                    .and_then(|hold| Some((hold.reason().to_owned(), hold.gave_up()?))),
                None if stopped => Some((String::new(), GaveUp::Stopped)),
                // Its task is on its way to the backup, whose giver is told of that instead.
                None if slot.moving => None,
                None if slot.failed_starts >= START_TRIES => {
                    slot.start_error.clone().map(|why| (why, GaveUp::NotStarted))
                }
                None => None,
            };
            match gave_up {
                // A terminal that was stuck and is no longer (the person had a hand in it,
                // or its harness got going): that spell is over, and if it sticks again
                // that is said again.
                None => {
                    if slot.told_kind == Some(GaveUp::Stuck) {
                        slot.told_unread = false;
                        slot.told_kind = None;
                    }
                    None
                }
                // Said once for each such spell, however much more is written to it
                // meanwhile: a line that changes nothing brings no second note, and what
                // waits behind an unread message does not bring one each. A spell ends
                // when the member reads, is started, or (told and not read) is written to
                // by whoever leads it.
                Some(_) if std::mem::replace(&mut slot.told_unread, true) => None,
                Some((why, how)) => {
                    slot.told_kind = Some(how);
                    Some((why, how))
                }
            }
        };
        let Some((why, gave_up)) = gave_up else {
            return;
        };
        let written = if self.board.work_under_way(key.member, key.task).unwrap_or(false) {
            // Told of by its task, and marked there: a host started again finds the mark.
            self.board.tell_of(key.member, key.task, &Trouble::NotReached { why: &why, gave_up })
        } else {
            // The Chief, or a worker that holds no work under way there.
            self.board.tell_of_member(key.member, key.task, &why, gave_up)
        };
        if let Ok(true) = written {
            self.announce(key.member);
            // Whoever was written to is told in turn.
            self.wake.notify_one();
        }
    }

    /// Asks the member's telling what to do now, and does it, serialized under the pane's
    /// `PaneInputOwner` gate taken BEFORE `self.slots()`: human typing, resizes, and automated
    /// delivery share one strict lock order and never race (`ARCH-04`). What is about to be
    /// written is recorded in the telling before `slots()` is
    /// let go, so a turn the write starts (OSC 7501 `working`, heard while the write is under
    /// way) finds it recorded; the write itself is made under the gate alone, so a pane slow
    /// to take its input holds up no other; a write that fails is undone (`telling.failed()`,
    /// `A11-08`). A pane whose gate is held (a person's write that blocks) is skipped this pass.
    pub(super) fn step(self: &Arc<Self>, key: PaneKey) {
        self.step_at(key, || self.uptime_ms());
    }

    pub(super) fn step_at(self: &Arc<Self>, key: PaneKey, now: impl FnOnce() -> UptimeMs) {
        /// What is written once `slots()` is let go.
        enum Write {
            Line(Option<Arc<PaneHandle>>, &'static [u8]),
            Enter(Option<Arc<PaneHandle>>),
            /// To the door's file: whole or not at all, the extension never reads half a line.
            File(PathBuf, &'static str),
        }
        let (pane_id, file) = {
            let slots = self.slots();
            let Some(live) = slots.get(&key).and_then(|slot| slot.live.as_ref()) else {
                return;
            };
            if live.command_running || live.refusal_check || live.error_check {
                return;
            }
            let file = match &live.door {
                DeliveryDoor::File { path } => Some(path.clone()),
                _ => None,
            };
            (live.pane_id.clone(), file)
        };
        let gate = self.input_owner.gate(&pane_id);
        let _held = match gate.try_lock() {
            Ok(held) => held,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                // Tried again in a moment, not waited for here.
                self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                return;
            }
        };
        let door_full = file.is_some_and(|path| path.exists());
        // A read and the reservation of the next delivery must be ordered.
        // Release the board turn before any potentially blocking pane write.
        let turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                return;
            }
        };
        let sibling = self.sibling_owns_turn(key).unwrap_or(true);
        let newest = if sibling { None } else { self.next_unread(key) };
        let now = now();
        let (before, read_before, early_before, after, write) = {
            let mut slots = self.slots();
            let Some(live) =
                slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id)
            else {
                return;
            };
            if live.command_running || live.refusal_check || live.error_check {
                return;
            }
            // Only an Enter already owed to a line in the prompt may go
            // through while a sibling owns the member's sole marker.
            if sibling && !live.telling.line_waits_for_enter() {
                return;
            }
            let pointer = text::pointer(live.supports_mcp);
            let before = live.telling.clone();
            let read_before = live.read_this_turn.clone();
            let early_before = live.early_read;
            // Keep any Enter owed to a line in the prompt. After one grace
            // period an otherwise writable but silent pane may be told again.
            // Expiry alone never retires the receipt.
            let newest = newest.filter(|_| early_before.is_none_or(|early| now >= early.deliver_at));
            let write = match live.telling.next(now.as_u64(), newest, door_full) {
                Step::Nothing => return,
                Step::TypeLine { upto } => {
                    live.telling.line_typed(now.as_u64(), upto);
                    if early_before.is_none() {
                        live.read_this_turn = None;
                    }
                    Write::Line(self.panes.get(&live.pane_id), pointer.as_bytes())
                }
                Step::PressEnter => {
                    live.telling.enter_pressed(now.as_u64());
                    Write::Enter(self.panes.get(&live.pane_id))
                }
                Step::HandIn { upto } => {
                    let DeliveryDoor::File { path } = &live.door else {
                        return;
                    };
                    let path = path.clone();
                    live.telling.file_write_started(now.as_u64(), upto);
                    if early_before.is_none() {
                        live.read_this_turn = None;
                    }
                    Write::File(path, pointer)
                }
                Step::Run { session, upto } => {
                    let DeliveryDoor::Command { program, args, .. } = &live.door else {
                        return;
                    };
                    let filled: Vec<String> =
                        args.iter().map(|arg| arg.replace("{session}", &session).replace("{line}", pointer)).collect();
                    let program = program.clone();
                    let pane_id = live.pane_id.clone();
                    // Run on a thread of its own, with a limit: a command that hangs holds up
                    // this member alone, and not for long.
                    let me = Arc::clone(self);
                    let started = std::thread::Builder::new().name("cf-door-command".to_owned()).spawn(move || {
                        let program = find_program(&me.cfg.env, &program)
                            .and_then(|p| cf_harness::resolve_executable(&program, p).ok());
                        let path = crate::found::programs_path(&me.cfg.env);
                        // `None`: it did not end in time, and whether it handed the line in
                        // is not known.
                        let ended_well = match program {
                            None => Some(false),
                            Some(program) => {
                                let command = cf_process::Program::new(program).args(filled).env("PATH", path);
                                match command.ended_within(COMMAND_LIMIT) {
                                    Ok(Some(code)) => Some(code == 0),
                                    Ok(None) => None,
                                    Err(_) => Some(false),
                                }
                            }
                        };
                        me.command_ended(key, &pane_id, ended_well, early_before);
                    });
                    match started {
                        Ok(_) => {
                            live.command_running = true;
                            live.telling.command_started(upto);
                            if early_before.is_none() {
                                live.read_this_turn = None;
                            }
                        }
                        Err(_) => live.telling.failed(),
                    }
                    drop(slots);
                    drop(_held);
                    drop(turn);
                    self.announce(key.member);
                    return;
                }
            };
            (before, read_before, early_before, live.telling.clone(), write)
        };
        drop(turn);
        let typing_line = matches!(write, Write::Line(..));
        let file_write = matches!(write, Write::File(..));
        let written = match write {
            Write::Line(pane, bytes) => pane.is_some_and(|pane| pane.write_input(bytes).is_ok()),
            Write::Enter(pane) => pane.is_some_and(|pane| pane.write_input(b"\r").is_ok()),
            Write::File(path, pointer) => {
                let mut partial = path.clone().into_os_string();
                partial.push(".partial");
                std::fs::write(&partial, pointer).is_ok() && std::fs::rename(&partial, &path).is_ok()
            }
        };
        if file_write || !written || early_before.is_some() {
            // The input gate orders this result with the next keystroke.
            // Rejoin the board turn only after I/O. Working, Done or a new
            // read during the write may already have taken over this pane.
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut slots = self.slots();
            if let Some(live) =
                slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id)
            {
                // Restore the exact pre-write snapshot only if nothing else (such as OSC 7501
                // `Working`) advanced `telling` while `slots()` was released (`T-132 #2`).
                if !written && live.telling == after && live.early_read == early_before {
                    live.telling = before;
                    live.read_this_turn = read_before;
                } else {
                    // Finish the file reservation even if the previous turn took its receipt.
                    let delivered = if file_write { live.telling.file_write_ended(written) } else { written };
                    if let Some(early) = early_before.filter(|_| delivered && live.early_read == early_before) {
                        if typing_line {
                            live.early_read = Some(EarlyRead { next_line: true, ..early });
                        } else if file_write || early.next_line {
                            live.submitted_after_read(early);
                        }
                    }
                }
            }
        }
        drop(_held);
        self.announce(key.member);
    }

    /// The harness's own command for handing a line in is over. `ended_well` is `None` when
    /// it was stopped at its limit: it may have handed the line in before that, so the line
    /// is not typed on top; a turn that does not follow is what says it was not.
    fn command_ended(&self, key: PaneKey, pane_id: &str, ended_well: Option<bool>, prior: Option<EarlyRead>) {
        {
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut slots = self.slots();
            let Some(live) =
                slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id)
            else {
                return;
            };
            live.command_running = false;
            if live.telling.command_ended(self.uptime_ms().as_u64(), ended_well) {
                if let Some(early) = prior {
                    live.submitted_after_read(early);
                }
            }
        }
        self.wake.notify_one();
        self.announce(key.member);
    }
}
