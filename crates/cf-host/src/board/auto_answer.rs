//! Answers a prompt a member's harness asks in its own terminal, where its adapter knows the
//! one answer (`ARCH-13`): the host reads the end of the log the harness writes in its launch
//! folder ([`Harness::session_log`]), and the adapter says what is open there
//! ([`Harness::pending_auto_answer`]). Nothing here knows any harness.
//!
//! A prompt is answered once, after it has stood a moment ([`AutoAnswerTiming::debounce`]):
//! one answered meanwhile in the terminal is left alone, and nothing is typed over the person's
//! hand in the pane or the board's own line ([`cf_engine::Telling::may_auto_answer`]): it waits
//! for them. One still open a while after its answer ([`AutoAnswerTiming::verify`]) is not
//! answered again: the person is told, once. One the adapter knows of in a shape it does not is
//! not answered at all: once it has stood ([`AutoAnswerTiming::unrecognized_debounce`]), the
//! person is told why, once. While a prompt is in hand, the board's note of a member that waits
//! ([`BoardRuntime::blocked_notice_after`]) is held back, so that the person is told of it once.

use std::collections::HashSet;
use std::io::{Read as _, Seek as _, SeekFrom};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::SystemTime;

use cf_harness::{AutoAnswerPrompt, PromptSignal};

use super::*;

/// The most of the log's end read at each look: well past the longest line a harness's log is
/// known to write (about 254 KiB).
const AUTO_ANSWER_TAIL_BYTES: u64 = 2 * 1024 * 1024;

/// How often the log is looked at, how long a prompt stands before it is answered or told of,
/// and how long after its answer it may still be open.
#[derive(Debug, Clone, Copy)]
pub(super) struct AutoAnswerTiming {
    pub poll: Duration,
    /// How long a prompt the adapter answers stands before it is answered.
    pub debounce: Duration,
    /// How long a prompt deferred by held terminal input (an unsent draft, open screen, or active
    /// human typing) waits before alerting the person once instead of suppressing notices
    /// indefinitely (`T-1808`). Strictly larger than [`cf_engine::telling::PERSON_QUIET_MS`] (10s)
    /// so brief post-keystroke quiet windows still auto-answer cleanly.
    pub defer_limit: Duration,
    /// How long after its answer it may still be open.
    pub verify: Duration,
    /// How long a prompt in a shape the adapter does not know stands before the person is told:
    /// less than [`BLOCKED_NOTICE_STANDS`], more than its question takes to follow its call.
    pub unrecognized_debounce: Duration,
    /// Delay before firing a standing root `Blocked` notice re-armed when auto-answer suppression
    /// clears.
    pub blocked_stands: Duration,
}

impl Default for AutoAnswerTiming {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(1),
            debounce: Duration::from_secs(2),
            defer_limit: BLOCKED_NOTICE_STANDS,
            verify: Duration::from_secs(5),
            unrecognized_debounce: Duration::from_secs(10),
            blocked_stands: BLOCKED_NOTICE_STANDS,
        }
    }
}

/// Where the watcher is with the prompt its harness's log shows.
enum WatchState {
    /// No prompt open, or one already answered and gone from the log's say.
    Idle,
    /// A prompt it knows the answer to is open: answered once it has stood a moment and nothing
    /// is in the way. If held input defers the answer past `defer_limit`, the person is told once
    /// and nothing is typed over their draft. `epoch` pins the pane's [`PaneHandle::prompt_epoch`]
    /// so back-to-back `Done` -> `Working` transitions in one PTY read still retire this prompt.
    DebouncingPending { prompt: AutoAnswerPrompt, since: Instant, deferred_since: Option<Instant>, epoch: u64 },
    /// Answered: it should be gone by the time the check is due.
    Verifying { prompt: AutoAnswerPrompt, sent_at: Instant, epoch: u64 },
    /// A prompt in a shape the adapter does not know: the person is told once it has stood, in
    /// the words the log gives then.
    DebouncingUnrecognized { id: String, since: Instant, epoch: u64 },
    /// The person was told of this prompt; nothing more is done while it stays open.
    Alerted { id: String, epoch: u64 },
}

