use super::*;
use cf_engine::telling::ROLE_BOOT_HEAD;
use member_link::{FirstEvent, LinkState};

/// Bound under the turn when a lost link is taken. The cleanup job cannot
/// select another pane, even if this key has already been reused.
pub(super) struct TakenLink {
    key: PaneKey,
    pane_id: String,
    run_gen: i64,
}

#[derive(PartialEq, Eq)]
enum MayStep {
    Ordinary,
    FirstOnly,
    Hold,
}

/// The same read-only gate protects reservation, timers and missed-read accounting.
/// Telling::next can retire a delivery even when it returns Nothing.
fn may_step(live: &LivePane) -> MayStep {
    if live.telling.prompt_held() {
        return MayStep::Hold;
    }
    let Some(link) = &live.link else { return MayStep::Ordinary };
    match live.first {
        FirstAttempt::NotNeeded | FirstAttempt::Done if link.ready() => MayStep::Ordinary,
        FirstAttempt::Unused if link.state == LinkState::Pending => MayStep::FirstOnly,
        FirstAttempt::LineAwaitingEnter { line }
            if (link.state == LinkState::Pending || link.ready()) && live.owns_first_line(line) =>
        {
            MayStep::FirstOnly
        }
        _ => MayStep::Hold,
    }
}

fn first_step_fits(first: FirstAttempt, step: &Step) -> bool {
    matches!(
        (first, step),
        (FirstAttempt::Unused, Step::TypeLine { .. } | Step::Run { .. })
            | (FirstAttempt::LineAwaitingEnter { .. }, Step::PressEnter)
    )
}

/// Revalidated under the turn, before taking slots. Temporary holds don't
/// abandon an owed line. A retired grant or task can never authorize it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Launch {
    /// A deferred switch waits for an untouched boot line. A cooldown always holds it.
    Current {
        switch_pending: bool,
        rests_until: Option<EpochMs>,
    },
    Held,
    Invalid,
}

