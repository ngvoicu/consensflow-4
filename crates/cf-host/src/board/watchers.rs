use super::*;

/// Maximum simultaneous child/sub-agent blocks tracked per terminal so noisy OSC output stays bounded.
pub(super) const MAX_TRACKED_CHILD_BLOCKS: usize = 32;

/// Frozen at Done, before the receipt buffer or the connection can change.
/// The transcript may arrive after recovery, another loss, or another turn.
pub(super) struct TurnEnd {
    key: PaneKey,
    pane_id: String,
    generation: Option<i64>,
    seq: u64,
    began: Option<EpochMs>,
    prev_reply: Option<ReplyCursor>,
    line: Option<String>,
    retrying: bool,
    pub(super) read_work: bool,
    pub(super) failed: bool,
    pub(super) refusal_first: bool,
}

impl TurnEnd {
    fn current(&self, live: &LivePane) -> bool {
        live.pane_id == self.pane_id
            && live.run_gen() == self.generation
            && (!self.refusal_first && self.generation.is_none() || live.refusal_seq == self.seq)
    }
}

type Failure = (Option<cf_harness::record::Refusal>, Option<cf_harness::record::TurnError>);

/// Settled usage and credit refusals use the same protected decision before or
/// after EOF. An ordinary exit still belongs to the startup/exit path.
fn settles_refusal(refusal: Option<&cf_harness::record::Refusal>) -> bool {
    use cf_harness::record::Refused;
    refusal.is_some_and(|r| matches!(r.refused, Refused::Usage | Refused::Credits))
}

/// A terminal's conversation as its harness's record says it, read once: its harness, the
/// record's text (its end), and whose terminal it is.
struct TerminalRecord {
    harness: Arc<dyn Harness>,
    text: String,
    member: Member,
}

/// Only the last token count in the refused turn can identify a metered bucket.
fn codex_limit_id(text: &str) -> Option<String> {
    for line in text.lines().rev() {
        let Ok(event) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let payload = &event["payload"];
        match (event["type"].as_str(), payload["type"].as_str()) {
            (Some("event_msg"), Some("token_count")) => {
                let limits = &payload["rate_limits"];
                return limits.get("limit_id").or_else(|| limits.get("limitId"))?.as_str().map(str::to_owned);
            }
            (Some("event_msg"), Some("task_started" | "user_message" | "thread_settings_applied"))
            | (Some("turn_context"), _) => break,
            (Some("response_item"), Some("message")) if payload["role"] == "user" => break,
            _ => {}
        }
    }
    None
}

/// Whether what a record says was written at `at_ms` is of the turn that began at `since_ms`:
/// not before it, by more than a harness's clock may be behind the host's. Either unknown: it is.
fn of_this_turn(since_ms: Option<EpochMs>, at_ms: Option<u64>) -> bool {
    match (since_ms, at_ms) {
        (Some(since), Some(at)) => EpochMs::from_raw(at).saturating_add_ms(REFUSAL_CLOCK_SLACK_MS) >= since,
        _ => true,
    }
}

impl BoardRuntime {
    /// Follows one terminal's pane: what it reports, when its turn ends, and when it is gone.
    /// Subscribes to the dedicated lifecycle channel (`subscribe_lifecycle`) so high-volume PTY
    /// byte output can never lag or drop status transitions, and offloads all blocking work onto
    /// `spawn_blocking` (`ARCH-09`, `ARCH-23`).
    pub(super) async fn watch(self: Arc<Self>, key: PaneKey, pane: Arc<PaneHandle>) {
        let pane_id = pane.pane_id().to_owned();
        let mut events = pane.subscribe_lifecycle();
        // What was reported before this began to listen: also that there is no state to show, which
        // leaves no root report.
        let now = pane.snapshot();
        if now.status_seen {
            self.heard(key, &pane_id, &pane, now.root_status, &now.sub_statuses).await;
        }
        let mut alive = now.alive;
        while alive {
            match events.recv().await {
                // With no root report, the harness has taken its report back.
                Ok(PaneLifecycleEvent::StatusChanged { root, subs, .. }) => {
                    self.heard(key, &pane_id, &pane, root, &subs).await
                }
                Ok(PaneLifecycleEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => {
                    alive = false;
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let now = pane.snapshot();
                    self.heard(key, &pane_id, &pane, now.root_status, &now.sub_statuses).await;
                    alive = now.alive;
                }
            }
        }
        let (me, pid) = (Arc::clone(&self), pane_id.clone());
        let _ = tokio::task::spawn_blocking(move || me.pane_ended(key, &pid)).await;
        // A program that ended by itself may have left something running: that is ended
        // too, so that nothing of a terminal that is gone works on in the project's folder.
        let me = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || me.end_leftovers(&pane)).await;
    }

    /// What a terminal's harness reports, as the board takes it ([`LivePane::hear`]): for the
    /// notes the person may need of it, then for its turn and its telling.
    pub(super) async fn heard(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        pane: &Arc<PaneHandle>,
        root: Option<cf_proto::Osc7501Record>,
        subs: &[cf_proto::Osc7501Record],
    ) {
        let root = self.hear(key, pane_id, root);
        self.notice_status(key, pane_id, pane, root.as_ref(), subs);
        let (me, pid) = (Arc::clone(self), pane_id.to_owned());
        let report = root.map(|root| (root.state, root.msg));
        let _ = tokio::task::spawn_blocking(move || me.reported(key, &pid, report)).await;
    }

    /// What a terminal's harness reports, for the notes the person may need of it: one that
    /// waits to be signed in, on its folder's trust, or on anything else in its terminal (root
    /// or sub-agent). A report taken back is no block.
    pub(super) fn notice_status(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        pane: &Arc<PaneHandle>,
        root: Option<&cf_proto::Osc7501Record>,
        subs: &[cf_proto::Osc7501Record],
    ) {
        match root {
            Some(root) => {
                self.signs_in(key, pane_id, pane, root);
                self.folder_trust_notice(key, pane_id, pane, root);
                self.blocked_notice_after(key, pane_id, pane, root, BLOCKED_NOTICE_STANDS);
            }
            None => self.clear_blocked_notice(key, pane_id),
        }
        self.child_blocked_notices_after(key, pane_id, pane, root, subs, BLOCKED_NOTICE_STANDS);
    }

    /// Re-checks any standing root `Blocked` status after auto-answer suppression drops so a
    /// waiting prompt is never left silent when the harness does not re-emit OSC 7501.
    pub(super) fn rearm_blocked_notice_after(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        pane: &Arc<PaneHandle>,
        stands: Duration,
    ) {
        let snap = pane.snapshot();
        if !snap.alive {
            return;
        }
        if let Some(root) = self.taken(key, pane_id, snap.root_status) {
            self.blocked_notice_after(key, pane_id, pane, &root, stands);
        }
    }