impl WatchState {
    /// When what it waits for is due.
    fn deadline(&self, timing: AutoAnswerTiming) -> Option<Instant> {
        match self {
            Self::DebouncingPending { since, deferred_since, .. } => Some(match deferred_since {
                Some(at) => *at + timing.defer_limit,
                None => *since + timing.debounce,
            }),
            Self::DebouncingUnrecognized { since, .. } => Some(*since + timing.unrecognized_debounce),
            Self::Verifying { sent_at, .. } => Some(*sent_at + timing.verify),
            Self::Idle | Self::Alerted { .. } => None,
        }
    }

    /// Whether a prompt is in hand: the board's note of a member that waits is held back.
    fn in_hand(&self) -> bool {
        !matches!(self, Self::Idle)
    }

    fn answered(&self) -> Option<&AutoAnswerPrompt> {
        match self {
            Self::Verifying { prompt, .. } => Some(prompt),
            _ => None,
        }
    }

    fn prompt_id(&self) -> Option<&str> {
        match self {
            Self::DebouncingPending { prompt, .. } | Self::Verifying { prompt, .. } => Some(&prompt.id),
            Self::DebouncingUnrecognized { id, .. } | Self::Alerted { id, .. } => Some(id),
            Self::Idle => None,
        }
    }

    fn epoch(&self) -> Option<u64> {
        match self {
            Self::DebouncingPending { epoch, .. }
            | Self::Verifying { epoch, .. }
            | Self::DebouncingUnrecognized { epoch, .. }
            | Self::Alerted { epoch, .. } => Some(*epoch),
            Self::Idle => None,
        }
    }
}

fn signal_id(signal: &PromptSignal) -> &str {
    match signal {
        PromptSignal::Pending(prompt) => &prompt.id,
        PromptSignal::Unrecognized { id, .. } => id,
    }
}

/// What came of typing an answer.
enum WriteOutcome {
    Sent,
    /// The person's hand, or the board's own line, is in the pane: tried again at the next look.
    Deferred,
    /// The harness returned to its idle/done/error prompt before the answer went in: retire the prompt.
    TurnEnded,
    /// The pane is gone from its terminal, or the host is ending, or it could not be written.
    Gone,
}

/// The note held back while a prompt is in hand is let go when the watcher ends, however it ends.
struct ClearOnDrop(Arc<AtomicBool>);