#[cfg(test)]
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(super) struct RecordedWrites {
    pub(super) actions: Vec<(Step, &'static str)>,
    pub(super) fail: bool,
}

/// What the person's keys did in a terminal.
struct PersonKeys {
    /// They entered the line a read of the board's was waiting on.
    submitted: Option<EarlyRead>,
    /// They sent the agent something of theirs: a turn of the person's.
    wrote: bool,
}

impl LivePane {
    fn idle_before_first_read(&self) -> bool {
        !self.has_read
            && self.read_this_turn.is_none()
            && self.early_read.is_none()
            && self.submitted_after.is_none()
            && !self.quota_recover_now
            && !self.quota_recover_on_unread
            && !self.telling.in_turn()
            && matches!(self.telling.state(), Some(ProgramState::Idle | ProgramState::Done))
    }

    /// Also one only to be started again on its line ([`Step::StartAgain`]), which has nothing typed or
    /// run in it: its board link may come up only with the turn that line begins.
    fn first_eligible(&self, now: UptimeMs, head: i64) -> bool {
        let unheld = match self.telling.held(now.as_u64(), Some(head)) {
            None => true,
            Some(Hold::ThreadUnconfirmed) => self.telling.untried(),
            Some(_) => false,
        };
        self.supports_mcp && self.idle_before_first_read() && unheld
    }

    fn role_boot_ready(&self, now: UptimeMs) -> bool {
        self.wants_role_boot() && self.idle_before_first_read() && self.is_at_rest(now)
    }

    /// Whether nothing of the board's is under way in it: no read, no command, no look at its
    /// record, and nothing submitted that waits for its turn to begin.
    pub(super) fn nothing_in_flight(&self) -> bool {
        !self.command_running()
            && !self.refusal_check
            && !self.error_check
            && self.early_read.is_none()
            && self.read_this_turn.is_none()
            && self.submitted_after.is_none()
    }

    /// Whether this terminal may be ended now with nothing cut: nothing in flight, no turn, and at
    /// rest ([`Self::is_at_rest`]) or, where no first prompt of its was heard of, never used
    /// ([`Self::used`]).
    pub(super) fn ends_with_nothing_cut(&self, now: UptimeMs) -> bool {
        let rests = if self.telling.idle_seen() { self.is_at_rest(now) } else { !self.used() };
        self.nothing_in_flight() && !self.telling.in_turn() && rests
    }

    /// Whether its board link is lost, and ending this terminal now would cut nothing: its
    /// harness waits at its prompt, with no turn, read, command or look at its record under way
    /// and no quota to wait for; nothing of the board's was submitted, though a line nobody
    /// entered may be there; and the person left the prompt alone, with nothing of theirs in it.
    fn lost_with_nothing_in_flight(&self, now: UptimeMs) -> bool {
        let (telling, now) = (&self.telling, now.as_u64());
        // What is next is not asked for a line that only waits for its Enter.
        let line_waits = || {
            telling.line_waits_for_enter()
                && !telling.prompt_held()
                && !telling.in_turn()
                && telling.held(now, Some(0)).is_none()
        };
        self.link.as_ref().is_some_and(|link| matches!(link.state, LinkState::Lost(_)))
            && matches!(self.first, FirstAttempt::Unused | FirstAttempt::NotNeeded | FirstAttempt::Done)
            && self.nothing_in_flight()
            && !self.quota_recover_now
            && !self.quota_recover_on_unread
            && matches!(telling.state(), Some(ProgramState::Idle | ProgramState::Done))
            && (telling.at_rest(now) || line_waits())
    }

    fn person_keys(&mut self, now: UptimeMs, bytes: &[u8]) -> PersonKeys {
        if !std::mem::replace(&mut self.had_person_input, true) {
            // That it came and whether it was the pointer, never what it was: what is held back for
            // the person's hand in a terminal can then be told from the log.
            tracing::info!(
                pane_id = self.pane_id,
                pointer = bytes.starts_with(b"\x1b[<"),
                "first input of the person's"
            );
        }
        let waiting = self.telling.line_waits_for_enter();
        let enter_alone = cf_engine::unsent::is_enter_alone(bytes);
        let untouched_boot = self.telling.role_boot_in_prompt() && !self.telling.prompt_held();
        if untouched_boot && !enter_alone {
            // The person now owns the partially edited line, even after the quiet period.
            self.telling.hold_prompt();
        }
        let early = self.early_read.filter(|read| read.next_line && waiting);
        let prompt = self.telling.state() != Some(ProgramState::Blocked);
        let first = match self.first {
            FirstAttempt::LineAwaitingEnter { line } if prompt => Some((line, self.owns_first_line(line))),
            _ => None,
        };
        if first.is_some() && bytes == b"\x03" {
            // Let keys distinguish clearing the original prompt from paste data.
            self.telling.hold_prompt();
        }
        let wrote = self.telling.keys(now.as_u64(), bytes);
        let entered = waiting && !self.telling.line_waits_for_enter() && enter_alone;
        if untouched_boot && entered {
            // The person's Enter starts the same one-shot grace as the board's.
            self.telling.enter_pressed(now.as_u64());
        }
        if let Some((line, owned)) = first {
            let submitted = owned && entered;
            self.first_event(FirstEvent::PromptWrite { line, entered: submitted.then_some(now) });
            if !entered && self.telling.line_waits_for_enter() {
                self.telling.hold_prompt();
            }
        }
        PersonKeys { submitted: early.filter(|_| entered), wrote }
    }
}

impl TerminalSlot {
    /// The terminal that runs here, if the board may end it and start it again for its lost
    /// board link, by all that is known of it here: once for each incident, and with nothing cut
    /// or crossed. Whether the loss has stood its time is not looked at.
    pub(super) fn restarts_for_its_link(&self, now: UptimeMs) -> Option<&LivePane> {
        let unspent = self.link_incident.is_some_and(|incident| !incident.relaunched);
        self.live.as_ref().filter(|live| unspent && self.free_to_recover() && live.lost_with_nothing_in_flight(now))
    }

    /// The same, once the loss has stood its time: its run.
    fn lost_link_due(&self, now: UptimeMs) -> Option<(&str, i64)> {
        let live = self.restarts_for_its_link(now)?;
        live.link_deadline().filter(|at| *at <= now)?;
        Some((&live.pane_id, live.run_gen()?))
    }
}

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
    /// transition may become due without any external event (`ARCH-23`), a cooldown that
    /// holds work back in line ends (`A11-06`), or the routines are to be looked at. Returns `None`
    /// when the host is idle so `run()` sleeps indefinitely on `Notify`.
    pub(super) fn next_delivery_deadline(&self, pass_now: UptimeMs, pass_instant: Instant) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        let mut consider = |at: Instant| {
            earliest = Some(earliest.map_or(at, |cur| cur.min(at)));
        };
        let mut any_in_turn = false;
        let mut file_doors = Vec::new();
        // The earliest end of a rest that alone keeps a terminal whose board link is lost from
        // being started again, or a first attempt from going (the same clock), by what the pass
        // that was just made found.
        let mut rest_until: Option<EpochMs> = None;
        // Read rest-gated ledger keys BEFORE taking `self.slots()` (strict ledger -> slots lock order).
        let mut pending_rest_keys = HashSet::new();
        for (member_id, _) in self.board.ledger().switches().unwrap_or_default() {
            pending_rest_keys.insert(PaneKey::own(member_id));
        }
        {
            let slots = self.slots();
            for (key, slot) in slots.iter() {
                let Some(live) = slot.live.as_ref() else {
                    continue;
                };
                if live.telling.in_turn() {
                    any_in_turn = true;
                }
                if let Some(at) = slot.rest_until {
                    rest_until = Some(rest_until.map_or(at, |was| was.min(at)));
                }
                if let Some(at) = live.link_deadline().filter(|at| *at > pass_now) {
                    consider(pass_instant + Duration::from_millis(at.saturating_sub(pass_now)));
                }
                if let Some(at) = self.next_first_report_look(live, pass_now) {
                    consider(pass_instant + Duration::from_millis(at.saturating_sub(pass_now)));
                }
                let held = may_step(live) == MayStep::Hold;
                // Nothing is told to one that is held, but one whose link is lost may be started
                // again. Pending switches and in-place changes need rest-transition deadlines.
                let may_restart = live.link.as_ref().is_some_and(|link| matches!(link.state, LinkState::Lost(_)))
                    && slot.link_incident.is_some_and(|incident| !incident.relaunched);
                let wants_rest = slot.change_at_rest || may_restart || pending_rest_keys.contains(key);
                if held && !wants_rest && !live.telling.role_boot_submitted() {
                    continue;
                }
                if let Some(deadline_ms) = live.telling.next_deadline_ms(pass_now.as_u64()) {
                    let delta = UptimeMs::from_raw(deadline_ms).saturating_sub(pass_now);
                    consider(pass_instant + Duration::from_millis(delta));
                }
                if let Some(early) = live.early_read.filter(|early| early.deliver_at > pass_now) {
                    consider(pass_instant + Duration::from_millis(early.deliver_at.saturating_sub(pass_now)));
                }
                if held {
                    continue;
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
        // Kept by the board's wall clock too. Each pass finds it anew ([`Self::lost_links_due`],
        // [`Self::step_at`]), so one in the past never wakes a pass again and again. One that
        // ended since the pass that found it wakes one at once.
        if let Some(until_ms) = rest_until {
            let wait_ms = until_ms.saturating_sub(self.wall_now());
            consider(Instant::now() + Duration::from_millis(wait_ms));
        }
        if let Some(at) = self.next_retry_at() {
            if let Some(deadline) = pass_instant.checked_add(Duration::from_millis(at.saturating_sub(self.board.now())))
            {
                consider(deadline);
            }
        }
        if let Some(wait) = self.next_routine_look() {
            consider(Instant::now() + wait);
        }
        earliest
    }

    /// Independent of unread demand. Serialize the final eligibility check and the
    /// notice with Ready, Inbox and teardown. Never touch the ledger under slots.
    pub(super) fn links_due(&self, now: UptimeMs) {
        use text::BoardLinkNotice;
        let due: Vec<_> = self
            .slots()
            .iter()
            .filter_map(|(&key, slot)| {
                let live = slot.live.as_ref()?;
                let expired = live.link_deadline().is_some_and(|at| at <= now);
                let unnotified = slot.link_incident.is_some_and(|incident| !incident.noticed);
                let state = live.link.as_ref()?.state;
                let pending = state == LinkState::Pending;
                ((expired && (pending || unnotified)) || (state == LinkState::Unverified && unnotified))
                    .then(|| (key, live.pane_id.clone(), live.run_gen()))
            })
            .collect();
        for (key, pane_id, generation) in due {
            let _turn = match self.turn.try_lock() {
                Ok(turn) => turn,
                Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => {
                    self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                    return;
                }
            };
            if self.closing.load(std::sync::atomic::Ordering::SeqCst)
                || !self.panes.get(&pane_id).is_some_and(|pane| pane.snapshot().alive)
            {
                continue;
            }
            let Ok(Some(member)) = self.board.ledger().member(key.member) else { continue };
            if member.left || member.stopped || !self.has_place_for(&member, key) {
                continue;
            }
            let wall = self.wall_now();
            let (changed, notice) = {
                let mut slots = self.slots();
                let Some(slot) = slots.get_mut(&key) else { continue };
                if !slot.live.as_ref().is_some_and(|live| live.pane_id == pane_id && live.run_gen() == generation) {
                    continue;
                }
                let changed = slot.unverify_if_due(now, wall);
                let Some(live) = slot.live.as_ref() else { continue };
                let notice = slot.link_incident.filter(|incident| !incident.noticed).and_then(|_| {
                    match live.link.as_ref()?.state {
                        LinkState::Unverified => Some(BoardLinkNotice::Unverified),
                        LinkState::Lost(_) if live.link_deadline()? <= now => Some(BoardLinkNotice::Lost),
                        _ => None,
                    }
                });
                (changed, notice)
            };
            let sent = notice.is_some_and(|kind| self.notice_of_link(key, kind));
            if changed || sent {
                self.announce(key.member);
            }
        }
    }

    /// Sends the one notice of `key`'s open incident, with the board's turn held, and says
    /// whether it was sent.
    fn notice_of_link(&self, key: PaneKey, kind: text::BoardLinkNotice) -> bool {
        let hold = self.start_hold(key.member);
        let result = self.board.tell_of_board_link(key.member, key.task, kind, hold);
        let sent = matches!(result, Ok(true));
        if sent {
            if let Some(incident) = self.slots().get_mut(&key).and_then(|slot| slot.link_incident.as_mut()) {
                incident.noticed = true;
            }
        }
        warn_err("tell_of_board_link", result);
        sent
    }

    /// The runs whose lost board link has stood its time, each to be ended and started again
    /// once ([`Self::take_lost_link`]), by what is known of the terminals alone. Also forgets
    /// every rest the last pass found in the way, of a first attempt too: this one looks anew.
    pub(super) fn lost_links_due(&self, now: UptimeMs) -> Vec<(PaneKey, String, i64)> {
        let mut slots = self.slots();
        slots
            .iter_mut()
            .filter_map(|(key, slot)| {
                slot.rest_until = None;
                slot.lost_link_due(now).map(|(pane_id, run_gen)| (*key, pane_id.to_owned(), run_gen))
            })
            .collect()
    }

    /// Takes the run `(pane_id, run_gen)` of `key`'s out of the member's hands, to be ended
    /// ([`Self::end_lost_link`]) and then started again on the same task and conversation
    /// ([`Self::start_for_at`]). Only while its board link is lost still, and everything it must
    /// cross nothing of is looked at here, with the person's input to it and the board's turn
    /// both held: nothing comes between the look and the taking. Its one start again for this
    /// incident is spent by this, whatever comes of it. `now` may be a little behind: that only
    /// makes it wait longer. Returns the run to end.
    pub(super) fn take_lost_link(&self, key: PaneKey, pane_id: &str, run_gen: i64, now: UptimeMs) -> Option<TakenLink> {
        // Neither is waited for here: this is tried again in a moment.
        let contended = || self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
        let gate = self.input_owner.gate(pane_id);
        let _held = match gate.try_lock() {
            Ok(held) => held,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                contended();
                return None;
            }
        };
        let _turn = match self.turn.try_lock() {
            Ok(turn) => turn,
            Err(std::sync::TryLockError::Poisoned(held)) => held.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => {
                contended();
                return None;
            }
        };
        let due = |slot: &TerminalSlot| slot.lost_link_due(now) == Some((pane_id, run_gen));
        // One that ended by itself just now is that, and not the board's to end.
        let pane = self.panes.get(pane_id).filter(|pane| pane.snapshot().alive)?;
        let Ok(Some(member)) = self.board.ledger().member(key.member) else { return None };
        if !self.has_use_for_its_link(&member, key) {
            return None;
        }
        let facts = self
            .start_facts(&member, key)
            .inspect_err(|error| tracing::warn!(member_id = member.id, %error, "lost board link: board unread"))
            .ok()?;
        match facts.bar(For::LostLink) {
            None => {}
            // That alone is in the way: looked at again, all of it, as that rest ends. Nothing
            // else would have the board look then, where no work waits in line for it.
            Some(StartBar::Rests(until_ms)) => {
                if let Some(slot) = self.slots().get_mut(&key).filter(|slot| due(slot)) {
                    slot.rest_until = Some(EpochMs::from_raw(until_ms));
                }
                return None;
            }
            Some(_) => return None,
        }
        let incident = self.slots().get(&key).filter(|slot| due(slot))?.link_incident?;
        // Once it is ended nobody could be told of the loss any more.
        if !incident.noticed {
            self.notice_of_link(key, text::BoardLinkNotice::Lost);
        }
        let since = self.wall_now();
        let live = {
            let mut slots = self.slots();
            // Its link may have come back meanwhile: that waits for no turn.
            let slot = slots.get_mut(&key).filter(|slot| due(slot))?;
            let live = slot.live.take();
            Self::stop_guard_begin(slot, pane_id, run_gen);
            slot.guarded_tree = Some(Arc::new(GuardedTree::new(pane)));
            slot.link_stop_since = Some(since);
            if let Some(incident) = &mut slot.link_incident {
                incident.relaunched = true;
            }
            live
        };
        let pane_id = self.detach_pane(key, live)?;
        self.announce(key.member);
        Some(TakenLink { key, pane_id, run_gen })
    }

    /// Ends the run [`Self::take_lost_link`] took, with neither the board's turn nor the
    /// person's input held meanwhile, and says under the turn what came of it: only its own end,
    /// confirmed, lets anything be started there again.
    pub(super) fn end_lost_link(&self, taken: &TakenLink) {
        let gone = self.end_detached_run(taken.key, &taken.pane_id);
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.stop_guard_end(taken.key, &taken.pane_id, taken.run_gen, gone);
    }

    /// The terminals left in their error that the person's Try again asked for, to be started
    /// again on their conversations now ([`Self::recover_after_quota_rest`]): each with something
    /// to read, or holding a task under way (a worker cut off in the middle of its turn, which is
    /// written one line as it starts again). Each that is due (`quota_recover_now`, or waiting
    /// for something unread, `quota_recover_on_unread`) is taken here, whatever comes of it, so
    /// it is tried once for that Try again. Passed over (and forgotten): a terminal no longer in
    /// its error, one of a member gone, stopped or of a paused project, and one whose member is
    /// on an operative hold: it is not armed again, for no timer restarts it (`QM-11`). One with
    /// nothing to read and no task under way waits for the first thing that arrives.
    pub(super) fn quota_recoveries_due(&self) -> Vec<(PaneKey, String)> {
        let due: Vec<(PaneKey, String)> = {
            let mut slots = self.slots();
            slots
                .iter_mut()
                .filter_map(|(key, slot)| {
                    let live = slot.live.as_mut()?;
                    let due =
                        std::mem::take(&mut live.quota_recover_now) | std::mem::take(&mut live.quota_recover_on_unread);
                    if !due {
                        return None;
                    }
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
            if member.left || member.stopped || self.is_member_paused(&member) || self.task_awaits_recovery(key) {
                continue;
            }
            match self.board.active_cooldown(member.id) {
                Ok(None) => {}
                Ok(Some(_)) => continue,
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
                live.pane_id == pane_id && !live.quota_recover_now && live.telling.state() == Some(ProgramState::Error)
            });
            if let Some(live) = live {
                live.quota_recover_on_unread = true;
            }
        }
        recover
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

    /// Ends a terminal left in its error that the person's Try again, or a new message after it,
    /// asked for ([`Self::quota_recoveries_due`]), so that the next pass starts it again on its
    /// conversation ([`Self::start_for_at`]) and it reads what waits for it; a worker cut off in
    /// the middle of its task, with nothing to read there, is written one line about it
    /// (`Board::started_again`) once its terminal's end is proven. Its run is taken as any
    /// protected stop's (T-700): under the board's turn and its input's gate, only while
    /// `pane_id` is still the pane there with its own grant ([`Self::detach_protected`]), so a
    /// terminal the person started again meanwhile is never ended, nor written to. It is ended
    /// with neither held ([`Self::end_protected_run`]), and looked at under the turn again: only
    /// its own end, confirmed and proven, with the member still to be started there, lets
    /// anything be started there. One not confirmed keeps its terminal held by its stop, and all
    /// else as it was. A member on an operative hold is let be, and not armed again: no timer
    /// reaches here (`QM-11`). Says whether it was ended and may be started again.
    pub(super) fn recover_after_quota_rest(&self, key: PaneKey, pane_id: &str) -> bool {
        let run = {
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let gate = self.input_owner.gate(pane_id);
            let Ok(_held) = gate.try_lock() else {
                return false;
            };
            let Some(run) = self.take_while(key, pane_id, |telling| telling.state() == Some(ProgramState::Error))
            else {
                return false;
            };
            run
        };
        self.end_to_start_again(&run)
    }

    /// Takes the run of `key`'s terminal as [`Self::take_to_start_again`] does, only while `still` is
    /// so of it and it may be started again.
    fn take_while(&self, key: PaneKey, pane_id: &str, still: impl Fn(&Telling) -> bool) -> Option<cf_ledger::StopRun> {
        let still = self
            .slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .is_some_and(|live| live.pane_id == pane_id && !live.command_running() && still(&live.telling));
        (still && self.may_start_again(key)).then(|| self.take_to_start_again(key, pane_id)).flatten()
    }

    /// Whether `key`'s terminal may be ended by the board now and be started again by its next
    /// pass: nothing keeps its member's terminals from being started, and something waits for it
    /// there. Asked before its run is taken, and again once its end is confirmed.
    pub(super) fn may_start_again(&self, key: PaneKey) -> bool {
        let Ok(Some(member)) = self.board.ledger().member(key.member) else {
            return false;
        };
        self.has_place_for(&member, key)
            && self.may_start(&member, key, For::EndErrored)
            && (self.next_unread(key).is_some() || self.holds_working_task(&member, key))
    }

    /// Takes the run of `key`'s terminal, to be ended and started again
    /// ([`Self::end_to_start_again`]): with the board's turn and its input's gate held, and only
    /// while `pane_id` is still the pane there. What its line and its first read were to say, and
    /// had not said yet, is left for the terminal that follows it.
    pub(super) fn take_to_start_again(&self, key: PaneKey, pane_id: &str) -> Option<cf_ledger::StopRun> {
        let (unread, unsaid) = {
            let slots = self.slots();
            let live = slots.get(&key)?.live.as_ref().filter(|live| live.pane_id == pane_id)?;
            (
                (!live.has_read).then(|| (live.ended_at_start.clone(), live.cut_turn_at_start.clone())),
                if live.telling.idle_seen() { Vec::new() } else { live.left_alone_newly.clone() },
            )
        };
        let run = match self.detach_protected(key, pane_id, |run| Ok(self.board.ledger().protect_stop(run)?)) {
            Ok((run, _)) => run,
            Err(error) => {
                tracing::warn!(member_id = key.member, task_id = key.task, %error, "start again: run not taken");
                return None;
            }
        };
        if let Some((ended, cut_turn)) = unread {
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.ended_before = ended;
                slot.cut_turn_before = cut_turn.or(slot.cut_turn_before.take());
            }
        }
        self.left_alone_unsaid(key.member, &unsaid);
        Some(run)
    }

    /// Ends the run [`Self::take_to_start_again`] took, with neither the board's turn nor the
    /// person's input held meanwhile, and has the next pass start its terminal again
    /// ([`Self::start_for_at`]): only where its own end is confirmed and proven, and it may still be
    /// started. Says whether it is.
    pub(super) fn end_to_start_again(&self, run: &cf_ledger::StopRun) -> bool {
        let ledger = self.board.ledger();
        let key = PaneKey { member: run.member_id, task: run.task_id };
        let gone = self.end_protected_run(run);
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.stop_guard_end(key, &run.pane_id, run.run_gen, gone);
        let proven = ledger
            .latest_stop(key.member, key.task)
            .ok()
            .flatten()
            .is_some_and(|p| p.run == *run && p.proven_at_ms.is_some());
        if !gone
            || !proven
            || self.slots().get(&key).is_some_and(|slot| slot.live.is_some())
            || !self.may_start_again(key)
        {
            return false;
        }
        tracing::info!(
            member_id = key.member,
            task_id = key.task,
            pane_id = %run.pane_id,
            "terminal ended to start again on its conversation"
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

    /// MemberStart can restart a terminal left in a transient error. A durable block
    /// requires its own explicit claim and never reaches this path.
    pub(super) fn quota_recovery_now(&self, member: i64) {
        let mut slots = self.slots();
        let due = slots.iter_mut().filter(|(key, _)| key.member == member);
        for (key, slot) in due {
            if let Some(live) = slot.live.as_mut().filter(|live| live.telling.state() == Some(ProgramState::Error)) {
                tracing::debug!(member_id = key.member, task_id = key.task, "quota recovery due now");
                live.quota_recover_now = true;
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
        // Sweep only active (open, non-archived) projects: paused and archived projects stay
        // undispatched until the person explicitly resumes them (`ProjectResume`).
        let paused = self.paused().projects.clone();
        let given = self.board.ledger().atomic(|| -> Result<Vec<Project>, BoardError> {
            let mut projects = Vec::new();
            for project in self.board.ledger().projects()? {
                if project.archived || paused.contains(&project.id) {
                    continue;
                }
                if self.board.give_project_in_line(project.id)? {
                    projects.push(project);
                }
            }
            Ok(projects)
        });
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
        self.write_person_input_at(pane_id, bytes, || self.uptime_ms())
    }

    pub(super) fn write_person_input_at(
        &self,
        pane_id: &str,
        bytes: &[u8],
        now: impl FnOnce() -> UptimeMs,
    ) -> Result<(), (&'static str, String)> {
        let Some(pane) = self.panes.get(pane_id) else {
            return Err(("pane-not-found", format!("unknown pane {pane_id}")));
        };
        let gate = self.input_owner.gate(pane_id);
        let _held = gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        pane.write_input(bytes).map_err(|e| ("write-failed", e.to_string()))?;
        // What the window's terminal reports by itself (focus, the pointer) reaches the harness
        // that asked for it, and is not the person typing.
        if !cf_engine::is_report(bytes) {
            let mut changed = None;
            let mut turn_of = None;
            let submitted = {
                let mut slots = self.slots();
                slots
                    .iter_mut()
                    .find_map(|(&key, slot)| {
                        slot.live.as_mut().filter(|live| live.pane_id == pane_id).map(|live| (key, live))
                    })
                    .and_then(|(key, live)| {
                        // What the board shows of the terminal: a draft of theirs as well.
                        let shown =
                            |live: &LivePane| (live.first, live.telling.prompt_held(), live.telling.unsent_input());
                        let before = shown(live);
                        let keys = live.person_keys(now(), bytes);
                        if before != shown(live) {
                            changed = Some(key.member);
                        }
                        turn_of = keys.wrote.then_some(key.member);
                        keys.submitted
                    })
            };
            if let Some(member) = turn_of {
                warn_err("consensus_person_wrote", self.board.consensus_person_wrote(member));
            }
            if let Some(read) = submitted {
                let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                if let Some(live) =
                    self.slots().values_mut().filter_map(|slot| slot.live.as_mut()).find(|live| live.pane_id == pane_id)
                {
                    live.submitted_after_read(read);
                }
            }
            if let Some(member) = changed {
                self.announce(member);
            } else {
                self.wake.notify_one();
            }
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
        self.check_newest(key, || {});
    }

    pub(super) fn check_newest(&self, key: PaneKey, after_lookup: impl FnOnce()) {
        // A rate error can prevent a checked link from ever reaching Ready.
        // A new note can request a protected restart, never a write to that link.
        let rate_error = |slot: &TerminalSlot| {
            slot.rate_limited
                && slot
                    .live
                    .as_ref()
                    .is_some_and(|live| !live.error_check && live.telling.state() == Some(ProgramState::Error))
        };
        let waiting = |slot: &TerminalSlot| {
            !rate_error(slot) && slot.live.as_ref().is_some_and(|live| may_step(live) != MayStep::Ordinary)
        };
        let newest = self.newest_unread(key);
        let run = {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            if newest <= slot.newest_seen || waiting(slot) {
                return;
            }
            slot.live.as_ref().map(|live| (live.pane_id.clone(), live.run_gen()))
        };
        let ledger = self.board.ledger();
        // Whoever leads the member: the person, or the owner of the work it holds there. The
        // board's rule says who that is.
        let from_supervisor =
            match (newest.and_then(|id| ledger.message(id).ok().flatten()), ledger.member(key.member).ok().flatten()) {
                (Some(message), Some(member)) => {
                    let member = cf_ledger::Member { scope: key.task, ..member };
                    self.board.from_supervisor(&member, message.from).unwrap_or(false)
                }
                _ => false,
            };
        after_lookup();
        if let Some(slot) = self.slots().get_mut(&key) {
            if newest <= slot.newest_seen
                || slot.live.as_ref().map(|live| (live.pane_id.clone(), live.run_gen())) != run
                || waiting(slot)
            {
                return;
            }
            slot.newest_seen = newest;
            if !from_supervisor {
                return;
            }
            let retry = rate_error(slot);
            if let Some(live) = slot.live.as_mut() {
                if retry {
                    live.quota_recover_now = true;
                    self.wake.notify_one();
                } else {
                    live.telling.more_arrived();
                }
            }
            if slot.told_kind == Some(GaveUp::NotRead) {
                slot.told_unread = false;
            }
        }
    }

    /// One pass: every terminal that has something unread is started, told, or left as it
    /// is. What to do is the telling's to say; this only does it.
    pub(super) fn deliver(self: &Arc<Self>) {
        self.run_due_retries();
        self.write_down_those_in_a_turn();
        self.deliver_at(self.uptime_ms());
    }

    /// [`Self::deliver`], with everything judged as of `now`.
    pub(super) fn deliver_at(self: &Arc<Self>, now: UptimeMs) {
        self.deliver_with(now, || {});
    }

    pub(super) fn deliver_with(self: &Arc<Self>, now: UptimeMs, before_unread: impl FnOnce()) {
        // A lost link can already be due when this wait expires. Both recovery and
        // deferred changes must see the pane at rest on this same pass.
        for live in self.slots().values_mut().filter_map(|slot| slot.live.as_mut()) {
            live.telling.expire_role_boot(now.as_u64());
        }
        self.links_due(now);
        // Expired operation receipts: on the first pass, then once an hour of uptime.
        self.prune_receipts_when_due();
        self.give_after_rest();
        self.run_routines();
        // A terminal left in its error that Try again asked for is ended off this pass and the
        // board's turn, and a later pass starts it again on its conversation. Not told anything
        // by this pass meanwhile. No timer brings one here (`QM-11`).
        let mut recovering = HashSet::new();
        for (key, pane_id) in self.quota_recoveries_due() {
            recovering.insert(key);
            self.end_off_the_pass(key, move |me| me.recover_after_quota_rest(key, &pane_id));
        }
        // A terminal whose lost board link has stood its time, with something to read and nothing
        // under way, is ended off this pass too, and a later one starts it again, once.
        for (key, pane_id, run_gen) in self.lost_links_due(now) {
            if let Some(taken) = self.take_lost_link(key, &pane_id, run_gen, now) {
                recovering.insert(key);
                let me = Arc::clone(self);
                self.rt.spawn_blocking(move || me.end_lost_link(&taken));
            }
        }
        // One whose harness never reported, and that nobody used, is ended and started again too,
        // once. After the lost links, which forget the rests the last pass found.
        for run in self.judge_first_reports(now) {
            let key = PaneKey { member: run.member_id, task: run.task_id };
            recovering.insert(key);
            self.end_off_the_pass(key, move |me| me.end_to_start_again(&run));
        }
        let start = |key| {
            if !self.waits_to_start(key, now) {
                self.start_for_at(key, now);
            }
        };
        // One whose end was just confirmed: whether it is started is decided now, also where
        // nothing waits for it any more.
        let owed: Vec<PaneKey> =
            self.slots().iter().filter(|(_, slot)| slot.link_start_owed).map(|(key, _)| *key).collect();
        for key in owed {
            start(key);
        }
        // A terminal of a task its member no longer holds (accepted, or given to another by a
        // path that did not end it) is ended, and forgotten.
        self.end_what_is_held_no_more();
        // A terminal that could not take its conversation up is started once more, on a new
        // one: whether or not anything waits for it, and in a paused project too, for it is
        // the same start the person asked for. Not in an archived one.
        let again: Vec<PaneKey> = self
            .slots()
            .iter()
            .filter(|(_, slot)| slot.start_as_new && slot.live.is_none())
            .map(|(key, _)| *key)
            .collect();
        for key in again {
            let archived = self.project_of_member(key.member).is_some_and(|project| project.archived);
            if !archived && !self.waits_to_start(key, now) {
                self.start_as_new_at(key, now);
            }
        }
        // A Switch that waits for its Chief's or Counsel's turn to end.
        for (member_id, _) in self.board.ledger().switches().unwrap_or_default() {
            self.switch_when_at_rest(member_id);
        }
        // A Chief or a Counsel changed within its harness, once its terminal is at rest; and one
        // whose terminal that change ended, once that end is looked at.
        let changed: Vec<i64> = self
            .slots()
            .iter()
            .filter(|(key, slot)| {
                key.task.is_none() && (slot.change_at_rest || slot.changing.as_ref().is_some_and(|c| !c.waiting))
            })
            .map(|(key, _)| key.member)
            .collect();
        for member_id in changed {
            self.change_at_rest(member_id);
        }
        before_unread();
        let Ok(members) = self.board.ledger().members_with_unread() else {
            return;
        };
        for member_id in members {
            let Ok(Some(member)) = self.board.ledger().member(member_id) else {
                continue;
            };
            for key in self.keys_of(&member) {
                if recovering.contains(&key) || self.next_unread(key).is_none() || self.task_awaits_recovery(key) {
                    continue;
                }
                let (has_pane, start_as_new) =
                    self.slots().get(&key).map_or((false, false), |slot| (slot.live.is_some(), slot.start_as_new));
                self.more_may_have_arrived(key);
                if has_pane {
                    self.step(key);
                } else if !start_as_new {
                    start(key);
                }
                self.tell_of_what_did_not_arrive(key);
            }
        }
        // A new pane may need its first read even with no mail. The normal delivery
        // path above cancels this request as soon as it sees a queued message.
        let boots: Vec<_> = self
            .slots()
            .iter()
            .filter_map(|(&key, slot)| {
                let live = slot.live.as_ref()?;
                (live.wants_role_boot() || live.telling.role_boot_in_prompt()).then_some(key)
            })
            .collect();
        for key in boots {
            if !recovering.contains(&key) {
                self.step(key);
            }
        }
    }

    /// Has `end` end `key`'s terminal off this pass and the board's turn. Where it was not ended to
    /// start again after all, what the pass passed over there gets a pass of its own.
    fn end_off_the_pass(self: &Arc<Self>, key: PaneKey, end: impl FnOnce(&Self) -> bool + Send + 'static) {
        let me = Arc::clone(self);
        self.rt.spawn_blocking(move || {
            if !end(&me) && !me.is_closing() && me.next_unread(key).is_some() {
                me.wake.notify_one();
            }
        });
    }

    /// When the board has stopped trying to get what is unread to a worker's terminal, whoever
    /// decides on its task is told, once: it told the terminal as often as it does and nothing
    /// came of it, or the terminal could not be started. Reasons that wait on the person, on
    /// work under way or on a moment passing are not this.
    pub(super) fn tell_of_what_did_not_arrive(&self, key: PaneKey) {
        if self.task_awaits_recovery(key) {
            return;
        }
        let newest = self.next_unread(key);
        let Ok(Some(member)) = self.board.ledger().member(key.member) else {
            return;
        };
        // A worker that holds no task reads what waits with its next task: that is how it
        // is, nobody is at fault, and nothing anybody could run would change it.
        if !self.has_place_for(&member, key) {
            return;
        }
        // In a paused project nothing was tried, unless a routine waits for the member: nobody is told
        // that it was not reached while its terminal is not there. The project's own line says it is
        // paused.
        let (has_pane, never_reported) = self
            .slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .map_or((false, false), |live| (true, live.telling.never_reported()));
        if has_pane && !never_reported && self.sibling_owns_turn(key).unwrap_or(true) {
            // A sibling's turn is a temporary hold, never failed delivery.
            return;
        }
        if !has_pane && self.is_member_paused(&member) {
            return;
        }
        // A member the person stopped is never started by the board: what is written to it
        // waits, and whoever wrote hears of it.
        let stopped = member.stopped;
        let gave_up: Option<(String, GaveUp)> = {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            // One whose harness never reported is told of whatever its board link waits for.
            if !never_reported && slot.live.as_ref().is_some_and(|live| may_step(live) != MayStep::Ordinary) {
                return;
            }
            let gave_up = match &slot.live {
                Some(live) => live
                    .telling
                    .held(self.uptime_ms().as_u64(), newest)
                    .and_then(|hold| Some((hold.reason().to_owned(), hold.gave_up()?))),
                None if stopped => Some((String::new(), GaveUp::Stopped)),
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
            self.board.tell_of_with_hold(
                key.member,
                key.task,
                &Trouble::NotReached { why: &why, gave_up },
                self.start_hold(key.member),
            )
        } else {
            // The Chief, or a worker that holds no work under way there.
            self.board.tell_of_member_with_hold(key.member, key.task, &why, gave_up, self.start_hold(key.member))
        };
        if let Ok(true) = written {
            self.announce(key.member);
            // Whoever was written to is told in turn.
            self.wake.notify_one();
        }
    }

    fn first_launch(&self, key: PaneKey, pane_id: &str, grant: &str, generation: i64, role: MemberRole) -> Launch {
        let ledger = self.board.ledger();
        let Ok(Some(member)) = ledger.member(key.member) else { return Launch::Held };
        let Ok(issued) = ledger.run_grant_lookup(grant) else { return Launch::Held };
        if !issued.is_some_and(|g| {
            g.revoked_at_ms.is_none() && g.run_gen == generation && g.member_id == key.member && g.task_id == key.task
        }) || member.left
            || !self.has_place_for(&member, key)
            || self.role_in(&member, Some(key)) != role
            || !self.panes.get(pane_id).is_some_and(|pane| pane.snapshot().alive)
        {
            return Launch::Invalid;
        }
        if member.stopped
            || self.is_member_paused(&member)
            || !matches!(ledger.project(member.project_id), Ok(Some(_)))
            || self.task_awaits_recovery(key)
            || ledger.stop_unproven(key.member, key.task).unwrap_or(true)
            || !matches!(ledger.turn_under_way(key.member), Ok(None))
        {
            return Launch::Held;
        }
        let Ok(switch) = ledger.switch_of(key.member) else { return Launch::Held };
        let Ok(rest) = self.board.active_cooldown(key.member) else { return Launch::Held };
        Launch::Current {
            switch_pending: switch.is_some(),
            rests_until: rest.map(|rest| EpochMs::from_raw(rest.until_ms)),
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
        /// Verified `Step::Run` ready to write its durable reminder row outside `slots()` (`CID-07`).
        struct PendingRun {
            session: String,
            upto: i64,
            selection: u64,
            program: String,
            args: Vec<String>,
            pointer: &'static str,
            first: bool,
            early_before: Option<EarlyRead>,
            run_gen: Option<i64>,
        }
        struct PendingWrite {
            before: Telling,
            read_before: Option<Brought>,
            early_before: Option<EarlyRead>,
            after: Telling,
            write: Write,
            #[cfg(test)]
            recorded: Option<bool>,
        }
        enum Planned {
            Write(Box<PendingWrite>),
            Run(PendingRun),
            StartAgain { upto: i64 },
        }
        /// Whether `live`'s board link permits dispatching `Step::Run` (`CID-07`, `CID-A4`).
        /// On a linked pane, an ordinary dispatch or any `Proof::Call` strictly requires the link
        /// `ready()` with `conn.id == proof_conn`; a `FirstOnly` dispatch before MCP connects is
        /// allowed only when `link.state == Pending` and `proof_conn.is_none()` (`Proof::Prompt`).
        fn run_link_ok(live: &LivePane, first: bool) -> bool {
            match &live.link {
                None => true,
                Some(link) => {
                    (first && link.state == LinkState::Pending && live.proof_conn.is_none())
                        || (link.ready()
                            && live.proof_conn.is_none_or(|id| link.conn.as_ref().is_some_and(|c| c.id == id)))
                }
            }
        }
        let (pane_id, file, run, first_candidate) = {
            let slots = self.slots();
            let Some(live) = slots.get(&key).and_then(|slot| slot.live.as_ref()) else {
                return;
            };
            if live.command_running() || live.refusal_check || live.error_check {
                return;
            }
            // Avoid even the contention timer for held runs. A stale line still
            // needs to be cancelled under the gate below.
            if may_step(live) == MayStep::Hold
                && !matches!(live.first, FirstAttempt::LineAwaitingEnter { line } if !live.owns_first_line(line))
            {
                return;
            }
            let file = match &live.door {
                DeliveryDoor::File { path } => Some(path.clone()),
                _ => None,
            };
            let run = live.link.as_ref().map(|link| (link.run_gen, link.role, live.grant.clone()));
            let first_candidate = matches!(live.first, FirstAttempt::Unused | FirstAttempt::LineAwaitingEnter { .. });
            (live.pane_id.clone(), file, run, first_candidate)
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
        let launch = run
            .as_ref()
            .filter(|_| first_candidate)
            .map(|(generation, role, grant)| self.first_launch(key, &pane_id, grant, *generation, *role));
        if self.task_awaits_recovery(key) {
            return;
        }
        let sibling = self.sibling_owns_turn(key).unwrap_or(true);
        // A failed lookup is not evidence that the inbox is empty.
        let Ok(head) = self.board.next_unread(key.member, key.task) else { return };
        let mut newest = if sibling { None } else { head };
        let reminder_standing = match self.board.ledger().reminder_of(key.member, key.task) {
            Ok(row) => row.is_some(),
            Err(err) => {
                warn_err("reminder_of", Err::<(), _>(err));
                return;
            }
        };
        let now = now();
        let planned = {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else { return };
            let Some(live) = slot.live.as_mut().filter(|live| live.pane_id == pane_id) else { return };
            if live.run_gen() != run.as_ref().map(|(generation, ..)| *generation)
                || run.as_ref().is_some_and(|(_, role, grant)| {
                    live.grant != *grant || live.link.as_ref().is_none_or(|link| link.role != *role)
                })
                || live.command_running()
                || live.refusal_check
                || live.error_check
            {
                return;
            }
            if matches!(live.door, DeliveryDoor::Command { .. }) && reminder_standing && !live.telling.reminder() {
                live.telling.reminder_unresolved(true);
            }
            if matches!(live.first, FirstAttempt::LineAwaitingEnter { line }
                if launch == Some(Launch::Invalid) || !live.owns_first_line(line))
            {
                if live.cancel_first_line() {
                    drop(slots);
                    self.announce(key.member);
                }
                return;
            }
            // A change waits for rest. Finish the untouched line already in the prompt
            // before that change, even if real mail has since taken priority.
            let boot_in_prompt = live.telling.role_boot_in_prompt();
            let first_held = self.closing.load(std::sync::atomic::Ordering::SeqCst)
                || slot.stop_guard.is_some()
                || slot.start_as_new
                || (slot.change_at_rest && !boot_in_prompt)
                || sibling;
            if boot_in_prompt {
                if first_held || live.had_person_input || live.telling.reminder() {
                    return;
                }
                newest = Some(ROLE_BOOT_HEAD);
            } else if head.is_none() && live.wants_role_boot() {
                if first_held || !live.role_boot_ready(now) || live.telling.reminder() {
                    return;
                }
                newest = Some(ROLE_BOOT_HEAD);
            }
            let first = match may_step(live) {
                MayStep::Hold => return,
                MayStep::Ordinary => false,
                MayStep::FirstOnly => {
                    let Some(Launch::Current { switch_pending, rests_until }) = launch else {
                        return;
                    };
                    if first_held
                        || (switch_pending && !boot_in_prompt)
                        || !newest.is_some_and(|head| live.first_eligible(now, head))
                    {
                        return;
                    }
                    // That alone is in the way: looked at again, all of it, as that rest ends.
                    // Nothing else would have the board look then, where no work waits in line.
                    if rests_until.is_some() {
                        slot.rest_until = rests_until;
                        return;
                    }
                    true
                }
            };
            // Only an Enter already owed to a line in the prompt may go
            // through while a sibling owns the member's sole marker.
            if sibling && !live.telling.line_waits_for_enter() {
                return;
            }
            let pointer = if newest == Some(ROLE_BOOT_HEAD) {
                text::role_boot(live.supports_mcp)
            } else {
                text::pointer(live.supports_mcp)
            };
            let before = live.telling.clone();
            let read_before = live.read_this_turn.clone();
            let early_before = live.early_read;
            // Keep any Enter owed to a line in the prompt. After one grace
            // period an otherwise writable but silent pane may be told again.
            // Expiry alone never retires the receipt.
            let newest = newest.filter(|_| early_before.is_none_or(|early| now >= early.deliver_at));
            let step = live.telling.next(now.as_u64(), newest, door_full);
            if matches!(step, Step::TypeLine { .. })
                && matches!(live.door, DeliveryDoor::Command { .. })
                && (live.had_person_input || reminder_standing)
            {
                live.telling = before;
                return;
            }
            if let Step::StartAgain { upto } = step {
                // What waited as its provider asked it to slow down stays unread ([`Self::on_refusal`]).
                if slot.rate_limited {
                    return;
                }
                Planned::StartAgain { upto }
            } else if let Step::Run { session, upto, selection } = step {
                let DeliveryDoor::Command { program, args, .. } = &live.door else {
                    live.telling = before;
                    return;
                };
                if live.telling.selection() != selection
                    || !live.telling.thread_fresh()
                    || live.telling.reminder()
                    || reminder_standing
                    || !run_link_ok(live, first)
                    || (first && !first_step_fits(live.first, &Step::Run { session: session.clone(), upto, selection }))
                {
                    live.telling = before;
                    return;
                }
                Planned::Run(PendingRun {
                    session,
                    upto,
                    selection,
                    program: program.clone(),
                    args: args.clone(),
                    pointer,
                    first,
                    early_before,
                    run_gen: live.run_gen(),
                })
            } else {
                if first {
                    let allowed = first_step_fits(live.first, &step)
                        && match (live.first, &step) {
                            (FirstAttempt::LineAwaitingEnter { line }, Step::PressEnter) => {
                                live.first_event(FirstEvent::ReserveEnter { line, at: now })
                            }
                            (_, Step::TypeLine { .. }) => true,
                            _ => false,
                        };
                    if !allowed {
                        live.telling = before;
                        return;
                    }
                }
                #[cfg(test)]
                let recorded = live.link.as_mut().and_then(|link| link.writes.as_mut()).map(|writes| {
                    if step != Step::Nothing {
                        writes.actions.push((step.clone(), pointer));
                    }
                    !writes.fail
                });
                let write = match step {
                    Step::Nothing | Step::Run { .. } | Step::StartAgain { .. } => return,
                    Step::TypeLine { upto } => {
                        live.telling.line_typed(now.as_u64(), upto);
                        if first && !live.first_event(FirstEvent::ReserveLine { line: live.telling.prompt_revision() })
                        {
                            live.telling = before;
                            return;
                        }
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
                };
                Planned::Write(Box::new(PendingWrite {
                    before,
                    read_before,
                    early_before,
                    after: live.telling.clone(),
                    write,
                    #[cfg(test)]
                    recorded,
                }))
            }
        };
        if let Planned::StartAgain { upto } = planned {
            let asked_for = |telling: &Telling| telling.state() == Some(ProgramState::Error) || telling.untried();
            let rest = self.board.active_cooldown(key.member).ok().flatten();
            let Some(run) = self.take_while(key, &pane_id, asked_for) else {
                let mut slots = self.slots();
                let Some(slot) = slots.get_mut(&key) else { return };
                match &mut slot.live {
                    // It was told nothing, and still is to be: asked again as its member's rest ends, and
                    // by each pass that comes.
                    Some(live) if matches!(live.door, DeliveryDoor::Command { .. }) => {
                        slot.rest_until = rest.map(|rest| EpochMs::from_raw(rest.until_ms));
                    }
                    // It rests, or is held by something else: no clock tries this again (`QM-11`).
                    Some(live) => live.telling.not_started_again(upto),
                    None => {}
                }
                return;
            };
            drop(_held);
            drop(turn);
            self.end_off_the_pass(key, move |me| me.end_to_start_again(&run));
            return;
        }
        if let Planned::Run(pending) = planned {
            // Step 2 (outside `slots()`, under `_held` + `turn`): write the durable reminder row
            // before spawning anything (`CID-07`, `CID-I5`).
            let reminder = cf_ledger::Reminder {
                member_id: key.member,
                task_id: key.task,
                head: pending.upto,
                run_gen: pending.run_gen.unwrap_or(0),
                thread: pending.session.clone(),
                sent_at_ms: self.board.now(),
            };
            match self.board.ledger().reminder_set(&reminder) {
                Ok(cf_ledger::ReminderSet::Written) => {}
                Ok(cf_ledger::ReminderSet::Standing(_)) => {
                    if let Some(live) =
                        self.slots().get_mut(&key).and_then(|s| s.live.as_mut()).filter(|l| l.pane_id == pane_id)
                    {
                        live.telling.reminder_unresolved(true);
                    }
                    drop(_held);
                    drop(turn);
                    self.announce(key.member);
                    return;
                }
                Err(err) => {
                    warn_err("reminder_set", Err::<(), _>(err));
                    return;
                }
            }
            // Step 3: re-acquire `slots()` and re-verify every condition before committing
            // `Dispatch` (OSC status or `member_closed` can race without `turn`).
            let expected_step =
                Step::Run { session: pending.session.clone(), upto: pending.upto, selection: pending.selection };
            let newest_after = newest.filter(|_| pending.early_before.is_none_or(|early| now >= early.deliver_at));
            let committed = {
                let mut slots = self.slots();
                let valid = slots.get_mut(&key).and_then(|slot| {
                    let live = slot.live.as_mut().filter(|live| live.pane_id == pane_id)?;
                    if live.run_gen() != pending.run_gen
                        || run.as_ref().is_some_and(|(_, role, grant)| {
                            live.grant != *grant || live.link.as_ref().is_none_or(|link| link.role != *role)
                        })
                        || live.command_running()
                        || live.refusal_check
                        || live.error_check
                        || !matches!(live.door, DeliveryDoor::Command { .. })
                        || live.telling.selection() != pending.selection
                        || !live.telling.thread_fresh()
                        || live.telling.reminder()
                        || (pending.upto == ROLE_BOOT_HEAD && !live.role_boot_ready(now))
                        || !run_link_ok(live, pending.first)
                    {
                        return None;
                    }
                    let step_gate = may_step(live);
                    if pending.first {
                        if step_gate != MayStep::FirstOnly
                            || self.closing.load(std::sync::atomic::Ordering::SeqCst)
                            || slot.stop_guard.is_some()
                            || slot.start_as_new
                            || slot.change_at_rest
                            || !live.first_eligible(now, pending.upto)
                            || !first_step_fits(live.first, &expected_step)
                        {
                            return None;
                        }
                    } else if step_gate != MayStep::Ordinary {
                        return None;
                    }
                    if live.telling.clone().next(now.as_u64(), newest_after, door_full) != expected_step {
                        return None;
                    }
                    if pending.first && !live.first_event(FirstEvent::ReserveRun { at: now }) {
                        return None;
                    }
                    #[cfg(test)]
                    let recorded = live.link.as_mut().and_then(|link| link.writes.as_mut()).map(|writes| {
                        writes.actions.push((expected_step.clone(), pending.pointer));
                        !writes.fail
                    });
                    let token = live.telling.command_started(pending.upto);
                    live.telling.reminder_unresolved(true);
                    live.dispatch = Some(Dispatch {
                        token,
                        pane_id: pane_id.clone(),
                        run_gen: pending.run_gen,
                        selection: pending.selection,
                    });
                    if pending.early_before.is_none() {
                        live.read_this_turn = None;
                    }
                    #[cfg(test)]
                    let out = (token, recorded.is_some());
                    #[cfg(not(test))]
                    let out = (token, false);
                    Some(out)
                });
                valid
            };
            let Some((token, is_recorded)) = committed else {
                // Nothing was spawned: remove the row written just above.
                warn_err("reminder_clear_aborted_run", self.board.ledger().reminder_clear(key.member, key.task));
                return;
            };
            drop(_held);
            drop(turn);
            if is_recorded {
                self.announce(key.member);
                return;
            }
            // Step 4: start the harness command on its own thread with `outcome_within`.
            let filled: Vec<String> = pending
                .args
                .iter()
                .map(|arg| arg.replace("{session}", &pending.session).replace("{line}", pending.pointer))
                .collect();
            let program = pending.program;
            let run_gen = pending.run_gen;
            let early_before = pending.early_before;
            let pane_for_thread = pane_id.clone();
            let me = Arc::clone(self);
            let started = std::thread::Builder::new().name("cf-door-command".to_owned()).spawn(move || {
                let outcome = match find_program(&me.cfg.env, &program)
                    .and_then(|p| cf_harness::resolve_executable(&program, p).ok())
                {
                    None => cf_engine::Outcome::NotStarted,
                    Some(program) => {
                        // As its terminal was started: what the harness is told apart by there, its own
                        // home among it, may be set in the person's login shell alone.
                        let command = crate::quota::program_at(&me.cfg.env, &program).args(filled);
                        match command.outcome_within(COMMAND_LIMIT) {
                            cf_process::CommandOutcome::NotStarted(_) => cf_engine::Outcome::NotStarted,
                            cf_process::CommandOutcome::Exited(Some(0)) => cf_engine::Outcome::Exit(true),
                            cf_process::CommandOutcome::Exited(_) | cf_process::CommandOutcome::WaitFailed(_) => {
                                cf_engine::Outcome::Exit(false)
                            }
                            cf_process::CommandOutcome::TimedOut => cf_engine::Outcome::TimedOut,
                        }
                    }
                };
                me.command_ended(key, &pane_for_thread, run_gen, token, outcome, early_before);
            });
            if started.is_err() {
                self.command_ended(key, &pane_id, run_gen, token, cf_engine::Outcome::NotStarted, early_before);
                return;
            }
            self.announce(key.member);
            return;
        }
        let Planned::Write(pending_write) = planned else { unreachable!() };
        let PendingWrite {
            before,
            read_before,
            early_before,
            after,
            write,
            #[cfg(test)]
            recorded,
        } = *pending_write;
        drop(turn);
        let typing_line = matches!(write, Write::Line(..));
        let file_write = matches!(write, Write::File(..));
        let written = match write {
            #[cfg(test)]
            _ if recorded.is_some() => recorded == Some(true),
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
                if live.run_gen() != run.as_ref().map(|(generation, ..)| *generation) {
                    return;
                }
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
                if !written {
                    live.cancel_first_line();
                }
            }
        }
        drop(_held);
        self.announce(key.member);
    }

    /// The harness's own command for handing a line in is over (`CID-07`). Acts only when `key`
    /// still holds the exact `Dispatch` with `(pane_id, run_gen, token)`. `Outcome::NotStarted`
    /// removes the durable reminder row and marks `DoorFailed`; `Exit(_)` and `TimedOut` keep the
    /// row and wait `taken_within_ms` before holding as `ReminderUnresolved`.
    pub(super) fn command_ended(
        &self,
        key: PaneKey,
        pane_id: &str,
        run_gen: Option<i64>,
        token: u64,
        outcome: cf_engine::Outcome,
        prior: Option<EarlyRead>,
    ) {
        {
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            let matches_dispatch = |live: &LivePane| {
                live.pane_id == pane_id
                    && live
                        .dispatch
                        .as_ref()
                        .is_some_and(|d| d.token == token && d.pane_id == pane_id && d.run_gen == run_gen)
            };
            if outcome == cf_engine::Outcome::NotStarted {
                let matched = self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(matches_dispatch);
                if !matched {
                    return;
                }
                let cleared = self.board.ledger().reminder_clear(key.member, key.task);
                let cleared_ok = cleared.is_ok();
                warn_err("reminder_clear_not_started", cleared);
                let mut slots = self.slots();
                let Some(live) =
                    slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| matches_dispatch(live))
                else {
                    return;
                };
                live.dispatch = None;
                if cleared_ok {
                    live.telling.reminder_unresolved(false);
                }
                live.telling.command_ended(self.uptime_ms().as_u64(), token, outcome);
            } else {
                let mut slots = self.slots();
                let Some(live) =
                    slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| matches_dispatch(live))
                else {
                    return;
                };
                live.dispatch = None;
                if live.telling.command_ended(self.uptime_ms().as_u64(), token, outcome) {
                    if let Some(early) = prior {
                        live.submitted_after_read(early);
                    }
                }
            }
        }
        self.wake.notify_one();
        self.announce(key.member);
    }
}