    /// The terminal is not blocked (or only to be signed in): what the person was told of its
    /// last block is forgotten, and a wait timed for that block tells of none after it.
    pub(super) fn clear_blocked_notice(&self, key: PaneKey, pane_id: &str) {
        let mut slots = self.slots();
        if let Some(live) =
            slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id)
        {
            if live.blocked_state.is_some() {
                live.blocked_state = None;
                live.blocked_seq = live.blocked_seq.wrapping_add(1);
            }
        }
    }

    /// Whether `root` is the folder-trust prompt of `live`'s harness, which its own note tells of
    /// (`TEAM-35`), whether or not that note has been sent.
    fn trust_prompt_of(&self, live: &LivePane, root: &cf_proto::Osc7501Record) -> bool {
        Self::is_folder_trust_prompt(self.asks_folder_trust(&live.started_on.0), !live.telling.idle_seen(), root)
    }

    /// A harness of any kind that waits in its own terminal (on a permission, a question, or
    /// input of a kind it does not say), which nobody may be watching: once it has stood `stands`
    /// as it is (the same kind, the same words), the person is told, once while it stands. One
    /// wait is timed for each such block. Not for a harness that waits to be signed in
    /// ([`Self::signs_in`]), nor for the folder-trust prompt, whose own note tells of it, nor
    /// while the auto-answer watcher has a prompt of its harness's in hand.
    pub(super) fn blocked_notice_after(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        pane: &Arc<PaneHandle>,
        root: &cf_proto::Osc7501Record,
        stands: Duration,
    ) {
        if root.state != ProgramState::Blocked || root.kind == Some(cf_proto::BlockedKind::Auth) {
            self.clear_blocked_notice(key, pane_id);
            return;
        }
        let (kind, msg) = (root.kind, root.msg.clone());
        let wait_seq = root.blocked_seq.or_else(|| {
            pane.snapshot()
                .root_status
                .filter(|r| r.state == ProgramState::Blocked && r.kind == kind && r.msg == msg)
                .and_then(|r| r.blocked_seq)
        });
        let seq = {
            let mut slots = self.slots();
            let Some(live) =
                slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id)
            else {
                return;
            };
            if self.trust_prompt_of(live, root) {
                live.blocked_state = None;
                live.blocked_seq = live.blocked_seq.wrapping_add(1);
                return;
            }
            if live.auto_answer_suppress.load(std::sync::atomic::Ordering::Acquire) {
                // Invalidate any changed or un-notified block state while suppressed so a wait
                // that transitions A -> B -> A during suppression cannot be deduped permanently
                // when suppression drops; preserve `notified == true` only for the unchanged wait.
                let same_already_notified = live
                    .blocked_state
                    .as_ref()
                    .is_some_and(|was| was.notified && was.kind == kind && was.msg == msg && was.wait_seq == wait_seq);
                if !same_already_notified && live.blocked_state.is_some() {
                    live.blocked_state = None;
                    live.blocked_seq = live.blocked_seq.wrapping_add(1);
                }
                return;
            }
            // Timed already, or told already: the same wait reported again.
            if live
                .blocked_state
                .as_ref()
                .is_some_and(|was| was.kind == kind && was.msg == msg && was.wait_seq == wait_seq)
            {
                return;
            }
            live.blocked_seq = live.blocked_seq.wrapping_add(1);
            live.blocked_state = Some(RootBlocked { kind, msg: msg.clone(), wait_seq, notified: false });
            live.blocked_seq
        };
        let (me, pane_id, pane) = (Arc::clone(self), pane_id.to_owned(), Arc::clone(pane));
        self.rt.spawn(async move {
            // No wait outlives its pane.
            let mut events = pane.subscribe_lifecycle();
            if !pane.snapshot().alive {
                return;
            }
            let ended = async {
                loop {
                    if let Ok(PaneLifecycleEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) =
                        events.recv().await
                    {
                        return;
                    }
                }
            };
            tokio::select! {
                () = tokio::time::sleep(stands) => {}
                () = ended => return,
            }
            let _ = tokio::task::spawn_blocking(move || {
                if me.closing.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                let snap = pane.snapshot();
                let Some(root) = snap.root_status.filter(|root| {
                    snap.alive
                        && root.state == ProgramState::Blocked
                        && root.kind == kind
                        && root.msg == msg
                        && (wait_seq.is_none() || root.blocked_seq == wait_seq)
                }) else {
                    return;
                };
                {
                    let mut slots = me.slots();
                    let Some(live) =
                        slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id)
                    else {
                        return;
                    };
                    if live.blocked_seq != seq
                        || live.blocked_state != Some(RootBlocked { kind, msg: msg.clone(), wait_seq, notified: false })
                    {
                        return;
                    }
                    // Its own note tells of it, or the auto-answer watcher has it in hand: the
                    // next report of it (or rearm when suppression drops) times a wait anew.
                    if me.trust_prompt_of(live, &root)
                        || live.auto_answer_suppress.load(std::sync::atomic::Ordering::Acquire)
                    {
                        live.blocked_state = None;
                        live.blocked_seq = live.blocked_seq.wrapping_add(1);
                        return;
                    }
                    live.blocked_state = Some(RootBlocked { kind, msg: msg.clone(), wait_seq, notified: true });
                }
                if me.closing.load(std::sync::atomic::Ordering::SeqCst) {
                    return;
                }
                if me.board.tell_member_blocked(key.member, key.task, kind, msg.as_deref()).unwrap_or(false) {
                    me.announce(key.member);
                    me.wake.notify_one();
                }
            })
            .await;
        });
    }

    fn sub_still_blocked(
        subs: &[cf_proto::Osc7501Record],
        child_id: &str,
        kind: Option<cf_proto::BlockedKind>,
        msg: Option<&str>,
    ) -> bool {
        subs.iter().any(|sub| {
            sub.id.as_deref() == Some(child_id)
                && sub.state == ProgramState::Blocked
                && sub.kind == kind
                && sub.msg.as_deref() == msg
        })
    }

    fn root_mirrors_child(
        root: Option<&cf_proto::Osc7501Record>,
        kind: Option<cf_proto::BlockedKind>,
        msg: Option<&str>,
    ) -> bool {
        root.is_some_and(|root| {
            root.state == ProgramState::Blocked
                && root.kind != Some(cf_proto::BlockedKind::Auth)
                && root.kind == kind
                && root.msg.as_deref() == msg
        })
    }

    fn next_child_turn_active(was_active: bool, state: Option<ProgramState>) -> bool {
        // Exact match with `cf_engine::Telling::status` (`telling.rs:318-322`): `Working` enters a
        // turn, `Blocked`/`Error` preserve whether a turn was already active, and `Idle`/`Done`/
        // `None` end it.
        match state {
            Some(ProgramState::Working) => true,
            Some(ProgramState::Blocked | ProgramState::Error) => was_active,
            Some(ProgramState::Idle | ProgramState::Done) | None => false,
        }
    }

    fn child_turn_ended(was_active: bool, state: Option<ProgramState>) -> bool {
        was_active && matches!(state, Some(ProgramState::Done | ProgramState::Idle))
    }

    fn child_pending_matches(&self, key: PaneKey, pane_id: &str, child_id: &str, seq: u64) -> bool {
        self.slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .filter(|live| live.pane_id == pane_id)
            .and_then(|live| live.child_blocked.get(child_id))
            .is_some_and(|entry| entry.phase == ChildBlockPhase::Pending(seq))
    }

    fn root_mirrors_or_ended_for_child(
        &self,
        key: PaneKey,
        pane_id: &str,
        root: Option<cf_proto::Osc7501Record>,
        kind: Option<cf_proto::BlockedKind>,
        msg: Option<&str>,
    ) -> bool {
        let slots = self.slots();
        let Some(live) = slots.get(&key).and_then(|slot| slot.live.as_ref()).filter(|live| live.pane_id == pane_id)
        else {
            return true;
        };
        let taken = root.map(|r| live.taken(r));
        Self::child_turn_ended(live.child_turn_active, taken.as_ref().map(|r| r.state))
            || Self::root_mirrors_child(taken.as_ref(), kind, msg)
    }

    /// Tracks child/sub-agent OSC 7501 `Blocked` waits (`id: Some(_)`) bounded per pane,
    /// deduplicated by `(id, kind, msg)` with per-entry monotonic sequence numbers so cleared,
    /// replaced, mirrored, or previous-turn waits never produce stale or duplicate notices
    /// (`T-1808`).
    ///
    /// - Simultaneous root + child waits with the exact same `(kind, msg)` suppress only child
    ///   delivery (`Mirrored`) while preserving `Notified` / `Retired` history across brief
    ///   root mirrors; distinct simultaneous waits (or a child still blocked after root clears)
    ///   surface independently with child attribution.
    /// - A genuine root turn end (consistent with `cf_engine::Telling`: active turn through
    ///   `Working`, `Blocked`, or `Error` ending at `Done`/`Idle`) retires active in-turn child
    ///   waits (`Retired`) so orphaned `sub_statuses` neither fire stale timers nor replay on the
    ///   next turn, while startup `Blocked -> Idle` before work and fresh independent child waits
    ///   while idle/done (or under passive agy `"Approve plan"`) still surface cleanly.
    pub(super) fn child_blocked_notices_after(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        pane: &Arc<PaneHandle>,
        root: Option<&cf_proto::Osc7501Record>,
        subs: &[cf_proto::Osc7501Record],
        stands: Duration,
    ) {
        let mut active: std::collections::BTreeMap<String, (Option<cf_proto::BlockedKind>, Option<String>, bool)> =
            std::collections::BTreeMap::new();
        for sub in subs {
            if sub.state != ProgramState::Blocked || sub.kind == Some(cf_proto::BlockedKind::Auth) {
                continue;
            }
            let Some(child_id) = sub.id.as_deref().filter(|id| !id.trim().is_empty()) else {
                continue;
            };
            let mirrored = Self::root_mirrors_child(root, sub.kind, sub.msg.as_deref());
            active.insert(child_id.to_owned(), (sub.kind, sub.msg.clone(), mirrored));
        }

        let root_state = root.map(|r| r.state);
        let to_arm: Vec<(String, u64, Option<cf_proto::BlockedKind>, Option<String>)> = {
            let mut slots = self.slots();
            let Some(live) =
                slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id)
            else {
                return;
            };
            let turn_ended = Self::child_turn_ended(live.child_turn_active, root_state);
            live.child_turn_active = Self::next_child_turn_active(live.child_turn_active, root_state);

            live.child_blocked.retain(|id, tracked| {
                active.get(id).is_some_and(|(kind, msg, _)| tracked.kind == *kind && tracked.msg == *msg)
            });

            if turn_ended {
                for tracked in live.child_blocked.values_mut() {
                    tracked.phase = ChildBlockPhase::Retired;
                }
                for (child_id, (kind, msg, _)) in active {
                    if live.child_blocked.contains_key(&child_id) {
                        continue;
                    }
                    if live.child_blocked.len() >= MAX_TRACKED_CHILD_BLOCKS {
                        break;
                    }
                    live.child_blocked.insert(child_id, ChildBlocked { kind, msg, phase: ChildBlockPhase::Retired });
                }
                Vec::new()
            } else {
                let mut armed = Vec::new();
                for (child_id, (kind, msg, mirrored)) in active {
                    if let Some(tracked) = live.child_blocked.get_mut(&child_id) {
                        match tracked.phase {
                            ChildBlockPhase::Notified | ChildBlockPhase::Retired => {}
                            ChildBlockPhase::Pending(_) if mirrored => {
                                tracked.phase = ChildBlockPhase::Mirrored;
                            }
                            ChildBlockPhase::Mirrored if !mirrored => {
                                live.child_blocked_seq = live.child_blocked_seq.wrapping_add(1);
                                let seq = live.child_blocked_seq;
                                tracked.phase = ChildBlockPhase::Pending(seq);
                                armed.push((child_id, seq, kind, msg));
                            }
                            ChildBlockPhase::Pending(_) | ChildBlockPhase::Mirrored => {}
                        }
                        continue;
                    }
                    if live.child_blocked.len() >= MAX_TRACKED_CHILD_BLOCKS {
                        break;
                    }
                    if mirrored {
                        live.child_blocked
                            .insert(child_id, ChildBlocked { kind, msg, phase: ChildBlockPhase::Mirrored });
                    } else {
                        live.child_blocked_seq = live.child_blocked_seq.wrapping_add(1);
                        let seq = live.child_blocked_seq;
                        live.child_blocked.insert(
                            child_id.clone(),
                            ChildBlocked { kind, msg: msg.clone(), phase: ChildBlockPhase::Pending(seq) },
                        );
                        armed.push((child_id, seq, kind, msg));
                    }
                }
                armed
            }
        };

        for (child_id, seq, kind, msg) in to_arm {
            let (me, pane_id, pane) = (Arc::clone(self), pane_id.to_owned(), Arc::clone(pane));
            self.rt.spawn(async move {
                let mut events = pane.subscribe_lifecycle();
                let initial = pane.snapshot();
                if !initial.alive
                    || !Self::sub_still_blocked(&initial.sub_statuses, &child_id, kind, msg.as_deref())
                    || !me.child_pending_matches(key, &pane_id, &child_id, seq)
                    || me.root_mirrors_or_ended_for_child(key, &pane_id, initial.root_status, kind, msg.as_deref())
                {
                    return;
                }
                let ended = async {
                    loop {
                        match events.recv().await {
                            Ok(PaneLifecycleEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => return,
                            Ok(PaneLifecycleEvent::StatusChanged { root, subs, .. }) => {
                                if !Self::sub_still_blocked(&subs, &child_id, kind, msg.as_deref())
                                    || !me.child_pending_matches(key, &pane_id, &child_id, seq)
                                    || me.root_mirrors_or_ended_for_child(key, &pane_id, root, kind, msg.as_deref())
                                {
                                    return;
                                }
                            }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                let snap = pane.snapshot();
                                if !snap.alive
                                    || !Self::sub_still_blocked(&snap.sub_statuses, &child_id, kind, msg.as_deref())
                                    || !me.child_pending_matches(key, &pane_id, &child_id, seq)
                                    || me.root_mirrors_or_ended_for_child(
                                        key,
                                        &pane_id,
                                        snap.root_status,
                                        kind,
                                        msg.as_deref(),
                                    )
                                {
                                    return;
                                }
                            }
                        }
                    }
                };
                tokio::select! {
                    () = tokio::time::sleep(stands) => {}
                    () = ended => return,
                }
                let _ = tokio::task::spawn_blocking(move || {
                    if me.closing.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    let snap = pane.snapshot();
                    if !snap.alive || !Self::sub_still_blocked(&snap.sub_statuses, &child_id, kind, msg.as_deref()) {
                        return;
                    }
                    {
                        let mut slots = me.slots();
                        let Some(live) = slots
                            .get_mut(&key)
                            .and_then(|slot| slot.live.as_mut())
                            .filter(|live| live.pane_id == pane_id)
                        else {
                            return;
                        };
                        let root_taken = snap.root_status.map(|root| live.taken(root));
                        let turn_ended =
                            Self::child_turn_ended(live.child_turn_active, root_taken.as_ref().map(|r| r.state));
                        let Some(entry) = live.child_blocked.get_mut(&child_id) else {
                            return;
                        };
                        // Validate generation seq BEFORE any state mutation.
                        if entry.phase != ChildBlockPhase::Pending(seq) || entry.kind != kind || entry.msg != msg {
                            return;
                        }
                        if turn_ended {
                            entry.phase = ChildBlockPhase::Retired;
                            return;
                        }
                        if Self::root_mirrors_child(root_taken.as_ref(), kind, msg.as_deref()) {
                            entry.phase = ChildBlockPhase::Mirrored;
                            return;
                        }
                        entry.phase = ChildBlockPhase::Notified;
                    }
                    if me.closing.load(std::sync::atomic::Ordering::SeqCst) {
                        return;
                    }
                    if me
                        .board
                        .tell_member_child_blocked(key.member, key.task, &child_id, kind, msg.as_deref())
                        .unwrap_or(false)
                    {
                        me.announce(key.member);
                        me.wake.notify_one();
                    }
                })
                .await;
            });
        }
    }

    /// Some harnesses briefly ask for sign-in at startup. Report only a prompt that persists.
    pub(super) fn signs_in(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        pane: &Arc<PaneHandle>,
        root: &cf_proto::Osc7501Record,
    ) {
        if root.state != ProgramState::Blocked || root.kind != Some(cf_proto::BlockedKind::Auth) {
            return;
        }
        if key.task.is_none() && self.slots().get(&key).is_none_or(|s| s.retry_attempt.is_none()) {
            return;
        }
        let (me, pane_id, pane) = (Arc::clone(self), pane_id.to_owned(), Arc::clone(pane));
        self.rt.spawn(async move {
            tokio::time::sleep(SIGN_IN_STANDS).await;
            let _ = tokio::task::spawn_blocking(move || {
                let still = pane.snapshot().root_status.is_some_and(|root| {
                    root.state == ProgramState::Blocked && root.kind == Some(cf_proto::BlockedKind::Auth)
                });
                let its = me
                    .slots()
                    .get(&key)
                    .and_then(|slot| slot.live.as_ref())
                    .is_some_and(|live| live.pane_id == pane_id);
                if still && its {
                    let until = me.wall_now().saturating_add_ms(DEFAULT_QUOTA_COOLDOWN_MS);
                    if me.fail_retry(key, &pane_id, |live| live.telling.state() == Some(ProgramState::Blocked)) {
                        return;
                    }
                    if key.task.is_some() {
                        warn_err(
                            "tell_of_signin",
                            me.board.tell_of(key.member, key.task, &Trouble::HarnessError(Cause::SignIn)),
                        );
                    } else {
                        me.notify_coordinator_attention(
                            "tell_coordinator_attention_signin",
                            key,
                            Attention::Blocked(Cause::SignIn),
                            until,
                        );
                    }
                }
            })
            .await;
        });
    }

    /// Detects a pane blocked on one-time folder trust, of a harness that asks it where no
    /// launch can say so (Claude Code: [`cf_harness::HarnessMeta::asks_folder_trust`]), via OSC
    /// 7501 alone (zero screen-scraping, zero writes to `~/.claude`), and notifies the person
    /// once (`TEAM-35`).
    pub(super) fn folder_trust_notice(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        pane: &Arc<PaneHandle>,
        root: &cf_proto::Osc7501Record,
    ) {
        if !Self::is_folder_trust_block(root, self.folder_trust_eligible(key, pane_id)) {
            return;
        }
        let (me, pane_id, pane) = (Arc::clone(self), pane_id.to_owned(), Arc::clone(pane));
        self.rt.spawn(async move {
            tokio::time::sleep(TRUST_NOTICE_STANDS).await;
            let _ = tokio::task::spawn_blocking(move || {
                let still = pane.snapshot().root_status.is_some_and(|root| {
                    root.state == ProgramState::Blocked && root.kind == Some(cf_proto::BlockedKind::Permission)
                });
                if still {
                    me.notify_folder_trust_once(key, &pane_id);
                }
            })
            .await;
        });
    }

    /// Whether a harness started on `harness` asks about a folder's trust itself.
    fn asks_folder_trust(&self, harness: &str) -> bool {
        self.harnesses.get(harness).is_some_and(|h| h.meta().asks_folder_trust)
    }

    /// Returns `(asks_folder_trust, before_idle_seen, already_told)` for `key`/`pane_id`.
    pub(super) fn folder_trust_eligible(&self, key: PaneKey, pane_id: &str) -> (bool, bool, bool) {
        self.slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .filter(|live| live.pane_id == pane_id)
            .map_or((false, false, true), |live| {
                (self.asks_folder_trust(&live.started_on.0), !live.telling.idle_seen(), live.told_trust)
            })
    }

    /// Pure predicate for whether an OSC 7501 report on a pane whose harness asks about folder
    /// trust indicates that prompt, not yet told of (see [`Self::is_folder_trust_prompt`]).
    pub(super) fn is_folder_trust_block(
        root: &cf_proto::Osc7501Record,
        (asks_trust, before_idle, already_told): (bool, bool, bool),
    ) -> bool {
        !already_told && Self::is_folder_trust_prompt(asks_trust, before_idle, root)
    }

    /// Pure predicate for whether an OSC 7501 report on a pane whose harness asks about folder
    /// trust indicates that prompt (either a `Permission` block before first idle or one whose
    /// OSC message mentions trust/folder/workspace), whether or not the person was told of it.
    pub(super) fn is_folder_trust_prompt(asks_trust: bool, before_idle: bool, root: &cf_proto::Osc7501Record) -> bool {
        if !asks_trust {
            return false;
        }
        if root.state != ProgramState::Blocked || root.kind != Some(cf_proto::BlockedKind::Permission) {
            return false;
        }
        if before_idle {
            return true;
        }
        root.msg.as_deref().is_some_and(|msg| {
            let low = msg.to_ascii_lowercase();
            low.contains("trust") || low.contains("folder") || low.contains("workspace")
        })
    }

    /// Sends the one-time folder trust board note to the person if not yet sent on this
    /// terminal (`TEAM-35`).
    pub(super) fn notify_folder_trust_once(&self, key: PaneKey, pane_id: &str) -> bool {
        {
            let mut slots = self.slots();
            let Some(live) = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| {
                live.pane_id == pane_id && self.asks_folder_trust(&live.started_on.0) && !live.told_trust
            }) else {
                return false;
            };
            live.told_trust = true;
        }
        let sent = self.board.tell_folder_trust_needed(key.member, key.task).unwrap_or(false);
        if sent {
            self.announce(key.member);
        }
        sent
    }

    /// A Done without Working can arrive after the next line was sent.
    /// Only retire the marker that was still outstanding at that submission.
    pub(super) fn finish_reported_turn(
        &self,
        key: PaneKey,
        submitted_after: Option<i64>,
    ) -> Result<(), cf_ledger::LedgerError> {
        if let Some(id) = submitted_after {
            let ledger = self.board.ledger();
            return ledger.atomic(|| {
                if matches!(ledger.turn_under_way(key.member)?, Some((_, Some(read), by)) if read == id && by == text::CutBy::Host.code()) {
                    ledger.turn_ended(key.member)?;
                }
                Ok(())
            });
        }
        self.update_turn(key, |ledger| ledger.turn_ended(key.member)).map(|_| ())
    }

    /// What a terminal's harness reports now: its state, and the line of text it sent with it.
    pub(super) fn reported(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        report: Option<(ProgramState, Option<String>)>,
    ) {
        if let Some(end) = self.record_report(key, pane_id, report) {
            if end.refusal_first {
                self.rt.spawn(Arc::clone(self).turn_ended_unless_refused(end));
            } else {
                self.rt.spawn(Arc::clone(self).turn_ended_from_record(end));
            }
        }
    }

    /// Apply the synchronous report. Only the record lookup is deferred.
    pub(super) fn record_report(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        report: Option<(ProgramState, Option<String>)>,
    ) -> Option<TurnEnd> {
        let member_id = key.member;
        let (state, line) = match report {
            Some((state, line)) => (Some(state), line),
            None => (None, None),
        };
        let mut completed = None;
        // Its harness just entered an error spell of its own, named by its sequence number.
        let mut errored = None;
        // A turn of a harness that names its conversation in its record ended: whose
        // conversation, its harness, and the model and effort its terminal was started on.
        let mut named_in_record = None;
        // A turn of such a harness began: the same, for the name its log gives.
        let mut named_in_log = None;
        // A turn began whose prompt's hook came ahead of this report.
        let mut proven = None;
        // Fallback read-only session discovery for a pane whose harness names its own session
        // and has not been heard to (MCP, CLI, a hook): on its first idle and as each turn begins
        // and ends ([`cf_harness::Harness::session_scan`]).
        let mut discover = None;
        // Actions that touch SQLite/board state collected under `self.slots()` and executed AFTER
        // dropping `slots` so lock order is strictly `ledger -> slots()` everywhere (never AB-BA).
        let mut to_keep_record = None;
        let mut turn_began_ms = None;
        let mut turn_ended_row = false;
        let mut submitted_after = None;
        // A turn that ended well once it had read: its member got over any errors in a row.
        let mut went_well = false;
        // A report and its durable transition are one change relative to
        // Inbox. Never reset a receipt while the host is shutting down.
        let turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        {
            let mut slots = self.slots();
            let slot = slots.get_mut(&key)?;
            if slot.pending_exit.as_deref() == Some(pane_id) {
                return None;
            }
            let live = slot.live.as_mut().filter(|live| live.pane_id == pane_id)?;
            // A harness that asks the person something in the middle of a turn reports that
            // it waits, and that it works again once it is answered: the turn that asked
            // goes on (the telling knows; see `Telling::in_turn`). Taken for a new turn, what
            // the turn was brought was forgotten, and a second read brought the next message.
            let before_state = live.telling.state();
            // Out of a block: nothing the auto-answer watcher had in hand holds the board's notes
            // back any longer, until it says so again.
            if before_state == Some(ProgramState::Blocked) && state != Some(ProgramState::Blocked) {
                live.auto_answer_suppress.store(false, std::sync::atomic::Ordering::Release);
            }
            let was_idle_seen = live.telling.idle_seen();
            let was_in_turn = live.telling.in_turn();
            let was_at_work = live.telling.at_work();
            let turn_ended = live.telling.status(self.uptime_ms().as_u64(), state);
            // A changed status can also close an open prompt before its next hook.
            if live.telling.at_work() && !was_at_work {
                slot.desktop_turn_seq = slot.desktop_turn_seq.wrapping_add(1);
            }
            // Its harness is up: the conversation it was started on is one to come back to.
            // Kept in the store (after dropping `slots`), for a host that comes after this one.
            if live.telling.idle_seen() {
                slot.unreported_restart_spent = false;
                to_keep_record = live.take_to_keep();
                if !was_idle_seen {
                    discover = self.to_discover(live);
                }
            }
            if live.telling.in_turn() && !was_in_turn {
                // Inbox may already have opened this turn and stored its message.
                // Adopt that receipt once. Only a genuinely new start resets it.
                live.submitted_after = None;
                let early = live.early_read.take();
                live.begin_link_turn(early.is_some());
                live.turn_began_ms = Some(early.map_or_else(|| self.wall_now(), |early| early.began));
                if early.is_none() {
                    turn_began_ms = live.turn_began_ms;
                    live.read_this_turn = None;
                }
                live.session_used = true;
                slot.dismissed = None;
                slot.rate_limited = false;
                live.refusal_seq = live.refusal_seq.wrapping_add(1);
                live.refusal_check = false;
                proven = live.proven_as_its_turn_began();
                // Its harness has taken a line in the conversation its log names now.
                named_in_log = live.named_by_its_record.clone().map(|(of_task, harness)| {
                    (of_task, harness, live.started_on.1.model.clone(), live.started_on.1.effort.clone())
                });
                discover = discover.or_else(|| self.to_discover(live));
            }
            // A turn that ended (not as the host itself ends): a harness that names its
            // conversation in its record has written it there by now.
            if was_in_turn && !live.telling.in_turn() {
                named_in_record = live.named_by_its_record.clone().map(|(of_task, harness)| {
                    (of_task, harness, live.started_on.1.model.clone(), live.started_on.1.effort.clone())
                });
                discover = discover.or_else(|| self.to_discover(live));
            }
            let failed = turn_ended && live.failed_link_turn();
            let read_work = live.read_in_reported_turn().is_some();
            // Idle or withdrawal ends an active turn too. A fresh Done can
            // complete an early read even when no Working was observed. Do not
            // synthesize the separate Done-only board callbacks below.
            if !live.telling.in_turn()
                && (was_in_turn
                    || ((live.early_read.is_some() || live.submitted_after.is_some())
                        && state == Some(ProgramState::Done)
                        && before_state != state))
            {
                submitted_after = live.finish_turn_reads();
                turn_ended_row = true;
            }
            // A harness that reports anything but an error is over its error, or the person had a
            // hand in it: no Try again waits for it, nor its rate error's retry.
            if state.is_some_and(|state| state != ProgramState::Error) {
                slot.rate_limited = false;
                live.quota_recover_now = false;
                live.quota_recover_on_unread = false;
            }
            if state == Some(ProgramState::Error) {
                if before_state != Some(ProgramState::Error) {
                    // A late Done reader no longer owns this observation.
                    if live.refusal_check {
                        live.refusal_check = false;
                        live.refusal_seq = live.refusal_seq.wrapping_add(1);
                    }
                    live.error_seq = live.error_seq.wrapping_add(1);
                    live.error_check = true;
                    errored = Some(live.error_seq);
                }
            } else {
                live.error_check = false;
                if before_state == Some(ProgramState::Error) {
                    live.error_seq = live.error_seq.wrapping_add(1);
                }
            }
            if turn_ended {
                // Hold delivery and pin this run for both kinds of seat.
                live.refusal_seq = live.refusal_seq.wrapping_add(1);
                live.refusal_check = true;
                completed = Some(TurnEnd {
                    key,
                    pane_id: pane_id.to_owned(),
                    generation: live.run_gen(),
                    seq: live.refusal_seq,
                    began: live.turn_began_ms,
                    prev_reply: live.last_seen_reply,
                    line: line.clone(),
                    retrying: slot.retry_attempt.is_some(),
                    read_work,
                    failed,
                    refusal_first: true,
                });
            }
            // A turn that ended well (idle or done), once it had read: two such, and a fresh
            // conversation of a Chief's or a Counsel's is shown to be well.
            let mut clear_fresh_note = false;
            if was_in_turn
                && !live.telling.in_turn()
                && live.has_read
                && matches!(state, Some(ProgramState::Idle | ProgramState::Done))
            {
                live.healthy_turns = live.healthy_turns.saturating_add(1);
                clear_fresh_note = key.task.is_none() && live.healthy_turns >= FRESH_PROVEN_AFTER_TURNS;
                went_well = true;
            }
            if !live.error_check && !live.refusal_check {
                slot.reported_run = None;
            }
            if clear_fresh_note {
                slot.fresh_proven();
            }
        }
        if errored.is_some() || completed.is_some() {
            let pin = self.reporting_run(key, pane_id);
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.reported_run = pin;
            }
        }
        if let Some(began_ms) = turn_began_ms {
            warn_err("turn_began", self.update_turn(key, |ledger| ledger.turn_began(member_id, began_ms.as_u64())));
        }
        if turn_ended_row {
            warn_err("turn_ended", self.finish_reported_turn(key, submitted_after));
        }
        // Fence desktop control under `self.turn` at the very first turn-end signal; await
        // teardown confirmation strictly after releasing `turn` (`BCU-09`).
        let desktop_rev = (turn_ended_row || completed.is_some())
            .then(|| self.desktop.fence_member(key.member, key.task, "turn ended"));
        // All ledger / board mutations run strictly outside `self.slots()` (canonical lock order).
        if let Some(new) = to_keep_record {
            self.write_down_conversation(member_id, new);
        }
        if let (Some((session, selection, heard)), Ok(Some(member))) = (proven, self.board.ledger().member(member_id)) {
            let proved = Some((pane_id.to_owned(), selection, None));
            let unchecked = lifecycle::ConvCheck::Unchecked;
            self.keep_the_agents_session_with_proof(&member, key, heard, &session, &unchecked, proved);
        }
        if turn_ended_row && key.task.is_none() && named_in_record.is_none() {
            self.copy_standing_soon(member_id);
        }
        if let Some((of_task, harness, model, effort)) = named_in_log {
            self.name_from_its_record_soon(key, of_task, harness, (model, effort), NamedIn::Log);
        }
        if let Some((of_task, harness, model, effort)) = named_in_record {
            self.name_from_its_record_soon(key, of_task, harness, (model, effort), NamedIn::Record);
        }
        drop(turn);
        if let Some(rev) = desktop_rev {
            let _ = rev.wait_sync(Some(&self.rt));
        }
        if went_well {
            self.error_streaks.clear(member_id);
        }
        if let Some(end) = completed.as_mut().filter(|end| end.refusal_first) {
            if key.task.is_some() && !self.board.work_under_way(member_id, key.task).unwrap_or(false) {
                if let Some(live) =
                    self.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| end.current(live))
                {
                    live.refusal_check = false;
                }
                self.finish_pending_exit(key, pane_id);
                end.refusal_first = false;
            }
        }
        if let Some((of_task, harness, launched_at_ms, runs)) = discover {
            self.discover_session_soon(key, of_task, harness, launched_at_ms, runs);
        }
        // What runs under its terminal is written down at each report: its harness as it
        // is once started, and what a turn has running as it begins and ends.
        if self.identities.is_some() {
            let me = Arc::clone(self);
            self.rt.spawn_blocking(move || me.write_down_processes(&[member_id]));
        }
        // An error of the harness's own, with work under way: whoever decides on the task is
        // told, once for the round, and the task is left as it is. (A question that waits
        // for the person is not an error: it waits, and nobody else is told.) Not at the
        // first report: a harness that tries again by itself a moment later has got over
        // it, and a note of an error ahead of the worker's result would send whoever reads
        // it after something that is over. It is told when the error still stands.
        if let Some(error_seq) = errored {
            self.rt.spawn(Arc::clone(self).told_of_an_error_that_stands(key, pane_id.to_owned(), line, error_seq));
        }
        self.wake.notify_one();
        self.announce(member_id);
        completed
    }

    /// Writes down the new conversation a terminal of `member_id` was started on, for a host that
    /// comes after this one.
    pub(super) fn write_down_conversation(&self, member_id: i64, new: NewConversation) {
        let NewConversation { of_task, harness, name, model, effort, acked } = new;
        let ledger = self.board.ledger();
        let now = self.board.now();
        warn_err(
            "conversation_set",
            ledger.atomic(|| -> Result<(), cf_ledger::LedgerError> {
                // A session begun anew in its terminal (`/clear`), heard and written down while this
                // one waited for its first idle, is the one it is in: the one it was started on does
                // not take its place.
                if matches!(
                    ledger.conversation_of(member_id, of_task)?,
                    Some((on, now_in)) if on == harness && now_in != name
                ) {
                    return Ok(());
                }
                ledger.conversation_set(member_id, of_task, &harness, &name, now)?;
                ledger.conversation_acked_set(member_id, of_task, acked)?;
                // For persisted `--blind` tasks (`B2` / T-1500), record that this exact
                // `(project, member, task, harness, name)` was created fresh by the host so
                // `lifecycle.rs` never takes up an unrelated or client-forged session name.
                if let Some(tid) = of_task {
                    if let Some(task) = ledger.task(tid)?.filter(|t| t.blind == Some(true)) {
                        ledger.blind_session_mark(task.project_id, member_id, tid, &harness, &name)?;
                    }
                }
                ledger.conversation_launched(member_id, of_task, model.as_deref(), effort.as_deref(), now)
            }),
        );
    }

    /// What to look for a session by, read-only on disk, for a live terminal whose harness names
    /// its own session (heard from the agent) in a way the host can find it
    /// ([`BoardRuntime::discover_session`]): whose conversation, its harness, when the terminal
    /// was launched, and the model and effort it was started on.
    #[allow(clippy::type_complexity, reason = "what one discovery is started with")]
    pub(super) fn to_discover(
        &self,
        live: &LivePane,
    ) -> Option<(Option<i64>, String, EpochMs, (Option<String>, Option<String>))> {
        let (of_task, harness) = live.named_by_the_agent.as_ref()?;
        self.scans_sessions(harness).then(|| {
            (
                *of_task,
                harness.clone(),
                live.launched_at_ms,
                (live.started_on.1.model.clone(), live.started_on.1.effort.clone()),
            )
        })
    }

    /// Tells of a harness's own error once it has stood for a moment: the same terminal
    /// still reports it. The board's rule says whether there is work under way, and whether
    /// the round was told of already. Once the check is done and the task was not moved away,
    /// the turn the error ended is closed and the pane may take a new message (harnesses such
    /// as Devin stay in `error` at their prompt until the next message is sent).
    pub(super) async fn told_of_an_error_that_stands(
        self: Arc<Self>,
        key: PaneKey,
        pane_id: String,
        said: Option<String>,
        error_seq: u64,
    ) {
        tokio::time::sleep(ERROR_STANDS).await;
        // When the turn the error ended began, where one did in this terminal.
        let Some(began) = self
            .slots()
            .get(&key)
            .and_then(|slot| slot.live.as_ref())
            .filter(|live| {
                live.pane_id == pane_id
                    && live.error_seq == error_seq
                    && live.telling.state() == Some(ProgramState::Error)
            })
            .map(|live| live.turn_began_ms)
        else {
            return;
        };
        let said = self
            .panes
            .get(&pane_id)
            .and_then(|pane| pane.snapshot().root_status)
            .filter(|root| root.state == ProgramState::Error)
            .and_then(|root| root.msg)
            .or(said);
        // Prefer a settled provider record to a transient error on the terminal.
        let me = Arc::clone(&self);
        let words = said.clone();
        let Some(failure) = tokio::task::spawn_blocking(move || me.settled_failure_of(key, began, words.as_deref()))
            .await
            .unwrap_or(None)
        else {
            // The record discarded this attempt or already answered it. Do not
            // turn it into an ordinary standing error.
            if let Some(slot) = self.slots().get_mut(&key) {
                if let Some(live) = slot.live.as_mut().filter(|l| l.pane_id == pane_id && l.error_seq == error_seq) {
                    live.error_check = false;
                    slot.dismissed = Some(Dismissed::of(live));
                }
            }
            let _ = tokio::task::spawn_blocking(move || self.finish_pending_exit(key, &pane_id)).await;
            return;
        };
        let me = Arc::clone(&self);
        let _ = tokio::task::spawn_blocking(move || me.error_stood(key, &pane_id, error_seq, said, failure)).await;
    }

    /// What follows a harness's error that stood in the terminal of `key` (still the pane
    /// `pane_id`, in the error spell `error_seq`): `said`, what its harness said of it, and what
    /// its record says the turn ended in ([`Self::settled_failure_of`]). A temporary rate
    /// limit stays on the terminal. Usage and credit block only the affected
    /// member. Repeated ordinary harness errors can rest that member.
    pub(super) fn error_stood(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        error_seq: u64,
        said: Option<String>,
        failure: Failure,
    ) {
        self.error_stood_at(key, pane_id, error_seq, said, failure, || self.uptime_ms());
    }

    pub(super) fn error_stood_at(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        error_seq: u64,
        said: Option<String>,
        (refusal, turn_error): Failure,
        uptime: impl FnOnce() -> UptimeMs,
    ) {
        let exited = {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else { return };
            let Some(live) = slot.live.as_mut().filter(|live| {
                live.pane_id == pane_id
                    && live.error_seq == error_seq
                    && live.telling.state() == Some(ProgramState::Error)
            }) else {
                return;
            };
            if slot.dismissed.as_ref().is_some_and(|d| d.matches(live)) {
                return;
            }
            if slot.pending_exit.as_deref() == Some(pane_id) && !settles_refusal(refusal.as_ref()) {
                if refusal.is_some() {
                    slot.dismissed = Some(Dismissed::of(live));
                }
                live.error_check = false;
                true
            } else {
                false
            }
        };
        if exited {
            self.finish_pending_exit(key, pane_id);
            return;
        }
        let now_ms = self.wall_now();
        let refused = refusal.as_ref().map(|refusal| self.refused(key, refusal, now_ms));
        let cooldown = refused.as_ref().and_then(Refused::cooldown);
        let rate = refusal.as_ref().is_some_and(|r| r.refused == cf_harness::record::Refused::Rate);
        // What its harness said of it (its terminal's status line), else what its record says the
        // turn ended in.
        let said = said.or_else(|| turn_error.filter(|_| refused.is_none()).map(|error| error.said));
        if let Some(observed) = refusal.as_ref() {
            if self.on_refusal(key, pane_id, observed, |live| {
                live.error_seq == error_seq && live.telling.state() == Some(ProgramState::Error)
            }) {
                if let Some(live) = self
                    .slots()
                    .get_mut(&key)
                    .and_then(|slot| slot.live.as_mut())
                    .filter(|live| live.pane_id == pane_id && live.error_seq == error_seq)
                {
                    live.error_check = false;
                }
                self.finish_pending_exit(key, pane_id);
                return;
            }
        } else if self.fail_retry(key, pane_id, |live| {
            live.error_seq == error_seq && live.telling.state() == Some(ProgramState::Error)
        }) {
            return;
        }
        // An error in a task's terminal after its task was reported done is no error of work
        // under way: it does not count toward a rest.
        let counts = refused.is_none()
            && (key.task.is_none() || self.board.work_under_way(key.member, key.task).unwrap_or(false));
        let rested = if counts { self.rested_for_errors_in_a_row(key.member, now_ms) } else { None };
        if key.task.is_none() {
            // A provider's refusal blocks the seat; any other error failed this turn alone.
            let attention = match &refused {
                Some(refused) => Attention::Blocked(refused.as_cause()),
                None => Attention::TurnFailed(Cause::HarnessError { said: said.as_deref(), rested_note: None }),
            };
            let until = match cooldown {
                Some(rest) => rest.until_ms,
                None if rate => now_ms,
                None => now_ms.saturating_add_ms(DEFAULT_QUOTA_COOLDOWN_MS),
            };
            self.notify_coordinator_attention("tell_coordinator_attention_error", key, attention, until);
        }
        let trouble = match &refused {
            Some(refused) => Trouble::Refused(refused.as_cause()),
            None => {
                Trouble::HarnessError(Cause::HarnessError { said: said.as_deref(), rested_note: rested.as_deref() })
            }
        };
        if !rate {
            warn_err("tell_of_error_stood", self.board.tell_of(key.member, key.task, &trouble));
        }
        let turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let mut named_in_record = None;
        let mut ended_turn = false;
        let mut submitted_after = None;
        {
            let mut slots = self.slots();
            if let Some(live) = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| {
                live.pane_id == pane_id
                    && live.error_seq == error_seq
                    && live.telling.state() == Some(ProgramState::Error)
            }) {
                live.error_check = false;
                // Its work stays here. Recovery can come from the
                // person's Try again, or a fresh message for a retry of its own, does (`QM-11`).
                live.quota_recover_now = false;
                live.quota_recover_on_unread = false;
                let was_in_turn = live.telling.error_stood(cooldown.is_none());
                // A read before the prompt opened cannot acknowledge the line that just failed.
                let read = live.read_this_turn.is_some() || live.early_read.is_some();
                if was_in_turn && !read {
                    if refused.is_none() && rested.is_none() {
                        live.telling.retry_after_error(uptime().as_u64());
                    } else {
                        live.telling.suppress_error_retry();
                    }
                }
                ended_turn = was_in_turn || live.early_read.is_some() || live.submitted_after.is_some();
                if ended_turn {
                    submitted_after = live.finish_turn_reads();
                    named_in_record = live.named_by_its_record.clone().map(|(of_task, harness)| {
                        (of_task, harness, live.started_on.1.model.clone(), live.started_on.1.effort.clone())
                    });
                }
            }
        }
        if ended_turn {
            warn_err("turn_ended_on_error", self.finish_reported_turn(key, submitted_after));
        }
        if let Some((of_task, harness, model, effort)) = named_in_record {
            self.name_from_its_record_soon(key, of_task, harness, (model, effort), NamedIn::Record);
        } else if ended_turn && key.task.is_none() {
            self.copy_standing_soon(key.member);
        }
        let desktop_rev = ended_turn.then(|| self.desktop.fence_member(key.member, key.task, "turn ended on error"));
        drop(turn);
        if let Some(rev) = desktop_rev {
            let _ = rev.wait_sync(Some(&self.rt));
        }
        self.finish_pending_exit(key, pane_id);
        self.announce(key.member);
        // Whoever was written to (and this member, if a new message waits) is told in turn.
        self.wake.notify_one();
    }

    /// One more harness error in a row of `member_id`'s that no provider's
    /// refusal: where it takes tasks and that makes [`CONSECUTIVE_ERROR_COOLDOWN_AFTER`], it
    /// rests for [`DEFAULT_QUOTA_COOLDOWN_MS`] alone (its errors are its own), and what to tell
    /// its task's owner of that is said. Its terminal is not started again when the rest ends:
    /// an error that is no refusal is not one time mends.
    fn rested_for_errors_in_a_row(&self, member_id: i64, now_ms: EpochMs) -> Option<String> {
        let member = self.board.ledger().member(member_id).ok().flatten().filter(|m| m.role.takes_tasks())?;
        if !self.error_streaks.record(member.id, CONSECUTIVE_ERROR_COOLDOWN_AFTER) {
            return None;
        }
        self.rest_member(
            member.id,
            Cooldown { until_ms: now_ms.saturating_add_ms(DEFAULT_QUOTA_COOLDOWN_MS), reason: REPEATED_ERRORS },
        );
        tracing::info!(member_id = member.id, "harness errors in a row: member rests");
        Some(format!(
            "@{} was placed in cooldown ({} min) after {CONSECUTIVE_ERROR_COOLDOWN_AFTER} consecutive harness errors.",
            member.name,
            DEFAULT_QUOTA_COOLDOWN_MS / 60_000
        ))
    }

    /// Read a completed turn once for both standing seats and managed work.
    /// A refusal takes precedence over ordinary turn-end reminders. The
    /// observation still has to belong to this pane and this turn.
    pub(super) async fn turn_ended_unless_refused(self: Arc<Self>, end: TurnEnd) {
        let (key, began, prev_reply) = (end.key, end.began, end.prev_reply);
        // Its harness writes the refusal into its record as the turn ends.
        tokio::time::sleep(REFUSAL_LOOK).await;
        let me = Arc::clone(&self);
        let mut refusal = tokio::task::spawn_blocking(move || me.refusal_of(key, began)).await.ok().flatten();
        // A refusal stands as long as an error must: a harness that tries again by itself a
        // moment later (Pi retries) has got over it, and its turn goes on. Read again then.
        if refusal.is_some() {
            tokio::time::sleep(ERROR_STANDS.saturating_sub(REFUSAL_LOOK)).await;
            if !self.slots().get(&key).and_then(|s| s.live.as_ref()).is_some_and(|l| end.current(l) && l.refusal_check)
            {
                return;
            }
            let me = Arc::clone(&self);
            refusal = tokio::task::spawn_blocking(move || me.settled_refusal_of(key, began)).await.ok().flatten();
        }
        if let Some(refusal) = refusal {
            let _ = tokio::task::spawn_blocking(move || {
                self.turn_ended_as_known(end, Some(refusal), None, prev_reply);
            })
            .await;
            return;
        }
        self.turn_ended_from_record(end).await;
    }

    /// Both record readers land here. The turn orders the final check and engine
    /// call with Working. A real refusal instead enters its own guarded path.
    pub(super) fn turn_ended_as_known(
        self: &Arc<Self>,
        end: TurnEnd,
        refusal: Option<cf_harness::record::Refusal>,
        from_record: Option<&str>,
        cursor: Option<ReplyCursor>,
    ) {
        let (key, pane_id) = (end.key, end.pane_id.as_str());
        let turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else { return };
            let Some(live) = slot.live.as_mut().filter(|live| end.current(live) && !live.telling.in_turn()) else {
                return;
            };
            if (slot.pending_exit.as_deref() == Some(pane_id) && !settles_refusal(refusal.as_ref()))
                || slot.dismissed.as_ref().is_some_and(|d| d.matches(live))
            {
                if refusal.is_some() {
                    slot.dismissed = Some(Dismissed::of(live));
                }
                live.refusal_check = false;
                drop(slots);
                drop(turn);
                self.finish_pending_exit(key, pane_id);
                return;
            }
            if cursor.is_some() {
                live.last_seen_reply = cursor;
            }
            if end.refusal_first && refusal.is_none() {
                slot.attention_until_ms = None;
            }
        }
        // Never retire a warning or issue a turn-end reminder for a stale claim.
        if end.retrying
            && refusal.is_none()
            && (end.failed
                || !end.read_work
                || self.reporting_run(key, pane_id).is_none()
                || !self.retry_ended(key, pane_id, true))
        {
            drop(turn);
            self.fail_retry(key, pane_id, |live| end.current(live) && !live.telling.in_turn());
            return;
        }
        if refusal.is_none() && !end.failed {
            if key.task.is_none() {
                warn_err("standing_success", self.standing_success(key.member));
            }
            self.turn_ended_saying_what_is_known(key, pane_id, from_record, end.line.as_deref());
        }
        let desktop_rev = self.desktop.fence_member(key.member, key.task, "turn ended");
        drop(turn);
        let _ = desktop_rev.wait_sync(Some(&self.rt));
        if let Some(refusal) = refusal {
            let now_ms = self.wall_now();
            let refused = self.refused(key, &refusal, now_ms);
            if !self.on_refusal(key, pane_id, &refusal, |live| end.current(live) && !live.telling.in_turn()) {
                if key.task.is_none() {
                    self.notify_coordinator_attention(
                        "tell_coordinator_attention_refusal",
                        key,
                        Attention::Blocked(refused.as_cause()),
                        refused.cooldown().map_or(now_ms, |rest| rest.until_ms),
                    );
                } else if refusal.refused != cf_harness::record::Refused::Rate {
                    warn_err(
                        "tell_of_refused",
                        self.board.tell_of(key.member, key.task, &Trouble::Refused(refused.as_cause())),
                    );
                }
            }
        }
        if end.refusal_first {
            if let Some(live) =
                self.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| end.current(live))
            {
                live.refusal_check = false;
            }
        }
        self.finish_pending_exit(key, pane_id);
        self.wake.notify_one();
        self.announce(key.member);
    }

    /// The board's rule for a turn's end, with what the agent said: its last reply read from
    /// its harness's record, else the line of text its harness's report of the turn's end
    /// carried (a first line, said to be one), else nothing. A turn with neither is taken to
    /// hand its words over as the terminal's last turn that had any did: both turns of a round
    /// end in the same terminal, and what was said in the first is said as it came.
    fn turn_ended_saying_what_is_known(
        &self,
        key: PaneKey,
        pane_id: &str,
        from_record: Option<&str>,
        line: Option<&str>,
    ) {
        let with_its_report = {
            let mut slots = self.slots();
            let live = slots.get_mut(&key).and_then(|slot| slot.live.as_mut()).filter(|live| live.pane_id == pane_id);
            match (from_record, line, live) {
                (Some(_), _, Some(live)) => {
                    live.said_with_its_report = false;
                    false
                }
                (None, Some(_), Some(live)) => {
                    live.said_with_its_report = true;
                    true
                }
                (None, Some(_), None) => true,
                (None, None, Some(live)) => live.said_with_its_report,
                (Some(_), _, None) | (None, None, None) => false,
            }
        };
        let said = from_record.or(line);
        if with_its_report {
            warn_err(
                "turn_ended_saying_first_line",
                self.board.turn_ended_saying_its_first_line(key.member, key.task, said),
            );
        } else {
            warn_err("turn_ended_saying", self.board.turn_ended_saying(key.member, key.task, said));
        }
    }

    /// Reads the last `Who::Agent` reply written in the current turn from the harness's own
    /// transcript record (`ARCH-14`), returning `(reply, updated_cursor)`.
    pub(super) fn last_reply_from_record(
        &self,
        key: PaneKey,
        since_ms: Option<EpochMs>,
        prev: Option<ReplyCursor>,
    ) -> (Option<String>, Option<ReplyCursor>) {
        let ledger = self.board.ledger();
        let Some(member) = self.member_running(key) else {
            return (None, prev);
        };
        let Some(folders) = crate::history::Folders::of(&self.cfg.env) else {
            return (None, prev);
        };
        let Some(project) = ledger.project(member.project_id).ok().flatten() else {
            return (None, prev);
        };
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let launch_dir = self.launch_dir(&project, &member, key);
        let place = folders.place(&cwd, Some(&launch_dir));
        let (harness_id, name) = match ledger.conversation_of(member.id, key.task).ok().flatten() {
            Some((on, name)) => (on, name),
            None => {
                // Harnesses that name their conversation inside their export (e.g. Devin) may
                // write the export right as turn 1 ends before the async recorder commits it.
                let Some(h) = self.harnesses.get(member.harness.as_str()) else {
                    return (None, prev);
                };
                let Some(name) = crate::history::name_in_record(h.as_ref(), &place) else {
                    return (None, prev);
                };
                (member.harness.clone(), name)
            }
        };
        let Some(harness) = self.harnesses.get(harness_id.as_str()) else {
            return (None, prev);
        };
        let Ok((text, cut)) =
            external_sessions::member_record(ledger, member.id, harness.as_ref(), &place, &name, REFUSAL_MOST)
        else {
            return (None, prev);
        };
        let entries = harness.record_entries(&text);
        let agent_count =
            entries.iter().filter(|e| e.who == cf_harness::record::Who::Agent && !e.text.trim().is_empty()).count();
        // If a Person prompt appeared after the last Agent reply, this turn produced no reply.
        let last_speaker = entries.iter().rev().find(|e| {
            matches!(e.who, cf_harness::record::Who::Person | cf_harness::record::Who::Agent)
                && !e.text.trim().is_empty()
        });
        let Some(entry) = last_speaker.filter(|e| e.who == cf_harness::record::Who::Agent) else {
            return (None, prev);
        };
        let trimmed = entry.text.trim();
        let hash = fnv1a_64(trimmed.as_bytes());
        let cursor = Some((agent_count, entry.at_ms.map(EpochMs::from_raw), hash));
        if let Some((prev_count, _prev_at, _prev_hash)) = prev {
            if !cut && agent_count <= prev_count {
                return (None, cursor);
            }
        } else if let (Some(since), Some(at)) = (since_ms, entry.at_ms) {
            // For harnesses with whole-second timestamps (at % 1000 == 0), allow up to 999ms rounding.
            let slack = if at % 1000 == 0 { 999 } else { 0 };
            if EpochMs::from_raw(at).saturating_add_ms(slack) < since {
                return (None, cursor);
            }
        }
        (Some(trimmed.to_owned()), cursor)
    }

    /// Off-lock turn-end reply reader for non-refusal-checked turns and non-refused turns
    /// delegated from [`Self::turn_ended_unless_refused`] (`ARCH-14`), with at most one brief
    /// retry if the harness flushes slightly after reporting turn-end.
    async fn turn_ended_from_record(self: Arc<Self>, mut end: TurnEnd) {
        let (key, began, prev_reply) = (end.key, end.began, end.prev_reply);
        let me = Arc::clone(&self);
        let (mut said, mut cursor) =
            tokio::task::spawn_blocking(move || me.last_reply_from_record(key, began, prev_reply))
                .await
                .ok()
                .unwrap_or((None, prev_reply));
        if said.is_none() {
            let me = Arc::clone(&self);
            let counts =
                tokio::task::spawn_blocking(move || me.board.turn_end_counts(key.member, key.task).unwrap_or(false))
                    .await
                    .unwrap_or(false);
            if counts {
                tokio::time::sleep(RECORD_FLUSH_WAIT).await;
                let me = Arc::clone(&self);
                let (retry_said, retry_cursor) =
                    tokio::task::spawn_blocking(move || me.last_reply_from_record(key, began, prev_reply))
                        .await
                        .ok()
                        .unwrap_or((None, prev_reply));
                said = retry_said;
                cursor = retry_cursor;
            }
        }
        let _ = tokio::task::spawn_blocking(move || {
            // Some harnesses finish with Done even on a failed turn. Recheck
            // the flushed record before treating a retry's read as proof.
            let mut refused = None;
            if end.retrying {
                if let Some((refusal, error)) = self.settled_failure_of(key, began, None) {
                    refused = refusal;
                    end.failed |= error.is_some();
                }
            }
            self.turn_ended_as_known(end, refused, said.as_deref(), cursor);
        })
        .await;
    }

    /// The refusal its provider ended the last turn in the terminal of `key` with (quota or
    /// credit), as its harness's record says it: one written since `since_ms`, where that is
    /// known. None where it ended otherwise, or the record cannot be read.
    pub(super) fn refusal_of(&self, key: PaneKey, since_ms: Option<EpochMs>) -> Option<cf_harness::record::Refusal> {
        self.refusal_read(key, since_ms, false)
    }

    /// For a settled usage refusal only, a reset missing from the record
    /// is asked of the harness's own command, where its adapter knows one
    /// ([`cf_harness::Harness::quota_reset_probe`]); off the turn, within [`QUOTA_PROBE_BOUND`].
    /// An unknown reset stays unknown.
    pub(super) fn settled_refusal_of(
        &self,
        key: PaneKey,
        since_ms: Option<EpochMs>,
    ) -> Option<cf_harness::record::Refusal> {
        self.refusal_read(key, since_ms, true)
    }

    /// None if the current record supersedes the error status; otherwise
    /// as [`Self::settled_refusal_of`], with the error the turn ended in where it was no
    /// refusal ([`cf_harness::Harness::record_turn_error`]): what is said of a harness's error
    /// that stood where its harness says nothing of it. Both from one read of the record, and
    /// each only where it was written since `since_ms`, where that is known. Where the record
    /// says no refusal of this turn's, or there is none to read (agy refuses a first turn for
    /// its spent quota before it writes one), what its harness said of the error in its terminal
    /// (`said`, its status line) is read for one ([`Self::refusal_said`]).
    pub(super) fn settled_failure_of(
        &self,
        key: PaneKey,
        since_ms: Option<EpochMs>,
        said: Option<&str>,
    ) -> Option<Failure> {
        let record = self.terminal_record(key);
        let earliest = since_ms.map(|since| since.as_u64().saturating_sub(REFUSAL_CLOCK_SLACK_MS));
        if record.as_ref().is_some_and(|r| r.harness.supersedes_error(&r.text, said, earliest)) {
            return None;
        }
        let refusal = self
            .claude_failure(key, since_ms)
            .or_else(|| record.as_ref().and_then(|record| self.refusal_in(key, record, since_ms, true)))
            .or_else(|| self.refusal_said(key, record.as_ref(), said?));
        let error = match (&refusal, &record) {
            (None, Some(record)) => {
                record.harness.record_turn_error(&record.text).filter(|error| of_this_turn(since_ms, error.at_ms))
            }
            _ => None,
        };
        Some((refusal, error))
    }

    /// The refusal `said` tells, as `key`'s harness said its error in its terminal, written now
    /// ([`cf_harness::Harness::status_refusal`]): a spent quota's reset where its words say it, else
    /// as its harness's own command says it, where its adapter knows one, as
    /// [`Self::refusal_in`] asks it. The harness is the one `record` was read of, else the one
    /// `key`'s terminal runs. None where it is no refusal.
    fn refusal_said(
        &self,
        key: PaneKey,
        record: Option<&TerminalRecord>,
        said: &str,
    ) -> Option<cf_harness::record::Refusal> {
        let current;
        let (harness, text, member) = match record {
            Some(TerminalRecord { harness, text, member }) => (harness, Some(text.as_str()), member),
            None => {
                current = self.member_running(key)?;
                (self.harnesses.get(current.harness.as_str())?, None, &current)
            }
        };
        let mut refusal = harness.status_refusal(said, self.board.now())?;
        if refusal.refused == cf_harness::record::Refused::Usage {
            self.observe_quota(key, harness.as_ref(), text, member, &mut refusal);
        }
        Some(refusal)
    }

    fn refusal_read(
        &self,
        key: PaneKey,
        since_ms: Option<EpochMs>,
        ask_reset: bool,
    ) -> Option<cf_harness::record::Refusal> {
        self.claude_failure(key, since_ms)
            .or_else(|| self.refusal_in(key, &self.terminal_record(key)?, since_ms, ask_reset))
    }

    /// The refusal `record` says its last turn ended in, where it was written since `since_ms`;
    /// with `ask_reset`, a quota's reset that the record does not say is asked of its harness's
    /// own command, where its adapter knows one.
    fn refusal_in(
        &self,
        key: PaneKey,
        record: &TerminalRecord,
        since_ms: Option<EpochMs>,
        ask_reset: bool,
    ) -> Option<cf_harness::record::Refusal> {
        let TerminalRecord { harness, text, member } = record;
        let mut refusal = harness.record_refusal(text)?;
        // An earlier turn's is not this one's.
        if !of_this_turn(since_ms, refusal.at_ms) {
            return None;
        }
        if ask_reset && refusal.refused == cf_harness::record::Refused::Usage {
            self.observe_quota(key, harness.as_ref(), Some(text), member, &mut refusal);
        }
        Some(refusal)
    }

    /// When `member`'s spent quota resets, as `harness`'s own command says it, where its adapter
    /// knows one ([`cf_harness::Harness::quota_reset_probe`]), within [`QUOTA_PROBE_BOUND`]: for
    /// the model it ran on, as its record (`text`) says, else the one it was launched on.
    pub(super) fn observe_quota(
        &self,
        key: PaneKey,
        harness: &dyn Harness,
        text: Option<&str>,
        member: &Member,
        refusal: &mut cf_harness::record::Refusal,
    ) {
        let model = text
            .and_then(|text| harness.record_last_used(text))
            .map(|used| used.model)
            .or_else(|| self.runs_on(member).model);
        if harness.id() == "codex" {
            let limit = text.and_then(codex_limit_id);
            self.observe_codex_quota(key, model.as_deref(), limit.as_deref(), refusal);
        } else if harness.id() == "agy" {
            self.observe_agy_quota(key, model.as_deref(), refusal);
        } else if refusal.resets_at_ms.is_none() {
            let Some(probe) = harness.quota_reset_probe() else { return };
            refusal.resets_at_ms = crate::models::quota_reset(
                &self.cfg.env,
                harness.program(),
                probe,
                model.as_deref(),
                self.board.now(),
                QUOTA_PROBE_BOUND,
            );
        }
    }

    /// The record of the conversation `key`'s terminal is in, read once (the last
    /// [`REFUSAL_MOST`] of it). Where the board has not written that conversation down yet (its
    /// harness names it itself, and its first turn ended, in an error say, before the agent's
    /// first call to the board), it is found as the live terminal's harness names it
    /// ([`Self::conversation_named_now`]).
    fn terminal_record(&self, key: PaneKey) -> Option<TerminalRecord> {
        let ledger = self.board.ledger();
        let member = self.member_running(key)?;
        let folders = crate::history::Folders::of(&self.cfg.env)?;
        let project = ledger.project(member.project_id).ok().flatten()?;
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let launch_dir = self.launch_dir(&project, &member, key);
        let place = folders.place(&cwd, Some(&launch_dir));
        let (on, name) = match ledger.conversation_of(member.id, key.task).ok().flatten() {
            Some(named) => named,
            None => self.conversation_named_now(key, &place)?,
        };
        let harness = Arc::clone(self.harnesses.get(on.as_str())?);
        let (text, _) =
            external_sessions::member_record(ledger, member.id, harness.as_ref(), &place, &name, REFUSAL_MOST).ok()?;
        Some(TerminalRecord { harness, text, member })
    }

    /// The conversation `key`'s live terminal is in, where the board has not written it down
    /// yet, as its harness names it: in the record its launch tells it to keep (Devin's export,
    /// read-only, as [`Self::last_reply_from_record`] reads it), or among its sessions on disk
    /// ([`Self::discover_session`], which writes the one it finds down, as each turn's end
    /// would). None where the terminal is gone, its harness names it neither way, or whose
    /// session is whose cannot be told (another unnamed terminal of the harness's runs in the
    /// project): another's record is never read for it.
    fn conversation_named_now(
        &self,
        key: PaneKey,
        place: &cf_harness::record::RecordPlace<'_>,
    ) -> Option<(String, String)> {
        let (by_record, by_scan) = {
            let slots = self.slots();
            let live = slots.get(&key)?.live.as_ref()?;
            (live.named_by_its_record.as_ref().map(|(_, on)| on.clone()), self.to_discover(live))
        };
        if let Some(on) = by_record {
            let name = crate::history::name_in_record(self.harnesses.get(on.as_str())?.as_ref(), place)?;
            return Some((on, name));
        }
        let (of_task, on, launched_at_ms, runs) = by_scan?;
        self.discover_session(key, of_task, &on, launched_at_ms, &runs);
        self.board.ledger().conversation_of(key.member, of_task).ok().flatten()
    }

    /// Hand an exit back to normal lifecycle handling once its observation
    /// has settled. A replacement pane or a newer review is never consumed.
    fn finish_pending_exit(self: &Arc<Self>, key: PaneKey, pane_id: &str) {
        let pending = self.slots().get_mut(&key).is_some_and(|slot| {
            if !slot.live.as_ref().is_some_and(|l| l.pane_id == pane_id && !l.error_check && !l.refusal_check) {
                return false;
            }
            if slot.retry_attempt.is_none() {
                slot.reported_run = None;
            }
            slot.pending_exit.as_deref() == Some(pane_id)
        });
        if pending {
            self.pane_ended(key, pane_id);
            self.wake.notify_one();
        }
    }

    pub(super) fn pane_ended(self: &Arc<Self>, key: PaneKey, pane_id: &str) {
        let member_id = key.member;
        let replaced_ended: Option<String>;
        let revoked_grant: String;
        let turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        let imported = key.task.is_none() && !matches!(self.board.ledger().external_session_get(member_id), Ok(None));
        let mut restart_as_new = None;
        let suppressed;
        let unsaid;
        let kept;
        {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else {
                return;
            };
            let Some(current) = slot.live.as_ref().filter(|l| l.pane_id == pane_id) else { return };
            let failed_restart = slot
                .link_incident
                .is_some_and(|incident| incident.relaunched && (current.link.is_some() || !current.has_read));
            if (current.error_check || current.refusal_check)
                && !failed_restart
                && !self.closing.load(std::sync::atomic::Ordering::SeqCst)
            {
                if slot.pending_exit.as_deref() == Some(pane_id) {
                    return;
                }
                let token = current.grant.clone();
                let mut pin = slot.reported_run.take();
                slot.pending_exit = Some(pane_id.to_owned());
                drop(slots);
                // Recheck before revoking. A pass revoked elsewhere between
                // report and EOF must never acquire settlement authority.
                let ledger = self.board.ledger();
                let now = self.board.now();
                let revoked = ledger.atomic(|| -> Result<(), cf_ledger::LedgerError> {
                    if let Some(run) = pin.as_mut() {
                        if run.grant.token == token
                            && ledger.run_grant_lookup(&token).ok().flatten().as_ref() == Some(&run.grant)
                        {
                            run.grant.revoked_at_ms = Some(now);
                        } else {
                            pin = None;
                        }
                    }
                    ledger.run_grant_revoke_token(&token, now)
                });
                if revoked.is_ok() {
                    if let Some(slot) = self.slots().get_mut(&key) {
                        slot.reported_run = pin;
                    }
                }
                warn_err("revoke_grant_during_review", revoked);
                let desktop_rev = self.desktop.fence_member(key.member, key.task, "pane exited during review");
                // Its terminal has ended: shown now, not once what it ended on is looked at.
                drop(turn);
                let _ = desktop_rev.wait_sync(Some(&self.rt));
                self.announce_ended(member_id);
                return;
            }
            if slot.retry_attempt.is_some() && !self.is_closing() {
                drop(slots);
                drop(turn);
                self.fail_retry(key, pane_id, |_| true);
                return;
            }
            suppressed = !failed_restart && slot.dismissed.as_ref().is_some_and(|d| d.matches(current));
            slot.pending_exit = None;
            slot.reported_run = None;
            slot.dismissed = None;
            // A pane the board itself ended (its task was accepted) is no longer the member's.
            let Some(mut live) = slot.live.take_if(|live| live.pane_id == pane_id) else {
                return;
            };
            // Fence desktop control under `self.turn` before dropping live pane identity.
            let _ = self.desktop.fence_member(key.member, key.task, "pane exited");
            // Whether its harness came up on the conversation it was started on. One used there did,
            // whatever it reported: that conversation is still the one to come back to.
            let came_up = live.telling.idle_seen() || live.used();
            // A new one it was used on before anything had it written down is, now.
            kept = if came_up { live.take_to_keep() } else { None };
            // Ended before it got as far as idle: what its line said first of what was left
            // alone is said again, once, by the start that follows.
            unsaid = if live.telling.idle_seen() { Vec::new() } else { live.left_alone_newly };
            revoked_grant = live.grant;
            slot.rate_limited = false;
            if suppressed || self.closing.load(std::sync::atomic::Ordering::SeqCst) {
                // A dismissed observation has already been handled. As on
                // shutdown, revoke its grant without charging a startup failure.
                replaced_ended = slot.ended_pane.replace(live.pane_id);
            } else if let Some(incident) = slot
                .link_incident
                .as_mut()
                .filter(|incident| incident.relaunched && (live.link.is_some() || !live.has_read))
            {
                // Started again for its lost board link, and over before it read: the person's
                // from here. Nothing is counted against its member, its task stays where it is,
                // and its conversation is left as it was. A fresh read over a proven link would
                // have ended the incident: that its link was proven is no such read. (A run with
                // no board link has its read alone to go by.)
                let reached = live.link.as_ref().is_some_and(|link| link.conn.is_some());
                let over = if reached { lifecycle::RESTART_ENDED_UNREAD } else { lifecycle::RESTART_ENDED_EARLY };
                incident.restart_failed = Some(over);
                let why = if reached || live.telling.idle_seen() { over } else { ENDED_AS_IT_STARTED };
                slot.start_error = Some(why.to_owned());
                // Its last screen says why, where it got that far.
                slot.ended_unread = reached;
                slot.note = None;
                // What its line and its first read were to say is still to be said.
                slot.ended_before = live.ended_at_start;
                slot.cut_turn_before = live.cut_turn_at_start.or(slot.cut_turn_before.take());
                replaced_ended = slot.ended_pane.replace(live.pane_id);
            } else if imported && live.took_up.is_some() && !came_up {
                slot.start_error=Some("The harness exited before resuming the imported session. Check its availability and retry or switch explicitly.".into());
                slot.failed_starts = START_TRIES;
                slot.note = None;
                slot.ended_before = live.ended_at_start;
                slot.cut_turn_before = live.cut_turn_at_start.or(slot.cut_turn_before.take());
                replaced_ended = slot.ended_pane.replace(live.pane_id);
            } else if let (Some(old), false, false) =
                (live.took_up, came_up, slot.link_incident.is_some_and(|now| now.relaunched))
            {
                // A genuine exit before it came up means the harness could not resume. Retire
                // the name and retry once on a new conversation without charging a failure.
                // Not where the one start again for a lost board link is spent.
                // What was done about what the terminals before it left is still to be
                // said: the start that follows finds nothing more to do about it.
                slot.ended_before = live.ended_at_start.clone();
                if live.cut_turn_at_start.is_some() {
                    slot.cut_turn_before = live.cut_turn_at_start.clone();
                }
                let old_ended = slot.ended_pane.replace(live.pane_id);
                restart_as_new = Some((old, live.started_on.0, old_ended));
                replaced_ended = None;
            } else {
                // Whatever was said of the terminal that is gone is over.
                slot.note = None;
                // A pane is started for a member that has something to read. One that ended with
                // nothing read is counted, whether it came up or not.
                slot.failed_starts = if live.has_read { 0 } else { slot.failed_starts + 1 };
                if slot.failed_starts >= START_TRIES {
                    slot.ended_unread = came_up;
                    slot.start_error = Some(if slot.ended_unread {
                        format!("harness exited {START_TRIES} times in a row without reading its inbox")
                    } else {
                        format!("harness exited during startup {START_TRIES} times in a row")
                    });
                } else if !live.has_read && !came_up {
                    slot.start_error = Some(ENDED_AS_IT_STARTED.to_owned());
                    slot.ended_unread = false;
                }
                replaced_ended = slot.ended_pane.replace(live.pane_id);
            }
        }
        // Ledger mutations run strictly after `slots` is dropped (canonical `ledger -> slots()` order).
        if let Some(kept) = kept {
            self.write_down_conversation(member_id, kept);
        }
        self.left_alone_unsaid(member_id, &unsaid);
        if !self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            warn_err("turn_ended_on_pane_end", self.update_turn(key, |ledger| ledger.turn_ended(member_id)));
        }
        if let Some((old, harness, old_ended)) = restart_as_new {
            // Its conversation is retired and the fresh start it owes published with the board's
            // turn held from its end on: no act of the person's (a Close, an Archive, a Restore)
            // comes between that end and the start it owes. Only if no other pane has taken its
            // place.
            let retired = old.retire(self, key, &harness, Some(&revoked_grant));
            #[cfg(test)]
            retired_before_owed::pause();
            if matches!(retired, Ok(true)) {
                if let Some(slot) = self.slots().get_mut(&key).filter(|s| s.ended_pane.as_deref() == Some(pane_id)) {
                    slot.start_as_new = true;
                    slot.note = Some(NEW_CONVERSATION.to_owned());
                }
            }
            let desktop_rev = self.desktop.fence_member(key.member, key.task, "pane exited");
            drop(turn);
            let _ = desktop_rev.wait_sync(Some(&self.rt));
            warn_err("conversation_retire_restart", retired);
            warn_err(
                "revoke_grant_restart",
                self.board.ledger().run_grant_revoke_token(&revoked_grant, self.board.now()),
            );
            self.input_owner.forget(pane_id);
            self.drop_ended_pane(old_ended);
            self.wake.notify_one();
            self.announce(member_id);
            return;
        }
        let desktop_rev = self.desktop.fence_member(key.member, key.task, "pane exited");
        drop(turn);
        let _ = desktop_rev.wait_sync(Some(&self.rt));
        warn_err(
            "revoke_grant_on_pane_end",
            self.board.ledger().run_grant_revoke_token(&revoked_grant, self.board.now()),
        );
        tracing::info!(member_id, task_id = key.task, pane_id, "member terminal ended");
        self.input_owner.forget(pane_id);
        self.drop_ended_pane(replaced_ended);
        if suppressed {
            self.announce(member_id);
            return;
        }
        // It ended by itself (a terminal the person stopped, or one whose task was accepted,
        // was no longer the member's above). In the middle of its task with nothing to read,
        // nothing starts it again: whoever decides on the task is told, once.
        if !self.closing.load(std::sync::atomic::Ordering::SeqCst) {
            if let Ok(Some(member)) = self.board.ledger().member(member_id) {
                if let Ok(Some(_)) = self.board.under_way_with_nothing_to_read(&member, key.task) {
                    warn_err(
                        "tell_of_terminal_ended",
                        self.board.tell_of_with_hold(
                            member_id,
                            key.task,
                            &Trouble::TerminalEnded,
                            self.start_hold(member_id),
                        ),
                    );
                }
            }
        }
        // What that pane was told went with it: the next one's telling starts with nothing.
        self.announce(member_id);
    }

    /// For a harness that sends no status of its own on this system
    /// ([`cf_harness::Harness::status_in_record`]), what to follow its status by, taken right
    /// before its terminal is started so that what its record held before is never replayed: the
    /// conversation the terminal takes up, where the board knows it, and the length of its record
    /// now. None for every other harness.
    pub(super) fn record_status_seed(&self, member: &Member, key: PaneKey) -> Option<(Option<String>, u64)> {
        let harness = self.harnesses.get(member.harness.as_str())?;
        harness.status_in_record()?;
        if harness.names_a_conversation(&member.args) {
            return Some((None, 0));
        }
        let Some((on, name)) = self.board.ledger().conversation_of(member.id, key.task).ok().flatten() else {
            return Some((None, 0));
        };
        if on != member.harness {
            return Some((None, 0));
        }
        let length = self.record_path_of(key, harness.as_ref(), &name).and_then(|path| std::fs::metadata(path).ok());
        Some((Some(name), length.map_or(0, |meta| meta.len())))
    }

    /// The file of the record of conversation `name` of the terminal of `key`, where it is
    /// found now.
    fn record_path_of(&self, key: PaneKey, harness: &dyn Harness, name: &str) -> Option<PathBuf> {
        let ledger = self.board.ledger();
        let member = ledger.member(key.member).ok().flatten()?;
        let project = ledger.project(member.project_id).ok().flatten()?;
        let folders = crate::history::Folders::of(&self.cfg.env)?;
        let cwd = cf_base::paths::canonical(Path::new(&project.dir)).unwrap_or_else(|_| PathBuf::from(&project.dir));
        let launch_dir = self.launch_dir(&project, &member, key);
        crate::history::record_path(harness, &folders.place(&cwd, Some(&launch_dir)), name)
    }

    /// Follows the status of a terminal whose harness sends none of its own on this system in
    /// its record ([`cf_harness::Harness::status_in_record`]; Muse Code on Windows, whose builds
    /// `1.4.25` and earlier send no OSC 7501 over ConPTY), as if the harness had sent it.
    ///
    /// The conversation is the one it takes up, or the one the board hears of or finds
    /// ([`BoardRuntime::discover_session`]); its record is read from its end as the terminal
    /// started, read-only, with no file held open between looks (zero screen-scraping). Stops
    /// for good the moment the pane ends, is no longer the member's, or sends a status of its own.
    pub(super) async fn follow_status_in_record(
        self: Arc<Self>,
        key: PaneKey,
        pane: Arc<PaneHandle>,
        harness_id: String,
        seed: (Option<String>, u64),
        launched_at_ms: EpochMs,
        runs: (Option<String>, Option<String>),
    ) {
        const POLL_INTERVAL: Duration = Duration::from_millis(250);

        let Some(harness) = self.harnesses.get(harness_id.as_str()).map(Arc::clone) else {
            return;
        };
        let Some(status_of) = harness.status_in_record() else {
            return;
        };
        let pane_id = pane.pane_id().to_owned();
        let (mut session_id, start_offset) = seed;
        let mut record: Option<PathBuf> = None;
        let mut tailer = RecordTailer::new(start_offset);

        loop {
            tokio::time::sleep(POLL_INTERVAL).await;
            if pane.has_native_status() || !pane.snapshot().alive {
                return;
            }
            let still_live = self.slots().get(&key).and_then(|s| s.live.as_ref()).is_some_and(|l| l.pane_id == pane_id);
            if !still_live {
                return;
            }
            if session_id.is_none() {
                let (me, harness_id, runs) = (Arc::clone(&self), harness_id.clone(), runs.clone());
                session_id = tokio::task::spawn_blocking(move || {
                    let named = || {
                        me.board
                            .ledger()
                            .conversation_of(key.member, key.task)
                            .ok()
                            .flatten()
                            .and_then(|(on, id)| (on == harness_id).then_some(id))
                    };
                    named().or_else(|| {
                        if !me.discover_session(key, key.task, &harness_id, launched_at_ms, &runs) {
                            tracing::debug!(member_id = key.member, task_id = key.task, "session not discovered yet");
                        }
                        named()
                    })
                })
                .await
                .ok()
                .flatten();
            }
            if record.is_none() {
                if let Some(id) = session_id.clone() {
                    let (me, harness) = (Arc::clone(&self), Arc::clone(&harness));
                    record = tokio::task::spawn_blocking(move || me.record_path_of(key, harness.as_ref(), &id))
                        .await
                        .ok()
                        .flatten();
                }
            }
            let Some(path) = record.clone() else {
                continue;
            };
            let Ok((next_tailer, updates)) = tokio::task::spawn_blocking(move || {
                let mut t = tailer;
                let updates = t.poll(&path, status_of);
                (t, updates)
            })
            .await
            else {
                return;
            };
            tailer = next_tailer;
            for status in updates {
                let report = cf_proto::Osc7501Record {
                    state: status.state,
                    kind: status.kind,
                    app: Some(harness_id.clone()),
                    id: None,
                    progress: None,
                    msg: status.msg,
                    blocked_seq: None,
                };
                if !pane.inject_fallback_status(report) {
                    return;
                }
            }
        }
    }
}