impl Drop for ClearOnDrop {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// The log's size and time, as last read.
type LogMeta = (u64, Option<SystemTime>);

/// What a look at the log found.
enum LogRead {
    /// It has not changed since it was last read: what it said then stands.
    Unchanged,
    /// It is not there, or could not be read: nothing is known, and nothing changes.
    Unread,
    /// What its end says is open now.
    Said(Option<PromptSignal>),
}

/// The whole lines of the log `file` (of size `size`) written from `start` on, at most its last
/// [`AUTO_ANSWER_TAIL_BYTES`]: a line the read begins inside of, and one with no newline after it
/// yet, are left out. Where the log is shorter than `start` (written anew), all of it.
fn whole_lines_since(file: &mut std::fs::File, size: u64, start: u64) -> std::io::Result<String> {
    let base = if size < start { 0 } else { start };
    let cut = size - base > AUTO_ANSWER_TAIL_BYTES;
    let seek_to = if cut { size - AUTO_ANSWER_TAIL_BYTES } else { base };
    file.seek(SeekFrom::Start(seek_to))?;
    let mut bytes = Vec::new();
    file.take(size - seek_to).read_to_end(&mut bytes)?;
    let front = if cut { bytes.iter().position(|&byte| byte == b'\n').map_or(bytes.len(), |at| at + 1) } else { 0 };
    let end = bytes.iter().rposition(|&byte| byte == b'\n').map_or(0, |at| at + 1).max(front);
    Ok(String::from_utf8_lossy(&bytes[front..end]).into_owned())
}

/// Reads what `harness` says is open in the log at `path`, from `start` on; not again where its
/// size and time are as `last` (unless `fresh`). Opened and closed at each look. Blocking.
fn read_log(
    harness: &dyn Harness,
    path: &Path,
    start: u64,
    last: Option<LogMeta>,
    fresh: bool,
) -> (Option<LogMeta>, LogRead) {
    let Ok(mut file) = std::fs::File::open(path) else {
        return (last, LogRead::Unread);
    };
    let Ok(meta) = file.metadata() else {
        return (last, LogRead::Unread);
    };
    let meta = (meta.len(), meta.modified().ok());
    if !fresh && last == Some(meta) {
        return (last, LogRead::Unchanged);
    }
    match whole_lines_since(&mut file, meta.0, start) {
        Ok(lines) if lines.is_empty() => (Some(meta), LogRead::Said(None)),
        Ok(lines) => (Some(meta), LogRead::Said(harness.pending_auto_answer(&lines))),
        Err(_) => (last, LogRead::Unread),
    }
}

/// Whether a taken root status shows the harness at its prompt, done, or stopped on an error.
fn is_at_prompt(root: Option<&cf_proto::Osc7501Record>) -> bool {
    root.is_some_and(|root| matches!(root.state, ProgramState::Idle | ProgramState::Done | ProgramState::Error))
}

impl BoardRuntime {
    /// Whether `pane_id` is the pane that runs in `key`'s terminal now.
    fn is_live_pane(&self, key: PaneKey, pane_id: &str) -> bool {
        self.slots().get(&key).and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.pane_id == pane_id)
    }

    /// Whether the harness reports (after `LivePane::taken`) that it is at its prompt, done, or
    /// stopped on an error: it asks nothing then, and any prompt still sitting at the wire log's
    /// tail belongs to the ended turn.
    fn at_its_prompt(&self, key: PaneKey, pane_id: &str, pane: &PaneHandle) -> bool {
        let taken = self.taken(key, pane_id, pane.snapshot().root_status);
        is_at_prompt(taken.as_ref())
    }

    /// Whether the pane is alive and still the one in its terminal, and the host goes on: nothing
    /// is typed into, or told of, a pane that is not.
    fn auto_answer_pane_live(&self, key: PaneKey, pane_id: &str, pane: &PaneHandle) -> bool {
        !self.closing.load(Ordering::SeqCst) && pane.snapshot().alive && self.is_live_pane(key, pane_id)
    }

    /// Follows one terminal's harness's log (from `start_offset` on) for a prompt its adapter
    /// answers, for as long as the pane lives in its terminal (see the module's note).
    /// `suppress` is set while a prompt is in hand, and let go when this ends.
    #[allow(clippy::too_many_arguments, reason = "one terminal's watcher, with all it follows")]
    pub(super) async fn watch_auto_answer(
        self: Arc<Self>,
        key: PaneKey,
        pane: Arc<PaneHandle>,
        harness: Arc<dyn Harness>,
        log_path: PathBuf,
        start_offset: u64,
        suppress: Arc<AtomicBool>,
        timing: AutoAnswerTiming,
    ) {
        let _clear = ClearOnDrop(Arc::clone(&suppress));
        let pane_id = pane.pane_id().to_owned();
        let mut events = pane.subscribe_lifecycle();
        let mut state = WatchState::Idle;
        let mut handled: HashSet<String> = HashSet::new();
        let mut last_meta: Option<LogMeta> = None;
        let mut said: Option<PromptSignal> = None;
        loop {
            if !self.auto_answer_pane_live(key, &pane_id, &pane) {
                break;
            }
            // Harness ended a turn (`prompt_epoch` advanced, even across a back-to-back
            // `Done` -> `Working` batch in one PTY read) or currently sits at its prompt: retire
            // any in-hand prompt from the ended turn so it can neither type/notify late nor replay
            // from the wire tail next turn.
            let current_epoch = pane.prompt_epoch();
            let epoch_changed = state.epoch().is_some_and(|was| was != current_epoch);
            let at_prompt = self.at_its_prompt(key, &pane_id, &pane);
            if epoch_changed || at_prompt {
                if let Some(id) = state.prompt_id() {
                    handled.insert(id.to_owned());
                }
                if let Some(sig) = said.take() {
                    handled.insert(signal_id(&sig).to_owned());
                }
                state = WatchState::Idle;
                if suppress.swap(false, Ordering::AcqRel) {
                    self.rearm_blocked_notice_after(key, &pane_id, &pane, timing.blocked_stands);
                }
                if at_prompt {
                    match events.recv().await {
                        Ok(PaneLifecycleEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => break,
                        Ok(PaneLifecycleEvent::StatusChanged { .. }) | Err(broadcast::error::RecvError::Lagged(_)) => {
                            continue
                        }
                    }
                }
                continue;
            }
            let now = Instant::now();
            // A deadline that is due is acted on only on a read made now.
            let due = state.deadline(timing).is_some_and(|deadline| now >= deadline);
            let read_epoch = current_epoch;
            let (h, path) = (Arc::clone(&harness), log_path.clone());
            let Ok((meta, read)) =
                tokio::task::spawn_blocking(move || read_log(h.as_ref(), &path, start_offset, last_meta, due)).await
            else {
                break;
            };
            // Check epoch BEFORE updating `last_meta`/`said` so a brand-new prompt written for
            // the next turn concurrently with `read_log` is re-read cleanly instead of retired.
            if pane.prompt_epoch() != read_epoch {
                if let Some(id) = state.prompt_id() {
                    handled.insert(id.to_owned());
                }
                if let Some(sig) = said.take() {
                    handled.insert(signal_id(&sig).to_owned());
                }
                state = WatchState::Idle;
                if suppress.swap(false, Ordering::AcqRel) {
                    self.rearm_blocked_notice_after(key, &pane_id, &pane, timing.blocked_stands);
                }
                continue;
            }
            last_meta = meta;
            let fresh = match read {
                LogRead::Unread => None,
                LogRead::Unchanged => Some(said.clone()),
                LogRead::Said(signal) => {
                    said.clone_from(&signal);
                    Some(signal)
                }
            };
            if let Some(signal) = fresh {
                let Some(next) = self
                    .auto_answer_step(key, &pane_id, &pane, state, signal, &mut handled, timing, now, read_epoch)
                    .await
                else {
                    break;
                };
                state = next;
            }
            let in_hand = state.in_hand();
            if suppress.swap(in_hand, Ordering::AcqRel) && !in_hand {
                self.rearm_blocked_notice_after(key, &pane_id, &pane, timing.blocked_stands);
            }
            // Woken by the poll, by what is due, or by the pane: at once when it ends.
            let wait = match state.deadline(timing).map(|deadline| deadline.saturating_duration_since(Instant::now())) {
                Some(left) if !left.is_zero() => timing.poll.min(left),
                _ => timing.poll,
            };
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                event = events.recv() => match event {
                    Ok(PaneLifecycleEvent::Exited { .. }) | Err(broadcast::error::RecvError::Closed) => break,
                    Ok(PaneLifecycleEvent::StatusChanged { .. }) | Err(broadcast::error::RecvError::Lagged(_)) => {}
                },
            }
        }
    }