/// Bounded incremental reader of complete newline-terminated lines of a harness's record, each
/// read for the status it says ([`cf_harness::StatusInRecord`]).
///
/// Opens and closes the file on each `poll` so no handle is held open between ticks on Windows,
/// holds partial trailing lines until `\n` arrives, skips lines exceeding [`MAX_LINE_BYTES`]
/// without losing alignment, and resets if the file shrinks.
#[derive(Debug, Default)]
pub(crate) struct RecordTailer {
    offset: u64,
    pending: Vec<u8>,
    discarding: bool,
}

impl RecordTailer {
    const MAX_LINE_BYTES: usize = 2 * 1024 * 1024;
    const MAX_READ_PER_POLL: usize = 8 * 1024 * 1024;

    pub(crate) fn new(start_offset: u64) -> Self {
        Self { offset: start_offset, pending: Vec::new(), discarding: false }
    }

    pub(crate) fn poll(&mut self, path: &Path, status_of: cf_harness::StatusInRecord) -> Vec<cf_harness::RecordStatus> {
        use std::io::{Read as _, Seek as _, SeekFrom};

        let Ok(mut file) = std::fs::File::open(path) else {
            return Vec::new();
        };
        let Ok(len) = file.metadata().map(|m| m.len()) else {
            return Vec::new();
        };
        if len < self.offset {
            self.offset = 0;
            self.pending.clear();
            self.discarding = false;
        }
        if len == self.offset || file.seek(SeekFrom::Start(self.offset)).is_err() {
            return Vec::new();
        }
        let mut updates = Vec::new();
        let mut chunk = [0u8; 16 * 1024];
        let mut read_total = 0usize;
        while read_total < Self::MAX_READ_PER_POLL {
            let want = chunk.len().min(Self::MAX_READ_PER_POLL - read_total);
            let Ok(n) = file.read(&mut chunk[..want]) else {
                break;
            };
            if n == 0 {
                break;
            }
            self.offset = self.offset.saturating_add(n as u64);
            read_total += n;
            self.feed_bytes(&chunk[..n], status_of, &mut updates);
        }
        updates
    }