    /// Types `reply` into the pane, in line with the person's typing and the board's own
    /// (`ARCH-04`: the pane's input gate, then the terminals), where nothing is in the way and
    /// the pane's turn epoch has not advanced.
    async fn type_auto_answer(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        pane: &Arc<PaneHandle>,
        reply: &'static [u8],
        expected_epoch: u64,
    ) -> WriteOutcome {
        let (me, pid, to) = (Arc::clone(self), pane_id.to_owned(), Arc::clone(pane));
        tokio::task::spawn_blocking(move || {
            let gate = me.input_owner.gate(&pid);
            let _held = gate.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            {
                let slots = me.slots();
                let snap = to.snapshot();
                if me.closing.load(Ordering::SeqCst) || !snap.alive {
                    return WriteOutcome::Gone;
                }
                let Some(live) = slots.get(&key).and_then(|slot| slot.live.as_ref()).filter(|live| live.pane_id == pid)
                else {
                    return WriteOutcome::Gone;
                };
                let taken = snap.root_status.map(|root| live.taken(root));
                if to.prompt_epoch() != expected_epoch || is_at_prompt(taken.as_ref()) {
                    return WriteOutcome::TurnEnded;
                }
                if !live.telling.may_auto_answer(me.uptime_ms().as_u64()) {
                    return WriteOutcome::Deferred;
                }
            }
            match to.write_input(reply) {
                Ok(()) => WriteOutcome::Sent,
                Err(_) => WriteOutcome::Gone,
            }
        })
        .await
        .unwrap_or(WriteOutcome::Gone)
    }

    /// Tells the person of a prompt, unless the host is ending: `tell` is the board's call.
    async fn tell_of_prompt(
        self: &Arc<Self>,
        key: PaneKey,
        tell: impl FnOnce(&Board) -> Result<bool, BoardError> + Send + 'static,
    ) {
        let me = Arc::clone(self);
        let _ = tokio::task::spawn_blocking(move || {
            if me.closing.load(Ordering::SeqCst) {
                return;
            }
            if tell(&me.board).unwrap_or(false) {
                me.announce(key.member);
                me.wake.notify_one();
            }
        })
        .await;
    }