    fn feed_bytes(
        &mut self,
        mut slice: &[u8],
        status_of: cf_harness::StatusInRecord,
        updates: &mut Vec<cf_harness::RecordStatus>,
    ) {
        while !slice.is_empty() {
            if let Some(nl) = slice.iter().position(|&b| b == b'\n') {
                let part = &slice[..nl];
                slice = &slice[nl + 1..];
                if self.discarding {
                    self.discarding = false;
                    continue;
                }
                if self.pending.len().saturating_add(part.len()) > Self::MAX_LINE_BYTES {
                    self.pending.clear();
                    continue;
                }
                self.pending.extend_from_slice(part);
                if let Ok(line) = std::str::from_utf8(&self.pending) {
                    if let Some(status) = status_of(line) {
                        updates.push(status);
                    }
                }
                self.pending.clear();
            } else {
                if !self.discarding {
                    if self.pending.len().saturating_add(slice.len()) > Self::MAX_LINE_BYTES {
                        self.pending.clear();
                        self.discarding = true;
                    } else {
                        self.pending.extend_from_slice(slice);
                    }
                }
                break;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod record_tailer_tests {
    use std::io::Write as _;

    use super::*;

    #[test]
    fn tails_partial_resumed_and_oversized_lines_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.jsonl");
        let idle = r#"{"payload_type":"session.startup_phases.observed","payload":{"kind":"startup_phases","record":{"phases":[{"phase":"input_ready"}]}}}"#;
        let start = r#"{"payload_type":"runtime.session","payload":{"kind":"run","event":{"kind":"started"}}}"#;
        let approval_req = r#"{"payload_type":"runtime.session","payload":{"kind":"approval","event":{"kind":"requested","presentation_phase":"human_pending","tool_name":"bash","approval_subject":{"raw_command":"touch x"}}}}"#;
        let approval_done = r#"{"payload_type":"runtime.session","payload":{"kind":"approval","event":{"kind":"decision_applied","decision":"approved"}}}"#;
        let q_req = r#"{"payload_type":"runtime.session","payload":{"kind":"run","event":{"kind":"user_input_prompt_requested","questions":[{"question":"Pick A or B"}]}}}"#;
        let q_done = r#"{"payload_type":"runtime.session","payload":{"kind":"run","event":{"kind":"user_input_prompt_settled","outcome":"answered"}}}"#;
        let done = r#"{"payload_type":"runtime.session","payload":{"kind":"run","event":{"kind":"terminal","terminal":"completed","reason":null}}}"#;
        let failed = r#"{"payload_type":"runtime.session","payload":{"kind":"run","event":{"kind":"terminal","terminal":"failed","reason":"quota hit"}}}"#;

        // Prior turn already on disk before resume must be skipped when seeded at EOF.
        let prior = format!("{idle}\n{start}\n{done}\n");
        std::fs::write(&path, &prior).unwrap();
        let mut tailer = RecordTailer::new(prior.len() as u64);
        let muse = cf_harness::muse::record::log_status as cf_harness::StatusInRecord;
        assert_eq!(tailer.poll(&path, muse), Vec::new());

        // Partial line written without trailing newline waits until completed.
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        let (head, tail) = idle.split_at(idle.len() / 2);
        f.write_all(head.as_bytes()).unwrap();
        f.flush().unwrap();
        assert_eq!(tailer.poll(&path, muse), Vec::new());

        f.write_all(format!("{tail}\r\n{start}\n").as_bytes()).unwrap();
        f.flush().unwrap();
        assert_eq!(
            tailer.poll(&path, muse),
            vec![
                cf_harness::RecordStatus::of(ProgramState::Idle, None),
                cf_harness::RecordStatus::of(ProgramState::Working, None),
            ]
        );

        // Oversized (> 2 MiB) line is dropped without breaking following approval/question/terminal lines.
        let huge =
            format!("{{\"payload_type\":\"noise\",\"blob\":\"{}\"}}\n", "x".repeat(RecordTailer::MAX_LINE_BYTES + 64));
        f.write_all(huge.as_bytes()).unwrap();
        f.write_all(
            format!("{approval_req}\n{approval_done}\n{q_req}\n{q_done}\n{done}\n{start}\n{failed}\n").as_bytes(),
        )
        .unwrap();
        f.flush().unwrap();
        assert_eq!(
            tailer.poll(&path, muse),
            vec![
                cf_harness::RecordStatus::blocked(cf_proto::BlockedKind::Permission, Some("bash: touch x".to_owned())),
                cf_harness::RecordStatus::of(ProgramState::Working, None),
                cf_harness::RecordStatus::blocked(cf_proto::BlockedKind::Question, Some("Pick A or B".to_owned())),
                cf_harness::RecordStatus::of(ProgramState::Working, None),
                cf_harness::RecordStatus::of(ProgramState::Done, None),
                cf_harness::RecordStatus::of(ProgramState::Working, None),
                cf_harness::RecordStatus::of(ProgramState::Error, Some("quota hit".to_owned())),
            ]
        );
        assert_eq!(tailer.poll(&path, muse), Vec::new());
    }
}

/// Pause one exit before idle on this thread, between the retirement of the conversation it took
/// up and the start on a new one it owes: the board's turn is held across the pause.
#[cfg(test)]
pub(super) mod retired_before_owed {
    use std::cell::Cell;

    type Pause = Box<dyn FnOnce()>;
    thread_local! {
        static PAUSE: Cell<Option<Pause>> = const { Cell::new(None) };
    }

    pub(super) fn pause() {
        if let Some(pause) = PAUSE.take() {
            pause();
        }
    }

    pub(in crate::board) fn pausing(pause: impl FnOnce() + 'static, end: impl FnOnce()) {
        PAUSE.set(Some(Box::new(pause)));
        end();
        assert!(PAUSE.take().is_none(), "the exit never retired its conversation");
    }
}