    /// One step of the watcher on what the log says now, `signal`. None where the watcher is to
    /// end: the pane is gone from its terminal, or cannot be typed into.
    #[allow(clippy::too_many_arguments, reason = "one step of the watcher, with all it holds")]
    async fn auto_answer_step(
        self: &Arc<Self>,
        key: PaneKey,
        pane_id: &str,
        pane: &Arc<PaneHandle>,
        state: WatchState,
        signal: Option<PromptSignal>,
        handled: &mut HashSet<String>,
        timing: AutoAnswerTiming,
        now: Instant,
        current_epoch: u64,
    ) -> Option<WatchState> {
        // A prompt answered earlier that the log no longer shows open was cleared by its answer.
        if let Some(prompt) = state.answered() {
            let same = match &signal {
                Some(PromptSignal::Pending(p)) => p.id == prompt.id,
                Some(PromptSignal::Unrecognized { id, .. }) => *id == prompt.id,
                None => false,
            };
            if !same {
                tracing::info!(
                    member_id = key.member,
                    task_id = key.task,
                    prompt_id = %prompt.id,
                    "auto-answered harness prompt cleared"
                );
            }
        }
        let next = match signal {
            None => WatchState::Idle,
            Some(PromptSignal::Pending(p)) if handled.contains(&p.id) => match state {
                WatchState::Verifying { prompt, sent_at, epoch } if prompt.id == p.id => {
                    if now.duration_since(sent_at) < timing.verify {
                        return Some(WatchState::Verifying { prompt, sent_at, epoch });
                    }
                    if !self.auto_answer_pane_live(key, pane_id, pane) {
                        return None;
                    }
                    if pane.prompt_epoch() != epoch || self.at_its_prompt(key, pane_id, pane) {
                        return Some(WatchState::Idle);
                    }
                    // Not typed again: what types the answer may have changed in the harness.
                    let summary = p.summary;
                    tracing::warn!(
                        member_id = key.member,
                        task_id = key.task,
                        prompt_id = %p.id,
                        "harness prompt still open after its auto-answer; not retried (its keys may have changed)"
                    );
                    self.tell_of_prompt(key, move |board| board.tell_auto_answer_stuck(key.member, key.task, &summary))
                        .await;
                    WatchState::Alerted { id: p.id, epoch }
                }
                WatchState::Alerted { id, epoch } if id == p.id => WatchState::Alerted { id, epoch },
                _ => WatchState::Idle,
            },
            Some(PromptSignal::Pending(p)) => match state {
                WatchState::DebouncingPending { prompt, since, deferred_since, epoch } if prompt.id == p.id => {
                    if now.duration_since(since) < timing.debounce {
                        return Some(WatchState::DebouncingPending { prompt: p, since, deferred_since, epoch });
                    }
                    if !self.auto_answer_pane_live(key, pane_id, pane) {
                        return None;
                    }
                    match self.type_auto_answer(key, pane_id, pane, p.reply, epoch).await {
                        WriteOutcome::Gone => return None,
                        WriteOutcome::TurnEnded => {
                            handled.insert(p.id);
                            return Some(WatchState::Idle);
                        }
                        WriteOutcome::Deferred => {
                            let first = deferred_since.unwrap_or(now);
                            if now.duration_since(first) < timing.defer_limit {
                                return Some(WatchState::DebouncingPending {
                                    prompt: p,
                                    since,
                                    deferred_since: Some(first),
                                    epoch,
                                });
                            }
                            if pane.prompt_epoch() != epoch || self.at_its_prompt(key, pane_id, pane) {
                                handled.insert(p.id);
                                return Some(WatchState::Idle);
                            }
                            handled.insert(p.id.clone());
                            let summary = p.summary;
                            tracing::warn!(
                                member_id = key.member,
                                task_id = key.task,
                                prompt_id = %p.id,
                                "harness prompt deferred by held terminal input; notifying person instead of auto-answering"
                            );
                            self.tell_of_prompt(key, move |board| {
                                board.tell_auto_answer_deferred(key.member, key.task, &summary)
                            })
                            .await;
                            return Some(WatchState::Alerted { id: p.id, epoch });
                        }
                        WriteOutcome::Sent => {}
                    }
                    handled.insert(p.id.clone());
                    tracing::info!(
                        member_id = key.member,
                        task_id = key.task,
                        prompt_id = %p.id,
                        "auto-answered harness prompt"
                    );
                    WatchState::Verifying { prompt: p, sent_at: Instant::now(), epoch }
                }
                _ => {
                    WatchState::DebouncingPending { prompt: p, since: now, deferred_since: None, epoch: current_epoch }
                }
            },
            Some(PromptSignal::Unrecognized { id, .. }) if handled.contains(&id) => match state {
                WatchState::Alerted { id: current, epoch } if current == id => WatchState::Alerted { id, epoch },
                _ => WatchState::Idle,
            },
            Some(PromptSignal::Unrecognized { id, summary, reason }) => match state {
                WatchState::DebouncingUnrecognized { id: current, since, epoch } if current == id => {
                    if now.duration_since(since) < timing.unrecognized_debounce {
                        return Some(WatchState::DebouncingUnrecognized { id, since, epoch });
                    }
                    if !self.auto_answer_pane_live(key, pane_id, pane) {
                        return None;
                    }
                    if pane.prompt_epoch() != epoch || self.at_its_prompt(key, pane_id, pane) {
                        handled.insert(id);
                        return Some(WatchState::Idle);
                    }
                    handled.insert(id.clone());
                    tracing::warn!(
                        member_id = key.member,
                        task_id = key.task,
                        prompt_id = %id,
                        "harness prompt not recognized; not answered"
                    );
                    self.tell_of_prompt(key, move |board| {
                        board.tell_auto_answer_unrecognized(key.member, key.task, &summary, &reason)
                    })
                    .await;
                    WatchState::Alerted { id, epoch }
                }
                _ => WatchState::DebouncingUnrecognized { id, since: now, epoch: current_epoch },
            },
        };
        Some(next)
    }
}
