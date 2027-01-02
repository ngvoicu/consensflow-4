use super::*;

/// Pre-checked conversation record status resolved outside `self.turn` (rules T1–T5).
#[derive(Debug, Clone, Default)]
pub(super) enum ConvCheck {
    /// Not pre-checked (falls back to [`can_take_up`] only if no candidate check was done).
    #[default]
    Unchecked,
    /// Pre-checked off-turn for `(conversation_name, exists_on_disk)`.
    Checked(String, bool),
    Imported(Box<external_sessions::ImportCheck>),
    /// Skip resume and start a fresh conversation (`start_as_new` after an unresumable exit).
    ForceNew,
    /// The exact candidate rechecked for this lost run. No fallback or retirement.
    Recover(Option<(String, Option<i64>)>),
}

/// Whether the harness uses MCP, and whether that connection is checked.
/// A Switch can commit while paused, before there is a launch to ask.
fn board_channels(harness: &dyn Harness) -> (bool, bool) {
    let mcp = harness.meta().capabilities.supports_mcp;
    (mcp, mcp && harness.board_link())
}

/// Whether `harness` still has what it takes its conversation `name` up from. Grok Build keeps that
/// apart from the transcript the board reads: with the transcript alone, its `--resume` opens a picker
/// on a new session (2.0.31).
fn can_take_up(harness: &dyn Harness, place: &cf_harness::record::RecordPlace<'_>, name: &str) -> bool {
    if !crate::history::record_exists(harness, place, name) {
        return false;
    }
    match harness.record_at(place, name) {
        // Where it is not known whether it is there, it is not taken for gone.
        Ok(cf_harness::record::RecordAt::Under { dir, .. }) if harness.id() == "grok" => {
            dir.with_file_name("sessions").join(name).try_exists().unwrap_or(true)
        }
        _ => true,
    }
}

/// Why `member` is not started on its imported session by a launch that is not briefed: the person
/// may speak first there, to an agent told nothing of its role, its rules or its team, and nothing
/// is asked of it on the board's own account. `warning` is the harness's own, where it has one
/// ([`cf_harness::Harness::launch_warning`]); otherwise that text is past what the hook of its start
/// may give ([`cf_harness::session_role::ANSWER_MOST`]).
fn unbriefed_import(member: &Member, harness: &str, warning: Option<&str>) -> String {
    let name = &member.name;
    let why = match warning {
        // Worded for a terminal that runs without the board's hooks. None runs here: its reason is
        // given without what such a terminal misses, and with the Start that is to follow.
        Some(warning) => {
            let reason = warning.split_once(" reads its board inbox. ").map_or(warning, |(_, reason)| reason);
            reason.replace("restart this terminal", &format!("Start @{name} again"))
        }
        None => format!(
            "They may take 16 KB at most. Shorten the rules for everyone or for its role, then Start @{name} again."
        ),
    };
    format!(
        "Cannot resume imported session: {harness} cannot give @{name} its role, rules and team from the first turn. \
         {why}"
    )
}

pub(super) enum LinkRestart {
    /// The project was closed or the conversation was unsafe to resume.
    /// Even a later stop confirmation cannot authorize a start after Resume.
    Held,
    /// The run being stopped, and its identity at detachment. An unreadable
    /// identity is different from a run with no previous conversation.
    Taken { run_gen: i64, prior: Option<PreviousConversation> },
}

#[derive(PartialEq, Eq)]
pub(super) struct PreviousConversation {
    harness: String,
    candidate: Option<(String, Option<i64>)>,
    began_at_ms: Option<u64>,
}

pub(super) enum StartRequest {
    MemberStart,
    ProjectResume,
}

/// Why a terminal is not started while the end of the one before it is awaited.
pub(super) const STILL_ENDING: &str = "its previous terminal is still being stopped; try again in a moment";
const END_NOT_CONFIRMED: &str = "its previous terminal could not be confirmed stopped; stop the whole member again and start only after the board confirms all terminals have stopped";
/// Why a terminal ended for its lost board link is the person's to start
/// ([`LinkIncident::restart_failed`]).
const RESTART_NOT_STARTED: &str = "the terminal could not be started again";
const CONVERSATION_CHANGED: &str = "the previous conversation changed or could not be verified";
const RECORD_MISSING: &str = "the previous conversation's record is missing";
const CONVERSATION_OVERRIDE: &str = "the member's arguments select a conversation";
const CLOSED_WITH_INCIDENT: &str = "inspect this terminal's board connection before starting the member";
pub(super) const RESTART_ENDED_EARLY: &str = "the restarted terminal ended before it reached the board";
pub(super) const RESTART_ENDED_UNREAD: &str =
    "the restarted terminal reached the board, then ended without reading its inbox";

/// Said on the member while the end of a terminal the board ended for a protected stop is not
/// confirmed: nothing the stop was for is done meanwhile.
pub(super) const STOP_NOT_CONFIRMED: &str = "its terminal did not confirm its stop";

/// What a protected stop does with the board's receipt of the turn its terminal was in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReadAtStop {
    /// A settled refusal, a move: that turn's own receipt is finished.
    Finish,
    /// A change at rest ends no turn: the receipt of the run's own early read, neither begun
    /// nor done (also once a later pointer went in unanswered), is kept for the next start to
    /// recover once. Any other is finished.
    KeepUnfinished,
    /// A person Switch: keep any active turn marker untouched until `member_switch` commits
    /// atomically (`turn_cut` or `turn_ended`), so an unconfirmed stop never erases it.
    KeepMarker,
}

/// Captured outgoing terminal state for an in-flight or unconfirmed person Switch (`SW-01`).
#[derive(Debug, Clone)]
pub(super) struct PersonSwitch {
    pub(super) request: cf_ledger::Switch,
    /// Protected run detached via `detach_protected_as`, when a live registered pane was detached.
    pub(super) run: Option<cf_ledger::StopRun>,
    /// Whether the seat had a live terminal when the switch began (`--fresh` immediate restart rule).
    pub(super) had_terminal: bool,
    /// Captured cut-turn & fresh-unused metadata: `(cut, cut_began_ms, read_in_cut_turn, unused_fresh)`.
    pub(super) live_cut: Option<(bool, Option<EpochMs>, Option<i64>, bool)>,
    /// `true` while the waiter is actively awaiting off-turn teardown.
    pub(super) waiting: bool,
}

/// How an off-turn person Switch retires its outgoing execution (`SW-01`).
pub(super) enum SwitchStop {
    /// Detached via `detach_protected_as`: await `end_protected_run` and settle `stop_guard_end`.
    Protected(cf_ledger::StopRun),
    /// Detached via `detach_pane` (e.g. an already-exited leader or synthetic test pane).
    DetachedPane(Option<String>),
    /// No live pane (`slot.live.is_none()`): reap any lingering child processes off-turn.
    LeftoversOnly,
}

/// Work detached under `self.turn` for an immediate or at-rest person Switch (`SW-01`).
pub(super) struct TakenPersonSwitch {
    pub(super) member_id: i64,
    pub(super) key: PaneKey,
    pub(super) request: cf_ledger::Switch,
    pub(super) stop: SwitchStop,
    pub(super) pre_conv: ConvCheck,
    /// Outgoing conversation to copy synchronously off-turn before `member_switch` (`SW-03`).
    pub(super) sync_copy: Option<Arc<said::Pending>>,
}

impl TakenPersonSwitch {
    fn protected_run(&self) -> Option<cf_ledger::StopRun> {
        match &self.stop {
            SwitchStop::Protected(run) => Some(run.clone()),
            SwitchStop::DetachedPane(_) | SwitchStop::LeftoversOnly => None,
        }
    }
}

/// Result of attempting to take a person Switch under `self.turn`.
pub(super) enum TakePersonSwitch {
    Taken(Box<TakenPersonSwitch>),
    Contended,
}

/// Outcome of off-turn teardown, synchronous transcript copy, and specs lookup for a person Switch.
pub(super) struct PersonSwitchOutcome {
    pub(super) gone: bool,
    pub(super) synced_copy: bool,
    pub(super) active_specs: Option<String>,
}

/// Off-turn preparation already completed before `switch_member_prepared` commits under `self.turn`.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct SwitchPrep<'a> {
    pub(super) already_ended: bool,
    pub(super) synced_copy: bool,
    pub(super) active_specs: Option<&'a str>,
}

/// `EndUnconfirmed` protected runs collected by `MemberStop` or `ProjectClose` to be re-probed
/// off-turn via [`BoardRuntime::end_protected_run`] and settled back under `self.turn` (`BLKR-1`,
/// `BCC-01`).
pub(super) struct UnconfirmedRecheck {
    pub(super) project_id: i64,
    pub(super) member_id: Option<i64>,
    pub(super) runs: Vec<(PaneKey, cf_ledger::StopRun)>,
}

/// A Chief's or a Counsel's change within its harness that ended its terminal (QM-05): the one run
/// it ended, pinned as it was taken. Only that run's own proven end lets the change start the
/// seat again, once, on `conversation` ([`BoardRuntime::change_at_rest`]).
#[derive(Debug, Clone)]
pub(super) struct ChangeStop {
    pub(super) run: cf_ledger::StopRun,
    /// The conversation it goes on with, as it was when its terminal was taken.
    conversation: Option<(String, String)>,
    /// The waiter that ended it has not looked at that end yet.
    pub(super) waiting: bool,
}

/// What came of ending a terminal, and what the member's earlier ones had left running.
pub(super) struct Ended {
    /// Whether all of it is seen to be gone.
    pub(super) all: bool,
    /// The terminals seen to be gone, each with everything it started.
    pub(super) panes: Vec<String>,
}

struct AwaitedEnd {
    key: PaneKey,
    run_gen: i64,
    tree: Option<Arc<GuardedTree>>,
}

impl StopState {
    fn start_refusal(&self) -> &'static str {
        match self {
            Self::Ending => STILL_ENDING,
            Self::EndUnconfirmed => END_NOT_CONFIRMED,
        }
    }
}

/// Include retired tasks. An unconfirmed stop needs action even if another is
/// still in progress. For equal priority, report the oldest task first.
fn member_stop_guard(slots: &HashMap<PaneKey, TerminalSlot>, member: i64) -> Option<(PaneKey, &StopState)> {
    slots
        .iter()
        .filter(|(key, _)| key.member == member)
        .filter_map(|(&key, slot)| Some((key, &slot.stop_guard.as_ref()?.state)))
        .min_by_key(|(key, state)| (matches!(state, StopState::Ending), key.task))
}

impl TerminalSlot {
    /// Why nothing at all is started in this terminal now, the person's Start included: the
    /// end of the one before it is not confirmed.
    pub(super) fn start_blocked(&self) -> Option<&'static str> {
        self.stop_guard.as_ref().map(|guard| guard.state.start_refusal())
    }

    /// Whether the terminal before it is being ended for a Switch.
    pub(super) fn switching(&self) -> bool {
        self.person_switch.as_ref().is_some_and(|switch| switch.waiting)
    }

    /// Whether nothing else is being done with this terminal that the board, ending it to start
    /// it again by itself, would cross.
    pub(super) fn free_to_recover(&self) -> bool {
        self.start_blocked().is_none()
            && !self.ends_unconfirmed
            && !self.switching()
            && self.retry_attempt.is_none()
            && !self.start_as_new
            && !self.change_at_rest
            && self.failed_starts < START_TRIES
            && self.link_incident.is_none_or(|incident| incident.restart_failed.is_none())
    }

    fn hold_closed_link(&mut self) {
        self.link_start_owed = false;
        self.link_restart = Some(LinkRestart::Held);
        self.start_error.get_or_insert_with(|| CLOSED_WITH_INCIDENT.to_owned());
    }

    fn restart_run(&self) -> Option<i64> {
        match self.link_restart {
            Some(LinkRestart::Taken { run_gen, .. }) => Some(run_gen),
            _ => None,
        }
    }

    fn decide_restart(&mut self) -> Option<LinkRestart> {
        if std::mem::take(&mut self.link_start_owed) {
            return self.link_restart.take();
        }
        None
    }

    /// All that is left of it is the end it awaits.
    fn only_awaits_its_end(&self) -> bool {
        self.stop_guard.is_some() && self.live.is_none() && self.ended_pane.is_none() && self.link_incident.is_none()
    }
}

/// A start of `key`'s terminal is making and writing `dir`, its launch folder: its slot says so
/// ([`TerminalSlot::launching_dir`]) from [`Launching::new`] on, so that no cleanup deletes the
/// folder meanwhile ([`BoardRuntime::remove_launch_dir_if_unused`]). Dropped where the start
/// fails, it takes that back, where its slot still holds this start's folder; once
/// [`Launching::started`], the slot holds it until the pane is put in its slot, which takes it
/// back in the same lock ([`BoardRuntime::start_pane_with`]).
struct Launching<'a> {
    runtime: &'a BoardRuntime,
    key: PaneKey,
    /// `None` once started.
    dir: Option<PathBuf>,
}

impl<'a> Launching<'a> {
    fn new(runtime: &'a BoardRuntime, key: PaneKey, dir: &Path) -> Self {
        let mut slots = runtime.slots();
        let slot = slots.entry(key).or_default();
        slot.launching_dir = Some(dir.to_path_buf());
        // A session heard for an earlier start is not this one's.
        slot.session_before = None;
        drop(slots);
        Self { runtime, key, dir: Some(dir.to_path_buf()) }
    }

    /// The start went through: what its slot holds stays until its pane is put in the slot.
    fn started(mut self) {
        self.dir = None;
    }
}

impl Drop for Launching<'_> {
    fn drop(&mut self) {
        let Some(dir) = self.dir.take() else {
            return;
        };
        if let Some(slot) = self.runtime.slots().get_mut(&self.key) {
            if slot.launching_dir.as_deref() == Some(dir.as_path()) {
                slot.launching_dir = None;
                // No pane of this start's to tell it to.
                slot.session_before = None;
            }
        }
    }
}

/// Records `launched_capabilities` BEFORE `panes.spawn` so even the very first `BrowserRun` /
/// `BrowserDiagnose` call from a newly spawned terminal observes its exact launched effective
/// integration, rolling back automatically via `clear_launched_capabilities` if spawning or
/// finalization fails.
struct RecordedCapabilities<'a> {
    runtime: &'a BoardRuntime,
    key: Option<PaneKey>,
}

impl<'a> RecordedCapabilities<'a> {
    fn record(runtime: &'a BoardRuntime, key: PaneKey, launched: LaunchedCapabilities) -> Self {
        runtime.record_launched_capabilities(key, launched);
        Self { runtime, key: Some(key) }
    }

    fn commit(mut self) {
        self.key = None;
    }
}

impl Drop for RecordedCapabilities<'_> {
    fn drop(&mut self) {
        if let Some(key) = self.key.take() {
            self.runtime.clear_launched_capabilities(key);
        }
    }
}

impl BoardRuntime {
    /// One member marker cannot represent two concurrent reads. Upgraded
    /// workers may still have more than one open task.
    pub(super) fn sibling_owns_turn(&self, key: PaneKey) -> Result<bool, cf_ledger::LedgerError> {
        let Some(task) = key.task else { return Ok(false) };
        let ledger = self.board.ledger();
        let Some((_, Some(id), _)) = ledger.turn_under_way(key.member)? else { return Ok(false) };
        let Some(other) = ledger.message(id)?.and_then(|msg| msg.task_id).filter(|id| *id != task) else {
            return Ok(false);
        };
        Ok(ledger.open_tasks_of(key.member)?.iter().any(|t| t.id == other))
    }

    /// A late start or end must not erase a sibling's marker. A conflicting
    /// read must roll back so its message stays unread.
    pub(super) fn update_turn(
        &self,
        key: PaneKey,
        change: impl FnOnce(&Ledger) -> Result<(), cf_ledger::LedgerError>,
    ) -> Result<bool, cf_ledger::LedgerError> {
        let ledger = self.board.ledger();
        if key.task.is_none() {
            return change(ledger).map(|()| true);
        }
        ledger.atomic(|| {
            if self.sibling_owns_turn(key)? {
                return Ok(false);
            }
            change(ledger)?;
            Ok(true)
        })
    }

    /// The terminal that runs in `slot` is about to be ended, and nothing is started there until
    /// its own end is confirmed ([`Self::stop_guard_end`]), whoever asks. Called with the
    /// board's turn held, before the pane is detached. `run_gen` is the generation of the run's
    /// grant: [`LivePane::run_gen`], or the grant's own row for a run with no board link.
    pub(super) fn stop_guard_begin(slot: &mut TerminalSlot, pane_id: &str, run_gen: i64) {
        debug_assert!(slot.stop_guard.is_none(), "nothing runs where an end is awaited");
        slot.stop_guard = Some(StopGuard { pane_id: pane_id.to_owned(), run_gen, state: StopState::Ending });
    }

    /// Only a live, authorized report can carry a refusal across EOF.
    pub(super) fn reporting_run(&self, key: PaneKey, pane_id: &str) -> Option<ReportedRun> {
        self.run_for_stop(key, pane_id).filter(|run| run.pane.snapshot().alive)
    }

    /// The original registered tree and its still-current grant. Even a process
    /// that exited at startup must be accounted for before a later retry.
    pub(super) fn run_for_stop(&self, key: PaneKey, pane_id: &str) -> Option<ReportedRun> {
        let pane = self.panes.get(pane_id)?;
        let (token, generation) = self
            .slots()
            .get(&key)?
            .live
            .as_ref()
            .filter(|l| l.pane_id == pane_id)
            .map(|l| (l.grant.clone(), l.run_gen()))?;
        let grant = self.board.ledger().run_grant_lookup(&token).ok()??;
        (grant.member_id == key.member
            && grant.task_id == key.task
            && grant.revoked_at_ms.is_none()
            && generation.is_none_or(|n| n == grant.run_gen))
        .then_some(ReportedRun { grant, pane })
    }

    /// Under the pane's input gate and the turn. Pin the original tree and
    /// publish the caller's protection, fact and revocation as one change.
    /// No waiting or slot lock inside the transaction. A rollback leaves the
    /// original live run and its grant intact.
    pub(super) fn detach_protected<T>(
        &self,
        key: PaneKey,
        pane_id: &str,
        prepare: impl FnOnce(&cf_ledger::StopRun) -> Result<T, BoardError>,
    ) -> Result<(cf_ledger::StopRun, T), BoardError> {
        self.detach_protected_as(key, pane_id, ReadAtStop::Finish, prepare)
    }

    fn detach_protected_as<T>(
        &self,
        key: PaneKey,
        pane_id: &str,
        read_at_stop: ReadAtStop,
        prepare: impl FnOnce(&cf_ledger::StopRun) -> Result<T, BoardError>,
    ) -> Result<(cf_ledger::StopRun, T), BoardError> {
        use cf_ledger::LedgerError::StaleHandoff;
        let ledger = self.board.ledger();
        if self.start_blocked(key).is_some() {
            return Err(StaleHandoff.into());
        }
        let (pinned, exited, submitted_after, early_read) = {
            let slots = self.slots();
            let slot = slots.get(&key).ok_or(StaleHandoff)?;
            let live = slot.live.as_ref().filter(|l| l.pane_id == pane_id).ok_or(StaleHandoff)?;
            let pinned = slot.reported_run.clone();
            if pinned.as_ref().is_some_and(|r| {
                r.pane.pane_id() != pane_id
                    || r.grant.token != live.grant
                    || live.run_gen().is_some_and(|n| n != r.grant.run_gen)
            }) {
                return Err(StaleHandoff.into());
            }
            let early_read = live.early_read.map(|early| (early.began, early.message_id));
            (pinned, slot.pending_exit.as_deref() == Some(pane_id), live.submitted_after, early_read)
        };
        // A pending exit can use only the pass this watcher revoked. Never
        // reconstruct a run from a dead pane, a replacement or a program scan.
        let ReportedRun { grant, pane } = match pinned {
            Some(pin) if pin.grant.revoked_at_ms.is_some() == exited => pin,
            None if !exited => self.reporting_run(key, pane_id).ok_or(StaleHandoff)?,
            _ => return Err(StaleHandoff.into()),
        };
        let run = cf_ledger::StopRun {
            member_id: key.member,
            task_id: key.task,
            pane_id: pane_id.to_owned(),
            run_gen: grant.run_gen,
            host_open: ledger.host_open(),
        };
        {
            let mut slots = self.slots();
            let slot = slots.get_mut(&key).ok_or(StaleHandoff)?;
            Self::stop_guard_begin(slot, pane_id, grant.run_gen);
            slot.guarded_tree = Some(Arc::new(GuardedTree::new(pane)));
            slot.protected_run = Some(run.clone());
        }
        let prepared = ledger.atomic(|| -> Result<T, BoardError> {
            if ledger.run_grant_lookup(&grant.token)?.as_ref() != Some(&grant) {
                return Err(StaleHandoff.into());
            }
            let operation = prepare(&run)?;
            if ledger.stop_protection(&run)?.is_none() {
                return Err(StaleHandoff.into());
            }
            ledger.run_grant_revoke_for(key.member, key.task, self.board.now())?;
            // A change at rest ends no turn. The receipt of this run's own early
            // read, neither begun nor done, stays exactly as written: the next
            // start recovers it once, as a host's cut (`REL-04`). That is so too
            // after a later pointer went in unanswered (`submitted_after`).
            let own = early_read.map(|(began, id)| (Some(began), id)).or_else(|| submitted_after.map(|id| (None, id)));
            let unfinished = match (read_at_stop, own) {
                (ReadAtStop::KeepUnfinished, Some((began, id))) => matches!(
                    ledger.turn_under_way(key.member)?,
                    Some((at, Some(read), by)) if read == id
                        && by == text::CutBy::Host.code()
                        && began.is_none_or(|began| at == began.as_u64())
                ),
                _ => false,
            };
            // Otherwise this turn reached a settled refusal. Finish only its own
            // receipt, without treating the protected stop as a person's interruption.
            if !unfinished && !matches!(read_at_stop, ReadAtStop::KeepMarker) {
                self.finish_reported_turn(key, submitted_after)?;
            }
            Ok(operation)
        });
        let operation = {
            let mut slots = self.slots();
            let slot = slots.get_mut(&key).ok_or(StaleHandoff)?;
            match prepared {
                Ok(operation) => {
                    // Fence desktop control under `self.turn` BEFORE dropping run identity;
                    // `end_protected_run` confirms driver teardown off-turn (`BCU-09`).
                    let _ = self.desktop.fence_run(key.member, grant.run_gen, "run detached");
                    let _ = self.desktop.fence_member(key.member, key.task, "run detached");
                    slot.live = None;
                    slot.pending_exit = None;
                    slot.reported_run = None;
                    slot.op_spent = false;
                    operation
                }
                Err(err) => {
                    slot.protected_run = None;
                    slot.guarded_tree = None;
                    slot.stop_guard = None;
                    return Err(err);
                }
            }
        };
        self.clear_launched_capabilities(key);
        let _ = self.browser.stop_member_sessions(key.member, key.task);
        Ok((run, operation))
    }

    /// On orderly close join any in-flight tree wait outside the turn. Close
    /// never turns a failed wait into proof or commits a staged operation.
    pub(super) fn finish_protected_stops(&self) {
        let stops: Vec<_> = self
            .slots()
            .iter()
            .filter_map(|(&key, slot)| Some((key, slot.protected_run.clone()?, slot.guarded_tree.clone()?)))
            .collect();
        for (key, run, tree) in stops {
            let gone = if tree.is_proven() {
                true
            } else {
                let result = *tree.result.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                result.unwrap_or_else(|| self.finish_tree(&tree, true))
            };
            let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            self.stop_guard_end(key, &run.pane_id, run.run_gen, gone);
        }
    }

    /// Keep the pinned handle until its own published whole-tree result has
    /// been recorded. Never acquire SQLite while holding the slot map.
    fn persist_proof(&self, key: PaneKey, pane_id: &str, run_gen: i64) -> bool {
        let (run, tree) = {
            let slots = self.slots();
            let Some(slot) = slots.get(&key) else { return false };
            let Some(run) = &slot.protected_run else { return true };
            if run.pane_id != pane_id
                || run.run_gen != run_gen
                || run.member_id != key.member
                || run.task_id != key.task
            {
                return false;
            }
            (run.clone(), slot.guarded_tree.clone())
        };
        if !tree.is_some_and(|tree| tree.pane.pane_id() == pane_id && tree.is_proven()) {
            return false;
        }
        let ledger = self.board.ledger();
        matches!(ledger.record_stop_proof(&run, self.board.now()), Ok(true))
            || matches!(ledger.stop_protection(&run), Ok(Some(p)) if p.proven_at_ms.is_some())
    }

    /// What came of ending the run `(pane_id, run_gen)` of `key`'s. Only its own end, confirmed,
    /// lets that terminal be started again, and what was kept for it until then (the record of its
    /// program, its input's gate) goes with it. One not confirmed keeps it held, and one of any
    /// other run changes nothing. Where the board had ended it for its lost board link, and that
    /// incident is still open, the next pass decides on its one start ([`Self::start_for_at`]).
    ///
    /// It only ever lifts a hold that was set under the board's turn, so a caller that does not
    /// hold the turn is safe too.
    pub(super) fn stop_guard_end(&self, key: PaneKey, pane_id: &str, run_gen: i64, confirmed: bool) {
        let confirmed = confirmed && self.persist_proof(key, pane_id, run_gen);
        let released = {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(&key) else { return };
            let Some(guard) =
                slot.stop_guard.as_mut().filter(|guard| guard.pane_id == pane_id && guard.run_gen == run_gen)
            else {
                return;
            };
            if confirmed {
                slot.stop_guard = None;
                slot.protected_run = None;
                slot.link_start_owed = slot.link_stop_since.take().is_some()
                    && slot.link_incident.is_some_and(|now| now.relaunched)
                    && slot.restart_run().is_some();
                slot.guarded_tree.take()
            } else {
                guard.state = StopState::EndUnconfirmed;
                None
            }
        };
        drop(released);
        // Recorded: its proof, or its end not confirmed. A held task's assignment that joined this
        // stop hears it now, off the slots (`QM-05`).
        self.held_stop_told(key, pane_id, run_gen, confirmed);
        if confirmed {
            self.forget_program(pane_id);
        }
        tracing::info!(member_id = key.member, task_id = key.task, pane_id, confirmed, "terminal's end looked at");
        self.wake.notify_one();
        self.announce(key.member);
    }

    /// A terminal is seen to be gone, with everything it started: whichever of the member's
    /// terminals was waiting for that end waits no more.
    pub(super) fn seen_ended(&self, pane_id: &str) {
        let Some(end) = self.awaited_end(pane_id) else { return };
        if end.tree.is_some_and(|tree| tree.is_proven()) {
            self.stop_guard_end(end.key, pane_id, end.run_gen, true);
        }
    }

    /// Where the end of `pane_id` is awaited, and the generation of its run.
    fn awaited_end(&self, pane_id: &str) -> Option<AwaitedEnd> {
        self.slots().iter().find_map(|(key, slot)| {
            let guard = slot.stop_guard.as_ref().filter(|guard| guard.pane_id == pane_id)?;
            Some(AwaitedEnd { key: *key, run_gen: guard.run_gen, tree: slot.guarded_tree.clone() })
        })
    }

    /// Why nothing is started in `key`'s terminal now: [`TerminalSlot::start_blocked`]. Every
    /// start looks at it before anything of the start's is done.
    pub(super) fn start_blocked(&self, key: PaneKey) -> Option<&'static str> {
        let guard = self.slots().get(&key).and_then(TerminalSlot::start_blocked);
        guard.or_else(|| {
            self.board.ledger().stop_unproven(key.member, key.task).unwrap_or(true).then_some(END_NOT_CONFIRMED)
        })
    }

    /// What may hold `key`'s terminal back as things stand. The ledger is read first, then the
    /// slot: never with `slots()` held.
    pub(super) fn start_facts(&self, member: &Member, key: PaneKey) -> Result<StartFacts, BoardError> {
        let ledger = self.board.ledger();
        let member_ending = match self.board.availability(member)? {
            // A stop on another task bars new assignments, but must not strand this member's
            // already assigned work.
            cf_proto::Availability::Stopping { task: Some(ending), to: None } => {
                key.task.is_none_or(|task| cf_proto::board::task_label(task) == ending)
            }
            cf_proto::Availability::Stopping { .. } => true,
            _ => false,
        };
        let (project_paused, woken) = {
            let paused = self.paused();
            (paused.projects.contains(&member.project_id), paused.awake.contains(&member.id))
        };
        let mut facts = StartFacts {
            closing: self.is_closing(),
            stopped: member.stopped || member.left,
            archived: ledger.project(member.project_id)?.is_none_or(|project| project.archived),
            project_paused,
            woken,
            ending: self.start_blocked(key).map(str::to_owned),
            blocked: ledger.member_block(member.id)?.is_some(),
            switch_waits: ledger.switch_of(member.id)?.is_some(),
            handoff: match key.task {
                Some(task) => ledger.pending_handoff_get(task)?.is_some(),
                None => false,
            },
            member_ending,
            rests_until: self.board.active_cooldown(member.id)?.map(|rest| rest.until_ms),
            of_a_task: key.task.is_some(),
            ..StartFacts::default()
        };
        if let Some(slot) = self.slots().get(&key) {
            facts.switching = member.standing() && slot.switching();
            facts.unconfirmed = slot.ends_unconfirmed;
            facts.starts_spent = slot.failed_starts >= START_TRIES;
            facts.running = slot.live.is_some();
        }
        Ok(facts)
    }

    /// Whether nothing holds `key`'s terminal back from `asker`. What cannot be read does.
    pub(super) fn may_start(&self, member: &Member, key: PaneKey, asker: For) -> bool {
        self.start_facts(member, key).is_ok_and(|facts| facts.bar(asker).is_none())
    }

    /// Ordinary delivery never starts a blocked member or crosses a pending transfer.
    pub(super) fn task_awaits_recovery(&self, key: PaneKey) -> bool {
        let ledger = self.board.ledger();
        let Ok(block) = ledger.member_block(key.member) else { return true };
        if key.task.is_some_and(|task| !matches!(ledger.pending_handoff_get(task), Ok(None))) {
            return true;
        }
        let slots = self.slots();
        let slot = slots.get(&key);
        if slot.is_some_and(|slot| slot.ends_unconfirmed) {
            return true;
        }
        // Only a terminal launched by this exact outstanding claim may receive its inbox.
        block.is_some_and(|block| {
            !slot.is_some_and(|slot| {
                slot.live.is_some() && slot.retry_attempt.is_some() && slot.retry_attempt == block.attempt
            })
        })
    }

    /// Why the person's Start of a member is refused as it is now: it is of all its terminals,
    /// one of a task it holds no more included. Refused before anything of the Start's is done.
    pub(super) fn member_start_blocked(&self, member: &Member) -> Option<String> {
        let held = member_stop_guard(&self.slots(), member.id).map(|(key, state)| (key, state.start_refusal()));
        let (key, why) = held.or_else(|| {
            self.keys_of(member).into_iter().find_map(|key| self.start_blocked(key).map(|why| (key, why)))
        })?;
        Some(match key.task {
            Some(task) => format!("{} on {}: {why}", member.name, cf_proto::board::task_label(task)),
            None => format!("{}: {why}", member.name),
        })
    }

    /// Advice in board notices follows the same guard as the person's Start.
    pub(super) fn start_hold(&self, member: i64) -> Option<text::StartHold> {
        let slots = self.slots();
        let (_, state) = member_stop_guard(&slots, member)?;
        Some(match state {
            StopState::Ending => text::StartHold::Ending,
            StopState::EndUnconfirmed => text::StartHold::EndUnconfirmed,
        })
    }

    /// Whether the board's own record lets it end and start `key`'s terminal again by itself for
    /// a lost board link. Never with `slots()` held.
    pub(super) fn may_recover(&self, member: &Member, key: PaneKey) -> bool {
        self.has_use_for_its_link(member, key) && self.may_start(member, key, For::LostLink)
    }

    /// Whether `key`'s terminal has a use for its board link that starting it again would serve:
    /// there is something to read there, and no turn of that terminal's is noted as under way (a
    /// sibling's is, and is left alone). Anything that cannot be told says no.
    pub(super) fn has_use_for_its_link(&self, member: &Member, key: PaneKey) -> bool {
        self.has_place_for(member, key)
            && self.next_unread(key).is_some()
            && (matches!(self.board.ledger().turn_under_way(member.id), Ok(None))
                || matches!(self.sibling_owns_turn(key), Ok(true)))
    }

    /// The person's start of one terminal of a member's (Start, or a project resumed): what was
    /// said of what did not reach it is said anew; a terminal not running is started, and a
    /// worker in the middle of that terminal's task with nothing to read there is written one
    /// line, so that it reads its task with it (a terminal is told only of what is unread).
    /// Says why it did not come up, when it did not: of a task's terminal, with the task. While
    /// the end of the one before it is awaited, nothing is changed.
    pub(super) fn start_by_the_person(
        self: &Arc<Self>,
        member: &Member,
        key: PaneKey,
        pre_conv: ConvCheck,
        request: StartRequest,
    ) -> Result<Option<String>, BoardError> {
        let failure = |why: String| match key.task {
            Some(task) => format!("{}'s terminal: {why}", cf_proto::board::task_label(task)),
            None => why,
        };
        if let Some(bar) = self.start_facts(member, key)?.bar(For::Resume) {
            return Ok(Some(failure(match bar {
                StartBar::Ending(why) => why,
                StartBar::Switching => STILL_ENDING.to_owned(),
                StartBar::Blocked => "member is blocked. Use Try again for the held work".to_owned(),
                StartBar::Unconfirmed if key.task.is_none() => STOP_NOT_CONFIRMED.to_owned(),
                StartBar::SwitchWaits => "waiting for its pending switch".to_owned(),
                // Its task is being moved, or what ran for it may run still.
                _ => "task awaits recovery".to_owned(),
            })));
        }
        let (has_pane, unread_start, command_running) = {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            if let Some(why) = slot.start_blocked() {
                return Ok(Some(failure(why.to_owned())));
            }
            // Only an explicit member Start closes a link incident. Project Resume
            // leaves a running pane alone and cannot retry a held restart or nudge its task.
            match request {
                StartRequest::MemberStart => {
                    slot.link_incident = None;
                    slot.parked_incident = None;
                    slot.link_start_owed = false;
                    slot.link_restart = None;
                }
                StartRequest::ProjectResume if slot.link_incident.is_some() => {
                    return Ok(slot.live.is_none().then(|| failure(CLOSED_WITH_INCIDENT.into())));
                }
                StartRequest::ProjectResume => {}
            }
            slot.told_unread = false;
            // What was said of a terminal that is gone is over, unless the start that comes is
            // the one on a new conversation it was said for.
            if slot.live.is_none() && !slot.start_as_new {
                slot.note = None;
            }
            (
                slot.live.is_some(),
                slot.live.as_ref().is_some_and(|live| !live.has_read),
                slot.live.as_ref().is_some_and(LivePane::command_running),
            )
        };
        // Only an accepted explicit `MemberStart` clears a standing command-door reminder
        // (`CID-08`, #4). `ProjectResume` and refused starts never clear it, and we keep the
        // durable row while a command is still running on the live pane so a host crash mid-command
        // cannot lose the record.
        if matches!(request, StartRequest::MemberStart) && !command_running {
            self.board.ledger().reminder_clear(member.id, key.task)?;
            if let Some(live) = self.slots().get_mut(&key).and_then(|slot| slot.live.as_mut()) {
                live.telling.reminder_unresolved(false);
            }
        }
        // A terminal that is up, with nothing read in it yet of what waits there, is a start
        // still under way, one the board made by itself: the person's Start makes that round
        // theirs, and what comes of it is said, as of a start they began. Nothing is written to
        // it: something waits there already.
        let under_way = unread_start && matches!(request, StartRequest::MemberStart) && self.next_unread(key).is_some();
        if !has_pane || under_way {
            self.board.started_again(member.id, key.task)?;
        }
        if !has_pane {
            self.start_pane_with(member, key, None, pre_conv);
        }
        let failed = self
            .slots()
            .get(&key)
            .filter(|slot| slot.live.is_none())
            .map(|slot| slot.start_error.clone().unwrap_or_else(|| "terminal failed to start".to_owned()));
        Ok(failed.map(failure))
    }

    /// A member Stop (or removal) ends every terminal and its incident.
    pub(super) fn end_panes_of(&self, member_id: i64) -> (bool, bool) {
        self.end_member_panes(member_id, false)
    }

    /// Project Close cancels pending starts but keeps open incidents.
    pub(super) fn close_panes_of(&self, member_id: i64) -> (bool, bool) {
        self.end_member_panes(member_id, true)
    }

    /// Whether a terminal was running, and whether every run ended.
    fn end_member_panes(&self, member_id: i64, closing_project: bool) -> (bool, bool) {
        let mut keys: Vec<PaneKey> = self.slots().keys().filter(|key| key.member == member_id).copied().collect();
        let had_pane = keys.iter().any(|key| self.slots().get(key).is_some_and(|slot| slot.live.is_some()));
        // Its own last, pane or no pane: what its earlier terminals left is ended there too.
        keys.retain(|key| *key != PaneKey::own(member_id));
        keys.push(PaneKey::own(member_id));
        let mut gone = self.stop_access_check(member_id);
        for key in keys {
            let live = self.slots().get_mut(&key).and_then(|slot| slot.live.take());
            let key_gone = self.end_removed_pane(key, live);
            gone &= key_gone;
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.op_spent = true;
                if key_gone {
                    slot.ends_unconfirmed = false;
                }
                if closing_project && slot.link_incident.is_some() {
                    slot.hold_closed_link();
                    continue;
                }
                slot.link_start_owed = false;
                slot.link_restart = None;
                slot.link_incident = None;
                if !closing_project {
                    slot.parked_incident = None;
                }
                slot.failed_starts = 0;
                slot.start_error = None;
                slot.retry_attempt = None;
                // What was said of the terminal is over, unless it is said of the start on a
                // new conversation that waits.
                if !slot.start_as_new {
                    slot.note = None;
                }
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

    /// Removes one slot and frees any ended pane buffer it still held (`ARCH-09`). An end still
    /// awaited there is kept, alone: the task may come back to that terminal.
    pub(super) fn forget_slot(&self, key: PaneKey) {
        let ended = {
            let mut slots = self.slots();
            slots.remove(&key).and_then(|slot| {
                if slot.stop_guard.is_some() {
                    let TerminalSlot { stop_guard, guarded_tree, protected_run, link_stop_since, .. } = slot;
                    slots.insert(
                        key,
                        TerminalSlot { stop_guard, guarded_tree, protected_run, link_stop_since, ..Default::default() },
                    );
                }
                slot.ended_pane
            })
        };
        self.drop_ended_pane(ended);
    }

    /// Frees the member's ended buffers, retaining any outstanding guard as for one task.
    pub(super) fn forget_slots_of(&self, member_id: i64) {
        let keys: Vec<PaneKey> = self.slots().keys().filter(|key| key.member == member_id).copied().collect();
        for key in keys {
            self.forget_slot(key);
        }
    }

    /// Ends a terminal's pane and comes back only when everything it started has ended; so
    /// too for whatever an earlier pane of the member left running, but never what a pane of
    /// the member that runs now in another terminal (another task's) started. Says whether
    /// all of it is seen to be gone: not while an end asked for there before is not confirmed.
    pub(super) fn end_pane(&self, key: PaneKey) -> bool {
        let live = self.slots().get_mut(&key).and_then(|slot| slot.live.take());
        self.end_removed_pane(key, live)
    }

    pub(super) fn end_removed_pane(&self, key: PaneKey, live: Option<LivePane>) -> bool {
        let pane_id = self.detach_pane(key, live);
        self.end_taken_pane(key, pane_id) && self.start_blocked(key).is_none()
    }

    /// Finalize the grant and marker while the board turn still protects
    /// detachment. Quota recovery drops it before the slow process teardown.
    pub(super) fn detach_pane(&self, key: PaneKey, live: Option<LivePane>) -> Option<String> {
        let member_id = key.member;
        // Revoke the outgoing run's board grant immediately before signalling its process tree
        // so any late CLI/MCP call during shutdown is rejected (`ARCH-02`).
        let now = self.board.now();
        if let Some(live) = &live {
            if let Some(slot) = self.slots().get_mut(&key) {
                slot.reported_run.take_if(|r| r.pane.pane_id() == live.pane_id);
                slot.pending_exit.take_if(|id| *id == live.pane_id);
            }
            // take_lost_link has reserved this exact run under the turn. Read
            // only the ledger here. Disk lookup stays outside the turn.
            if self.slots().get(&key).is_some_and(|slot| slot.link_stop_since.is_some()) {
                let prior = self.previous_conversation(key).filter(|prior| {
                    prior.harness == live.started_on.0
                        && live.took_up.as_ref().is_none_or(|old| {
                            prior.candidate.as_ref().is_some_and(|(name, _)| *name == old.name)
                                && prior.began_at_ms == old.began_at_ms
                        })
                });
                if let Some(slot) = self.slots().get_mut(&key) {
                    if let Some(guard) = slot.stop_guard.as_ref().filter(|guard| guard.pane_id == live.pane_id) {
                        slot.link_restart = Some(LinkRestart::Taken { run_gen: guard.run_gen, prior });
                    }
                }
            }
            // A guarded caller may already have pinned the handle at its eligibility
            // check. Keep that reference through any intervening registry removal.
            let pane = self.panes.get(&live.pane_id);
            if let Some(slot) = self.slots().get_mut(&key).filter(|slot| {
                slot.guarded_tree.is_none() && slot.stop_guard.as_ref().is_some_and(|g| g.pane_id == live.pane_id)
            }) {
                slot.guarded_tree = pane.map(|pane| Arc::new(GuardedTree::new(pane)));
            }
            warn_err("revoke_live_grant", self.board.ledger().run_grant_revoke_token(&live.grant, now));
        }
        warn_err("revoke_slot_grants", self.board.ledger().run_grant_revoke_for(member_id, key.task, now));
        // A terminal ended in the middle of its turn: keep the cut marker with the message read
        // until the member's next start consumes it (a Switch before then includes it in handover).
        // When `end_pane` runs directly it is person-initiated unless the Switch caller overrides.
        match live.as_ref().filter(|live| live.telling.in_turn() || live.early_read.is_some()) {
            Some(live) => {
                warn_err(
                    "turn_cut",
                    self.update_turn(key, |ledger| {
                        ledger.turn_cut(
                            member_id,
                            live.early_read
                                .map(|early| early.began)
                                .or(live.turn_began_ms)
                                .unwrap_or_else(|| self.wall_now())
                                .as_u64(),
                            live.read_in_reported_turn(),
                            text::CutBy::Person.code(),
                        )
                    }),
                );
            }
            None => {
                // Preserve an already-recorded cut-turn marker when sweeping a detached standing
                // seat that still holds a pending Switch (e.g. a second Stop/Close confirming an
                // unconfirmed stop).
                let keep_for_switch = live.is_none()
                    && key.task.is_none()
                    && self.board.ledger().switch_of(member_id).is_ok_and(|s| s.is_some());
                if !keep_for_switch {
                    warn_err("turn_ended_on_end_pane", self.update_turn(key, |ledger| ledger.turn_ended(member_id)));
                }
            }
        }
        // Fence desktop control under `self.turn` BEFORE clearing launched capabilities; callers
        // confirm teardown strictly off-turn (`BCU-09`).
        let _ = self.desktop.fence_member(member_id, key.task, "pane detached");
        self.clear_launched_capabilities(key);
        let _ = self.browser.stop_member_sessions(member_id, key.task);
        live.map(|live| live.pane_id)
    }

    /// End the detached terminal and what it left running. Each terminal seen to be gone by
    /// this is confirmed to whoever awaits its end.
    pub(super) fn end_taken_pane(&self, key: PaneKey, live: Option<String>) -> bool {
        let ended = self.end_taken(key, live);
        for pane_id in &ended.panes {
            self.seen_ended(pane_id);
        }
        ended.all
    }

    /// What to mark as ended by the host. A program that ended by itself already is
    /// not the host's doing, whatever else the host ends.
    fn ending_identity(&self, pane_id: &str) -> Option<u64> {
        let its = self.programs().known.iter().find(|known| known.pane_id == pane_id)?.identity?;
        cf_process::identity::of(its.pid).filter(|now| now.unique == its.unique).map(|now| now.unique)
    }

    /// None means no guard. Otherwise only the original pane's full tree wait
    /// counts. A sweep can still be first to stop a registered pane as usual,
    /// or use its completed wait. It never joins a pending wait under the turn.
    fn end_guarded_tree(&self, pane_id: &str, off_turn: bool) -> Option<bool> {
        let end = self.awaited_end(pane_id)?;
        // A member-wide sweep cannot take over an off-turn protected wait.
        if !off_turn && self.slots().get(&end.key).is_some_and(|slot| slot.protected_run.is_some()) {
            return Some(end.tree.is_some_and(|tree| tree.is_proven()));
        }
        Some(end.tree.is_some_and(|tree| self.finish_tree(&tree, off_turn)))
    }

    fn finish_tree(&self, tree: &GuardedTree, off_turn: bool) -> bool {
        if tree.is_proven() {
            return true;
        }
        let held = if off_turn { tree.result.lock().ok() } else { tree.result.try_lock().ok() };
        let Some(mut result) = held else { return false };
        if *result == Some(true) {
            return true;
        }
        let ended = if let Some(gone) = self.panes.kill_and_wait(tree.pane.pane_id()) {
            gone
        } else if off_turn || result.is_some() {
            // PaneKill removes before calling kill. Both operations are
            // idempotent on this handle, even after the leader has exited.
            tree.pane.kill();
            tree.pane.wait_ended()
        } else {
            return false;
        };
        #[cfg(all(test, unix))]
        let ended = self.stop_result(&tree.pane, ended);
        *result = Some(ended);
        if ended {
            tree.mark_proven();
        }
        ended
    }

    /// End only this detached run, which no stop protection names (a lost link's): with nothing
    /// of it left here to wait for, no proof stands for it, and it is no end. Its pane id is
    /// unique to the launch, even if a different observer has already confirmed its end and
    /// released its slot. A prior confirmation may still leave its old registry entry to remove.
    pub(super) fn end_detached_run(&self, key: PaneKey, pane_id: &str) -> bool {
        let pane_gone = self.end_detached(key, pane_id) == Some(true);
        let desktop_gone = self.desktop.revoke_member_sync(Some(&self.rt), key.member, key.task, "detached run ended");
        pane_gone && desktop_gone
    }

    /// `f`, with the board's turn let go meanwhile and taken again after: how a run taken under
    /// the turn is waited for, holding nothing.
    pub(super) fn off_turn<'a, T>(
        &'a self,
        turn: &mut Option<std::sync::MutexGuard<'a, ()>>,
        f: impl FnOnce() -> T,
    ) -> T {
        drop(turn.take());
        let out = f();
        *turn = Some(self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
        out
    }

    /// The end of `run`, which a protected stop took, by the operation that took it (`QM-05`):
    /// every protected stop's waiter, a move's, a retry's or a change's, waits
    /// this way. Where nothing of that run is left here to wait for, its guard lifted
    /// and its pane let go by another look at the same end that came first, only that run's own
    /// proof says it is gone: recorded from its original tree's positive wait before its guard
    /// was lifted, for its member and task, its pane, its generation and this host's open, as
    /// its protection names them. A wait that ran here says its own result, a negative one too,
    /// whatever is proven after it. Nothing left with no such proof, or with another run's, is
    /// no end, and neither is a read that fails.
    pub(super) fn end_protected_run(&self, run: &cf_ledger::StopRun) -> bool {
        let key = PaneKey { member: run.member_id, task: run.task_id };
        let pane_gone = self.end_detached(key, &run.pane_id).unwrap_or_else(|| {
            let ledger = self.board.ledger();
            run.host_open == ledger.host_open()
                && matches!(ledger.stop_protection(run), Ok(Some(proof)) if proof.proven_at_ms.is_some())
        });
        let desktop_gone =
            self.desktop.revoke_run_sync(Some(&self.rt), run.member_id, run.run_gen, "protected run ended")
                && self.desktop.revoke_member_sync(Some(&self.rt), run.member_id, run.task_id, "protected run ended");
        pane_gone && desktop_gone
    }

    /// What ending the detached run of `pane_id` came to: `None` where nothing of it was left
    /// here to wait for, neither its awaited end nor its pane.
    fn end_detached(&self, key: PaneKey, pane_id: &str) -> Option<bool> {
        let ends_now = self.ending_identity(pane_id);
        let ended = self.end_guarded_tree(pane_id, true).or_else(|| self.panes.kill_and_wait(pane_id));
        if ended == Some(true) {
            self.forget_program(pane_id);
        } else {
            self.delete_settings_copy(pane_id);
        }
        self.ended_by_the_host(key.member, ends_now);
        ended
    }

    /// Includes earlier terminals' leftovers. Never use this sweep for a lost link:
    /// a successor or another task can start while the detached program ends.
    pub(super) fn end_taken(&self, key: PaneKey, live: Option<String>) -> Ended {
        let member_id = key.member;
        // The member's panes that run on in its other terminals: what they started is theirs.
        let others: HashSet<String> = self
            .slots()
            .iter()
            .filter(|(other, _)| other.member == member_id && **other != key)
            .flat_map(|(_, slot)| {
                slot.live
                    .iter()
                    .map(|live| live.pane_id.clone())
                    .chain(slot.stop_guard.iter().map(|guard| guard.pane_id.clone()))
            })
            .collect();
        let ends_now = live.as_deref().and_then(|pane_id| self.ending_identity(pane_id));
        let mut gone = true;
        let mut panes = Vec::new();
        let mut done_with = None;
        if let Some(pane_id) = live {
            match self.end_guarded_tree(&pane_id, false).or_else(|| self.panes.kill_and_wait(&pane_id)) {
                Some(true) => {
                    self.forget_program(&pane_id);
                    panes.push(pane_id);
                }
                Some(false) => {
                    self.delete_settings_copy(&pane_id);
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
            if self.end_guarded_tree(&pane_id, false).unwrap_or_else(|| end_program(&program)) {
                self.forget_program(&pane_id);
                panes.push(pane_id);
            } else {
                self.delete_settings_copy(&pane_id);
                gone = false;
            }
        }
        // A terminal whose program the system could not name: nothing can be looked for
        // under it, so nothing is known to be gone.
        if self.programs().unknown.iter().any(|(member, pane_id)| *member == member_id && !others.contains(pane_id)) {
            gone = false;
        }
        self.ended_by_the_host(member_id, ends_now);
        Ended { all: gone, panes }
    }

    /// Ends whatever a pane's program left running, and says whether all of it is gone. Not
    /// with the board's turn held: an end that is awaited is confirmed under it.
    pub(super) fn end_leftovers(&self, pane: &PaneHandle) -> bool {
        let awaited = self.awaited_end(pane.pane_id());
        let gone = if let Some(tree) = awaited.as_ref().and_then(|end| end.tree.as_deref()) {
            self.finish_tree(tree, true)
        } else {
            // The watcher itself holds the original handle even when the
            // registry had lost it before a guard could capture it.
            pane.kill();
            pane.wait_ended()
        };
        if gone {
            self.forget_program(pane.pane_id());
            // Whoever ends it may find nothing of it any more, where the person closed the pane
            // meanwhile: what was seen here is said for it.
            if let Some(end) = awaited {
                let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
                self.stop_guard_end(end.key, pane.pane_id(), end.run_gen, true);
            }
        } else {
            self.delete_settings_copy(pane.pane_id());
        }
        gone
    }

    /// Ends the terminals of tasks their members no longer hold, and forgets them: one whose
    /// task was accepted is ended by the accept itself; this is for whatever else took a task
    /// out of a member's hand. Not waited for: whoever holds the board's turn may be doing it.
    /// Where only an end is still awaited, nothing is left to end or to forget.
    pub(super) fn end_what_is_held_no_more(&self) {
        let of_tasks: Vec<PaneKey> = self
            .slots()
            .iter()
            .filter(|(key, slot)| key.task.is_some() && !slot.only_awaits_its_end())
            .map(|(key, _)| *key)
            .collect();
        if of_tasks.is_empty() {
            return;
        }
        let mut open_by_member: HashMap<i64, Result<Vec<i64>, cf_ledger::LedgerError>> = HashMap::new();
        let held_no_more: Vec<PaneKey> = of_tasks
            .into_iter()
            .filter(|key| {
                let open = open_by_member
                    .entry(key.member)
                    .or_insert_with(|| self.board.ledger().open_task_ids_of(key.member));
                matches!(open, Ok(ids) if !key.task.is_some_and(|id| ids.contains(&id)))
            })
            .collect();
        if held_no_more.is_empty() {
            return;
        }
        let Some(_turn) = self.turn_if_free() else { return };
        for key in held_no_more {
            let still = self
                .board
                .ledger()
                .open_task_ids_of(key.member)
                .map(|ids| key.task.is_some_and(|id| ids.contains(&id)));
            if matches!(still, Ok(false)) {
                self.end_pane(key);
                self.forget_slot(key);
                self.announce(key.member);
            }
        }
    }

    /// Under `self.turn`: returns a standing seat's `EndUnconfirmed` protected run when no
    /// person-switch wait is in flight, so public recovery calls can re-probe
    /// its `GuardedTree` off-turn via [`Self::end_protected_run`] (`BLKR-1`). Never holds
    /// `slots()` across SQLite (`ledger`).
    pub(super) fn standing_unconfirmed_protected_run(
        &self,
        key: PaneKey,
        require_person_switch: bool,
    ) -> Option<cf_ledger::StopRun> {
        if key.task.is_some() {
            return None;
        }
        let pending_switch =
            require_person_switch && self.board.ledger().switch_of(key.member).ok().flatten().is_some();
        let run = {
            let slots = self.slots();
            let slot = slots.get(&key)?;
            let guard = slot.stop_guard.as_ref().filter(|g| g.state == StopState::EndUnconfirmed)?;
            slot.guarded_tree.as_ref()?;
            if slot.switching() {
                return None;
            }
            if require_person_switch && slot.person_switch.is_none() && !pending_switch {
                return None;
            }
            slot.protected_run
                .as_ref()
                .filter(|run| run.pane_id == guard.pane_id && run.run_gen == guard.run_gen)
                .cloned()?
        };
        self.board.ledger().stop_protection(&run).ok().flatten().is_some().then_some(run)
    }

    /// Under `self.turn` (during `MemberStop` or `ProjectClose`): collects `EndUnconfirmed`
    /// protected runs for `member_id` that may be re-probed off-turn — all non-waiting standing
    /// seats (`BLKR-1`) plus blocked `BCC-01` exhausted-dispatch task stages (`BCC-01`).
    /// Never holds `slots()` across SQLite (`ledger`).
    pub(super) fn unconfirmed_protected_runs_of(&self, member_id: i64) -> Vec<(PaneKey, cf_ledger::StopRun)> {
        let candidates: Vec<(PaneKey, cf_ledger::StopRun)> = self
            .slots()
            .iter()
            .filter(|(key, _)| key.member == member_id)
            .filter_map(|(key, slot)| {
                let guard = slot.stop_guard.as_ref().filter(|g| g.state == StopState::EndUnconfirmed)?;
                slot.guarded_tree.as_ref()?;
                if key.task.is_none() && slot.switching() {
                    return None;
                }
                let run = slot
                    .protected_run
                    .as_ref()
                    .filter(|run| run.pane_id == guard.pane_id && run.run_gen == guard.run_gen)?;
                Some((*key, run.clone()))
            })
            .collect();
        if candidates.is_empty() {
            return Vec::new();
        }
        let ledger = self.board.ledger();
        candidates
            .into_iter()
            .filter(|(key, run)| match key.task {
                None => matches!(ledger.stop_protection(run), Ok(Some(_))),
                Some(task_id) => self.is_blocked_exhausted_run(member_id, task_id, run),
            })
            .collect()
    }

    fn member_all_ended(&self, member_id: i64) -> bool {
        let no_programs = {
            let programs = self.programs();
            !programs.known.iter().any(|k| k.member_id == member_id)
                && !programs.unknown.iter().any(|(of, _)| *of == member_id)
        };
        if !no_programs {
            return false;
        }
        let no_guards = !self
            .slots()
            .iter()
            .any(|(key, slot)| key.member == member_id && (slot.stop_guard.is_some() || slot.ends_unconfirmed));
        if !no_guards {
            return false;
        }
        self.board
            .ledger()
            .member(member_id)
            .ok()
            .flatten()
            .is_some_and(|m| self.keys_of(&m).into_iter().all(|key| self.start_blocked(key).is_none()))
    }

    /// Back under `self.turn` after off-turn `end_protected_run` for `MemberStop` / `ProjectClose`
    /// `EndUnconfirmed` runs: records stop proofs, lifts cleared guards, clears `ends_unconfirmed`,
    /// and refreshes `all_ended` (plus `MemberStopped.member` view).
    pub(super) fn finish_unconfirmed_protected_rechecks(
        &self,
        recheck: &UnconfirmedRecheck,
        gone: &[bool],
        reply: Option<&mut BoardReply>,
    ) {
        for ((key, run), ended) in recheck.runs.iter().zip(gone) {
            self.stop_guard_end(*key, &run.pane_id, run.run_gen, *ended);
            if *ended {
                if let Some(slot) = self.slots().get_mut(key) {
                    if slot.live.is_none() && slot.stop_guard.is_none() {
                        slot.ends_unconfirmed = false;
                        if slot.start_error.as_deref() == Some(STOP_NOT_CONFIRMED) {
                            slot.start_error = None;
                        }
                    }
                }
            }
        }
        let rechecked_gone =
            gone.iter().all(|g| *g) && recheck.runs.iter().all(|(key, _)| self.start_blocked(*key).is_none());
        match reply {
            Some(BoardReply::MemberStopped { member: shown, all_ended }) => {
                let Some(member_id) = recheck.member_id else { return };
                if rechecked_gone && self.member_all_ended(member_id) {
                    *all_ended = true;
                }
                if let Ok(Some(current)) = self.board.ledger().member(member_id) {
                    if let Ok(view) = self.member_view(&current, Viewer::Person) {
                        *shown = view;
                    }
                }
            }
            Some(BoardReply::ProjectClosed { all_ended, .. }) if rechecked_gone => {
                let all_clear = self
                    .board
                    .ledger()
                    .members(recheck.project_id)
                    .ok()
                    .is_some_and(|members| members.iter().all(|m| self.member_all_ended(m.id)));
                if all_clear {
                    *all_ended = true;
                }
            }
            _ => {}
        }
    }

    /// Under `self.turn`: prepares a person Switch for off-turn retire-before-replace
    /// (`SW-01`). Captures cut-turn / unused-fresh state and registers synchronous transcript copy
    /// while the outgoing session is still intact, acquires the pane input gate (`try_lock`) when
    /// live, and detaches behind `StopGuard` (`detach_protected_as` with `ReadAtStop::KeepMarker`,
    /// falling back to `detach_pane` only when no registered live pane/grant exists).
    pub(super) fn take_person_switch(
        &self,
        member: &Member,
        request: cf_ledger::Switch,
        persist_switch: bool,
        pre_conv: ConvCheck,
        contended_as_retry: bool,
    ) -> Result<TakePersonSwitch, BoardError> {
        let key = PaneKey::own(member.id);
        let ledger = self.board.ledger();
        if let Some(why) = self.start_blocked(key) {
            return Err(refused(format!("{}: {why}", member.name)));
        }
        {
            let slots = self.slots();
            if let Some(slot) = slots.get(&key) {
                if slot.switching() {
                    return Err(refused(format!("{}: {STILL_ENDING}", member.name)));
                }
            }
        }
        let (live_pane_id, live_info, prior_ps) = {
            let slots = self.slots();
            let slot = slots.get(&key);
            let live_info = slot.and_then(|s| s.live.as_ref()).map(|live| {
                let cut = live.telling.in_turn() || live.early_read.is_some();
                let unused_fresh = !cut && !live.session_used && live.took_up.is_none() && live.turn_began_ms.is_none();
                (
                    live.pane_id.clone(),
                    (
                        cut,
                        live.early_read.map(|early| early.began).or(live.turn_began_ms).filter(|_| cut),
                        live.read_in_reported_turn().filter(|_| cut),
                        unused_fresh,
                    ),
                )
            });
            let prior_ps = slot.and_then(|s| s.person_switch.clone());
            match live_info {
                Some((pane_id, cut_info)) => (Some(pane_id), Some(cut_info), prior_ps),
                None => (None, None, prior_ps),
            }
        };
        let unused_fresh = live_info
            .or_else(|| prior_ps.as_ref().filter(|ps| ps.request == request).and_then(|ps| ps.live_cut))
            .is_some_and(|(_, _, _, u)| u);
        let ended = ledger.conversation_of(member.id, None)?;
        let began = ledger.conversation_began(member.id, None)?;
        let is_unused = unused_fresh
            && ended
                .as_ref()
                .is_some_and(|(h, n)| left_unused(ledger, member.id, (h, n), false, &pre_conv).unwrap_or(false));
        let sync_copy = if !request.skip_history && !is_unused {
            ended.map(|(harness, name)| {
                self.pending_copies.register(said::Conversation::new(member, harness, name, None), began, true)
            })
        } else {
            None
        };

        if let Some(pane_id) = live_pane_id {
            let gate = self.input_owner.gate(&pane_id);
            let Ok(_held) = gate.try_lock() else {
                return if contended_as_retry {
                    Ok(TakePersonSwitch::Contended)
                } else {
                    Err(refused("the terminal is receiving input"))
                };
            };
            let detached = self.detach_protected_as(key, &pane_id, ReadAtStop::KeepMarker, |run| {
                ledger.protect_stop(run)?;
                if persist_switch {
                    ledger.switch_set(member.id, &request)?;
                } else if ledger.switch_of(member.id)?.as_ref() != Some(&request) {
                    return Err(cf_ledger::LedgerError::StaleHandoff.into());
                }
                Ok(())
            });
            let (stop, protected_run) = match detached {
                Ok((run, ())) => (SwitchStop::Protected(run.clone()), Some(run)),
                Err(BoardError::Ledger(cf_ledger::LedgerError::StaleHandoff))
                    if self.start_blocked(key).is_none()
                        && (persist_switch || ledger.switch_of(member.id)?.as_ref() == Some(&request)) =>
                {
                    if persist_switch {
                        ledger.switch_set(member.id, &request)?;
                    }
                    let live = self.slots().get_mut(&key).and_then(|slot| slot.live.take());
                    let taken_pane = self.detach_pane(key, live);
                    (SwitchStop::DetachedPane(taken_pane), None)
                }
                Err(err) => return Err(err),
            };
            {
                let mut slots = self.slots();
                let slot = slots.entry(key).or_default();
                slot.change_at_rest = false;
                slot.person_switch = Some(PersonSwitch {
                    request: request.clone(),
                    run: protected_run,
                    had_terminal: true,
                    live_cut: live_info,
                    waiting: true,
                });
            }
            return Ok(TakePersonSwitch::Taken(Box::new(TakenPersonSwitch {
                member_id: member.id,
                key,
                request,
                stop,
                pre_conv,
                sync_copy,
            })));
        }

        // Outgoing terminal is NOT live (`slot.live.is_none()`): persist/verify the switch row and
        // revoke any lingering grants under `self.turn` without touching `turns_under_way` (so a
        // host-cut or person-closed cut turn stays intact for `member_switch`).
        if persist_switch {
            ledger.switch_set(member.id, &request)?;
        } else if ledger.switch_of(member.id)?.as_ref() != Some(&request) {
            return Err(refused("the Switch was superseded"));
        }
        warn_err("revoke_slot_grants_switch", ledger.run_grant_revoke_for(member.id, None, self.board.now()));
        let _ = self.desktop.fence_member(member.id, None, "member switched");
        let inherited = prior_ps.filter(|ps| ps.request == request || ps.had_terminal);
        {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            slot.change_at_rest = false;
            slot.person_switch = Some(PersonSwitch {
                request: request.clone(),
                run: None,
                had_terminal: inherited.as_ref().is_some_and(|ps| ps.had_terminal),
                live_cut: inherited.and_then(|ps| ps.live_cut),
                waiting: true,
            });
        }
        Ok(TakePersonSwitch::Taken(Box::new(TakenPersonSwitch {
            member_id: member.id,
            key,
            request,
            stop: SwitchStop::LeftoversOnly,
            pre_conv,
            sync_copy,
        })))
    }

    /// Off-turn teardown, synchronous outgoing transcript copy, and active specs lookup
    /// for a detached person Switch (`SW-01`/`SW-03`). Must NEVER be called with
    /// `self.turn` or `slots()` held.
    pub(super) fn end_person_switch(&self, taken: &TakenPersonSwitch) -> PersonSwitchOutcome {
        let mut gone = match &taken.stop {
            SwitchStop::Protected(run) => self.end_protected_run(run),
            SwitchStop::DetachedPane(pane_id) => {
                self.end_taken_pane(taken.key, pane_id.clone()) && self.start_blocked(taken.key).is_none()
            }
            SwitchStop::LeftoversOnly => {
                self.end_taken_pane(taken.key, None) && self.start_blocked(taken.key).is_none()
            }
        };
        gone &= self.desktop.revoke_member_sync(Some(&self.rt), taken.member_id, taken.key.task, "member switch ended");
        let mut synced_copy = false;
        let mut active_specs = None;
        if gone {
            if let Some(copy) = &taken.sync_copy {
                self.copy_said(std::slice::from_ref(copy));
                synced_copy = true;
            }
            if !taken.request.skip_history {
                active_specs = self.active_specs_for_handover(taken.member_id);
            }
        }
        PersonSwitchOutcome { gone, synced_copy, active_specs }
    }

    /// Back under `self.turn` after [`Self::end_person_switch`]: settles the stop guard and either
    /// holds the pending Switch with `STOP_NOT_CONFIRMED` on unconfirmed stop, or commits
    /// `switch_member_prepared` once the stop is proven and the request is still current (`SW-01`).
    pub(super) fn finish_person_switch(
        self: &Arc<Self>,
        taken: TakenPersonSwitch,
        outcome: PersonSwitchOutcome,
    ) -> Result<Option<cf_proto::SwitchStart>, BoardError> {
        if let SwitchStop::Protected(run) = &taken.stop {
            self.stop_guard_end(taken.key, &run.pane_id, run.run_gen, outcome.gone);
        }
        let mine = {
            let mut slots = self.slots();
            slots
                .get_mut(&taken.key)
                .and_then(|s| s.person_switch.as_mut())
                .filter(|ps| ps.request == taken.request && ps.run == taken.protected_run() && ps.waiting)
                .map(|ps| ps.waiting = false)
                .is_some()
        };
        if !mine {
            return Err(refused("the Switch was superseded"));
        }
        if !outcome.gone || self.start_blocked(taken.key).is_some() {
            {
                let mut slots = self.slots();
                let slot = slots.entry(taken.key).or_default();
                if !matches!(taken.stop, SwitchStop::Protected(_)) {
                    slot.ends_unconfirmed = true;
                }
                slot.start_error = Some(STOP_NOT_CONFIRMED.to_owned());
                slot.ended_unread = false;
            }
            self.announce(taken.member_id);
            return Err(refused(STOP_NOT_CONFIRMED));
        }
        if let Some(slot) = self.slots().get_mut(&taken.key) {
            slot.ends_unconfirmed = false;
        }
        if self.board.ledger().switch_of(taken.member_id)?.as_ref() != Some(&taken.request)
            || self.slots().get(&taken.key).is_some_and(|s| s.live.is_some())
        {
            if let Some(slot) = self.slots().get_mut(&taken.key) {
                if slot.person_switch.as_ref().is_some_and(|ps| ps.request == taken.request && !ps.waiting) {
                    slot.person_switch = None;
                }
            }
            return Err(refused("the Switch was superseded"));
        }
        self.switch_member_prepared(
            taken.member_id,
            &taken.pre_conv,
            SwitchPrep {
                already_ended: true,
                synced_copy: outcome.synced_copy,
                active_specs: outcome.active_specs.as_deref(),
            },
        )
    }

    /// Does the Switch that waits in the store for a Chief or a Counsel: its terminal, if it has
    /// one, is ended as a Close ends one (whether a turn was under way, and what it had read in
    /// it, are noted first); then the board's change is made in one go
    /// (`Board::member_switch`): the conversation it leaves kept for its history, what it runs
    /// on changed, and the hand-over written to it. The board then starts it on a new
    /// conversation for the hand-over, as for anything it is to read, unless the person stopped
    /// it or its project is paused. One asked with `skip_history` writes no hand-over: a
    /// terminal that ran, or one started unasked, is started at once, idle. Called with the
    /// board's turn held; `pre_conv` is whether the record of its conversation is on disk,
    /// looked at before the turn was taken.
    pub(super) fn switch_member_prepared(
        self: &Arc<Self>,
        member_id: i64,
        pre_conv: &ConvCheck,
        prep: SwitchPrep<'_>,
    ) -> Result<Option<cf_proto::SwitchStart>, BoardError> {
        let ledger = self.board.ledger();
        let Some(switch) = ledger.switch_of(member_id)? else {
            return Ok(None);
        };
        let Some(member) = ledger.member(member_id)? else {
            ledger.switch_clear(member_id)?;
            return Ok(None);
        };
        let key = PaneKey::own(member_id);
        if let Some(why) = self.start_blocked(key) {
            return Err(refused(format!("{}: {why}", member.name)));
        }
        let person_pending =
            self.slots().get(&key).and_then(|s| s.person_switch.clone()).filter(|ps| ps.request == switch);
        let was = self.runs_on(&member);
        let live_cut_now = self.slots().get(&key).and_then(|slot| slot.live.as_ref()).map(|live| {
            let cut = live.telling.in_turn() || live.early_read.is_some();
            // In a session it never used (started on it new, or begun anew in it by a `/clear`):
            // no turn, nothing read in it. The person's typing is no use of it (a `/clear` typed
            // is that). One it took up (a host started again) is never taken for this.
            let unused_fresh = !cut && !live.session_used && live.took_up.is_none() && live.turn_began_ms.is_none();
            (
                cut,
                live.early_read.map(|early| early.began).or(live.turn_began_ms).filter(|_| cut),
                live.read_in_reported_turn().filter(|_| cut),
                unused_fresh,
            )
        });
        let live_still_attached = live_cut_now.is_some();
        let had_terminal = live_still_attached || person_pending.as_ref().is_some_and(|ps| ps.had_terminal);
        let live_cut = live_cut_now.or_else(|| person_pending.as_ref().and_then(|ps| ps.live_cut));
        let unused_fresh_live = live_cut.is_some_and(|(_, _, _, unused_fresh)| unused_fresh);
        let (cut, cut_began_ms, read_in_cut_turn, cut_by) = match live_cut {
            Some((cut, began, read, _)) => (cut, began, read, text::CutBy::Switch),
            None => match ledger.turn_under_way(member_id)? {
                Some((began, read, by)) => (true, Some(EpochMs::from_raw(began)), read, text::CutBy::from_code(by)),
                None => (false, None, None, text::CutBy::Host),
            },
        };
        if live_still_attached && !prep.already_ended && !self.end_pane(key) {
            return Err(refused(STOP_NOT_CONFIRMED));
        }
        let next = RunsOn::after(&switch);
        // The conversation the Switch ends: what was said in it to the last is copied after.
        let mut ended = ledger.conversation_of(member_id, None)?;
        let began = ledger.conversation_began(member_id, None)?;
        // One its terminal was started on and never used, of which nothing was copied and whose
        // record was found not to be on disk (looked at before the turn), holds nothing: it is
        // forgotten, kept unnamed in its history, and not looked for to copy.
        if unused_fresh_live {
            if let Some((harness, name)) = &ended {
                if left_unused(ledger, member_id, (harness, name), false, pre_conv)? {
                    ledger.conversation_forget(member_id, None)?;
                    ended = None;
                }
            }
        }
        let had_outgoing_session = ended.is_some() || (had_terminal && !unused_fresh_live);
        let switched = self.board.member_switch(
            member_id,
            &cf_engine::Switching {
                to: cf_engine::Runs {
                    harness: &switch.harness,
                    model: switch.model.as_deref(),
                    effort: switch.effort.as_deref(),
                    model_name: switch.model_name.as_deref(),
                    args: &was.args,
                },
                from_words: &was.words(&member.harness),
                to_words: &next.words(&switch.harness),
                from_model: was.model_name.as_deref().or(was.model.as_deref()),
                from_effort: was.effort.as_deref(),
                cut,
                cut_began_ms: cut_began_ms.map(EpochMs::as_u64),
                cut_by,
                read_in_cut_turn,
                skip_history: switch.skip_history,
                active_specs: prep.active_specs,
                had_outgoing_session,
            },
        )?;
        if let Some((harness, name)) = ended {
            let of = said::Conversation::new(&member, harness, name, None);
            let pending_copy = self.pending_copies.register(of, began, false);
            if prep.synced_copy {
                self.copy_again_later(vec![pending_copy]);
            } else {
                self.copy_scheduled(vec![pending_copy], None);
            }
        }
        let linked = self.harnesses.get(switched.harness.as_str()).is_some_and(|h| board_channels(h.as_ref()).1);
        let paused = self.is_member_paused(&switched);
        let mut switch_after_loss = false;
        if let Some(slot) = self.slots().get_mut(&key) {
            slot.failed_starts = 0;
            slot.start_error = None;
            slot.ends_unconfirmed = false;
            slot.person_switch = None;
            slot.retry_attempt = None;
            if slot.link_incident.is_some() || slot.parked_incident.is_some() {
                // Only a committed Switch changes which incident applies. A plain
                // Inbox read cannot acknowledge an earlier checked connection.
                let incident = slot.link_incident.take().or(slot.parked_incident.take());
                if linked {
                    slot.link_incident = incident;
                } else {
                    slot.parked_incident = incident;
                }
                // The old conversation's pending restart cannot authorize the
                // new one. While paused, even a return from plain to linked
                // must keep the incident held across Resume.
                if linked && paused {
                    slot.hold_closed_link();
                } else {
                    slot.link_start_owed = false;
                    slot.link_restart = None;
                }
                switch_after_loss = linked;
            }
            slot.note = None;
            slot.change_at_rest = false;
            slot.told_unread = false;
            slot.attention_until_ms = None;
        }
        // With no hand-over, nothing may wait for it to read, and a start waits for that
        // (`start_for`): a terminal that ran, or one started unasked, is started again at once,
        // on its new conversation, idle until it is told something. The board's turn is held.
        // A spent restart would otherwise hold the Switch's own hand-over.
        let wants_immediate_start = switch.skip_history || (switch_after_loss && self.next_unread(key).is_some());
        let start = if switched.stopped {
            cf_proto::SwitchStart::NotStarted { why: "member is stopped".to_owned() }
        } else if paused {
            cf_proto::SwitchStart::NotStarted { why: "project is paused".to_owned() }
        } else if ledger.member_block(switched.id)?.is_some() {
            cf_proto::SwitchStart::NotStarted { why: "member is blocked. Use Try again to resume".to_owned() }
        } else if !self.has_place_for(&switched, key) {
            cf_proto::SwitchStart::NotStarted { why: "member has no terminal slot".to_owned() }
        } else if wants_immediate_start {
            self.start_pane_with(&switched, key, None, ConvCheck::ForceNew);
            let slots = self.slots();
            match slots.get(&key) {
                Some(slot) if slot.live.is_some() => cf_proto::SwitchStart::Spawned,
                slot => cf_proto::SwitchStart::StartFailed {
                    why: slot
                        .and_then(|s| s.start_error.clone())
                        .unwrap_or_else(|| "terminal failed to start".to_owned()),
                },
            }
        } else {
            cf_proto::SwitchStart::HandoverQueued
        };
        self.wake.notify_one();
        self.announce(member_id);
        Ok(Some(start))
    }

    /// A Switch asked for after the turn: done once the Chief's or Counsel's terminal is at rest,
    /// or at once where it has none (a host started again has none). It waits too while the end
    /// of the terminal it had is awaited: the one it starts could not be.
    pub(super) fn switch_when_at_rest(self: &Arc<Self>, member_id: i64) {
        let key = PaneKey::own(member_id);
        if self.slot_rest_blocker(key, self.uptime_ms()).is_some() {
            return;
        }
        // Whether its conversation's record is on disk, looked at outside `self.turn`.
        let pre_conv = self.check_conversation_off_turn(key).unwrap_or_default();
        let Some(_turn) = self.turn_if_free() else { return };
        if self.slot_rest_blocker(key, self.uptime_ms()).is_some() {
            return;
        }
        let ledger = self.board.ledger();
        let Ok(Some(request)) = ledger.switch_of(member_id) else {
            return;
        };
        // Retire the original run off-turn before applying the switch.
        // (`SW-01`). Never clear the pending `switches` row on unconfirmed stop or `start_blocked`.
        let Ok(Some(member)) = ledger.member(member_id) else {
            warn_err("switch_clear_missing_member", ledger.switch_clear(member_id));
            return;
        };
        if let Err(why) = self.known_harness(&request.harness) {
            tracing::error!(member_id, error = %why, "deferred member switch has invalid harness; clearing pending switch");
            warn_err("switch_clear_invalid_harness", ledger.switch_clear(member_id));
            {
                let mut slots = self.slots();
                let slot = slots.entry(key).or_default();
                slot.start_error = Some(format!("its Switch could not be done: {why}"));
                slot.ended_unread = false;
            }
            self.announce(member_id);
            return;
        }
        let taken = match self.take_person_switch(&member, request, false, pre_conv, true) {
            Ok(TakePersonSwitch::Taken(taken)) => taken,
            Ok(TakePersonSwitch::Contended) => {
                self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
                return;
            }
            Err(why) => {
                tracing::warn!(member_id, error = %why, "deferred member switch held before detach");
                return;
            }
        };
        drop(_turn);
        let outcome = self.end_person_switch(&taken);
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Err(why) = self.finish_person_switch(*taken, outcome) {
            // Only genuinely unrecoverable validation errors (e.g. removed member) clear `switches`.
            // Unconfirmed stops, `start_blocked`, and superseded requests MUST keep `switches` intact.
            if matches!(why, BoardError::NotFound(_)) {
                tracing::error!(member_id, error = %why, "deferred member switch unrecoverable; clearing pending switch");
                warn_err("switch_clear_after_failure", self.board.ledger().switch_clear(member_id));
                {
                    let mut slots = self.slots();
                    let slot = slots.entry(key).or_default();
                    slot.start_error = Some(format!("its Switch could not be done: {why}"));
                    slot.ended_unread = false;
                }
                self.announce(member_id);
            } else {
                tracing::warn!(member_id, error = %why, "deferred member switch not committed");
            }
        }
    }

    /// A Chief or a Counsel changed within its harness while its terminal runs (its model, its
    /// effort, the arguments it runs with, or its place in the Consensus Group, which its tools go
    /// by): that terminal is to be started again on its own conversation, which goes on with what the
    /// harness is given now (a flag wins over the conversation's own model: ConsensFlow 3's probe), as
    /// soon as it is at rest. Not where its conversation is not kept (a new terminal would begin a new
    /// one), nor for another harness (that is a Switch), nor for a member that takes tasks (each
    /// task's terminal is started on what its member runs on then).
    pub(super) fn change_when_at_rest(&self, member: &Member) {
        let runs = self.runs_on(member);
        let seat = text::BriefRole::of(member, member.role);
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
                    && (*was != runs || live.seat != seat)
                    && (written
                        || live.to_keep.is_some()
                        || live.named_by_the_agent.is_some()
                        || live.named_by_its_record.is_some())
            });
        drop(slots);
        self.wake.notify_one();
    }

    /// Starts a changed Chief's or Counsel's terminal again on its own conversation, if it is at
    /// rest now; one that is not is looked at again on the next pass. A conversation that is
    /// not written down by now (its harness never named it) is not taken up: the terminal goes
    /// on as it was started, and the member's line says so.
    ///
    /// Its terminal is ended through T-700's stop guard (QM-05): taken under its input's gate
    /// and the board's turn, with its protection written and its grant revoked before it is
    /// detached, then that one run ended off the turn. Only that run's own confirmed end,
    /// recorded before its guard goes, lets the change start it again, once
    /// ([`Self::complete_change`]). Until then the change waits, and so does every start.
    pub(super) fn change_at_rest(self: &Arc<Self>, member_id: i64) {
        let key = PaneKey::own(member_id);
        // One whose terminal was ended for it goes on with that end alone, once looked at.
        let changing = self.slots().get(&key).and_then(|slot| slot.changing.as_ref()).map(|c| c.waiting);
        if let Some(waiting) = changing {
            if !waiting {
                self.change_after_its_end(key);
            }
            return;
        }
        let ready = {
            let now = self.uptime_ms();
            self.slots()
                .get(&key)
                .filter(|slot| slot.start_blocked().is_none())
                .and_then(|slot| slot.live.as_ref())
                .is_some_and(|live| live.is_at_rest(now))
        };
        if !ready {
            return;
        }
        // Check saved record presence outside `self.turn` (rules T1–T5).
        let pre_conv = self.check_conversation_off_turn(key).unwrap_or_default();
        let Some(turn) = self.turn_if_free() else { return };
        let now = self.uptime_ms();
        let ledger = self.board.ledger();
        let Ok(Some(member)) = ledger.member(member_id) else {
            return;
        };
        let Ok(conversation) = ledger.conversation_of(member_id, None) else {
            return;
        };
        let kept = conversation.as_ref().is_some_and(|(on, _)| *on == member.harness);
        let pane = {
            let mut slots = self.slots();
            let Some(slot) =
                slots.get_mut(&key).filter(|slot| slot.start_blocked().is_none() && slot.changing.is_none())
            else {
                return;
            };
            let Some(live) = slot.live.as_ref() else {
                slot.change_at_rest = false;
                return;
            };
            if !slot.change_at_rest || !live.is_at_rest(now) {
                return;
            }
            // Within its harness alone: another is a Switch's.
            if !kept || member.stopped || !member.standing() || live.started_on.0 != member.harness {
                slot.change_at_rest = false;
                drop(slots);
                self.announce(member_id);
                return;
            }
            // A lost board link's recovery comes first.
            if slot.link_stop_since.is_some() || slot.link_restart.is_some() || slot.link_start_owed {
                return;
            }
            live.pane_id.clone()
        };
        if self.is_member_paused(&member)
            || self.closing.load(std::sync::atomic::Ordering::SeqCst)
            || self.start_blocked(key).is_some()
            || !matches!(ledger.switch_of(member_id), Ok(None))
        {
            return;
        }
        // Never waited for: the person's input, or a pass of its own, comes back.
        let gate = self.input_owner.gate(&pane);
        let Ok(held) = gate.try_lock() else {
            self.turn_contended.store(true, std::sync::atomic::Ordering::Release);
            return;
        };
        let protect = |run: &cf_ledger::StopRun| Ok(ledger.protect_stop(run).map(drop)?);
        let run = match self.detach_protected_as(key, &pane, ReadAtStop::KeepUnfinished, protect) {
            Ok((run, ())) => run,
            Err(why) => {
                tracing::warn!(member_id, error = %why, "changed terminal not taken; looked at again");
                return;
            }
        };
        {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            slot.change_at_rest = false;
            slot.changing = Some(ChangeStop { run: run.clone(), conversation, waiting: true });
        }
        drop(held);
        drop(turn);
        self.announce(member_id);
        let gone = self.end_protected_run(&run);
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        self.finish_change(&run, gone, pre_conv);
    }

    /// With the turn back after [`Self::end_protected_run`]. That result is for its own run
    /// alone: a late one of an older run releases its own guard, never a later change's.
    pub(super) fn finish_change(self: &Arc<Self>, run: &cf_ledger::StopRun, gone: bool, pre_conv: ConvCheck) {
        let key = PaneKey { member: run.member_id, task: run.task_id };
        self.stop_guard_end(key, &run.pane_id, run.run_gen, gone);
        let mine = self
            .slots()
            .get_mut(&key)
            .and_then(|slot| slot.changing.as_mut())
            .filter(|change| change.run == *run && change.waiting)
            .map(|change| change.waiting = false)
            .is_some();
        if mine {
            self.complete_change(key, pre_conv);
        }
    }

    /// A later pass, its waiter done: what the end of its run came to, as it is now.
    fn change_after_its_end(self: &Arc<Self>, key: PaneKey) {
        let pre_conv = self.check_conversation_off_turn(key).unwrap_or_default();
        let Some(_turn) = self.turn_if_free() else { return };
        self.complete_change(key, pre_conv);
    }

    /// Under the turn. Without its own run's proven end the change waits, and the member says
    /// why: no pass, message, Start or reopen starts it meanwhile. With it, everything is looked
    /// at again, and the change is done with either way: it starts the seat once, with a new
    /// grant, on the conversation it was taken on, only where nothing came first (a pause, the
    /// person's Stop, the host closing, a Switch, another start).
    fn complete_change(self: &Arc<Self>, key: PaneKey, pre_conv: ConvCheck) {
        let Some(change) = self.slots().get(&key).and_then(|slot| slot.changing.clone()).filter(|c| !c.waiting) else {
            return;
        };
        let ledger = self.board.ledger();
        let proven = matches!(ledger.stop_protection(&change.run), Ok(Some(stop)) if stop.proven_at_ms.is_some());
        if !proven || self.start_blocked(key).is_some() {
            let said = {
                let mut slots = self.slots();
                let slot = slots.entry(key).or_default();
                let said = slot.start_error.as_deref() == Some(STOP_NOT_CONFIRMED);
                slot.start_error = Some(STOP_NOT_CONFIRMED.to_owned());
                slot.ended_unread = false;
                said
            };
            if !said {
                self.announce(key.member);
            }
            return;
        }
        let member = ledger.member(key.member).ok().flatten();
        let conversation = ledger.conversation_of(key.member, None).ok().flatten();
        let free = {
            let mut slots = self.slots();
            let slot = slots.entry(key).or_default();
            slot.changing = None;
            if slot.start_error.as_deref() == Some(STOP_NOT_CONFIRMED) {
                slot.start_error = None;
            }
            slot.live.is_none()
                && !slot.op_spent
                && slot.link_stop_since.is_none()
                && slot.link_restart.is_none()
                && !slot.link_start_owed
        };
        let member = member.filter(|member| {
            free && !member.stopped
                && !member.left
                && member.standing()
                && !self.is_member_paused(member)
                && !self.closing.load(std::sync::atomic::Ordering::SeqCst)
                && conversation.is_some()
                && conversation == change.conversation
                && conversation.as_ref().is_some_and(|(on, _)| *on == member.harness)
                && matches!(ledger.switch_of(member.id), Ok(None))
        });
        if let Some(member) = member {
            self.start_pane_with(&member, key, None, pre_conv);
            self.wake.notify_one();
        }
        self.announce(key.member);
    }

    #[cfg(test)]
    pub(super) fn start_as_new(self: &Arc<Self>, key: PaneKey) {
        self.start_as_new_at(key, self.uptime_ms());
    }

    pub(super) fn start_as_new_at(self: &Arc<Self>, key: PaneKey, now: UptimeMs) {
        // Not waited for: whoever holds the turn may be changing this member, and the next
        // pass comes in a moment.
        let Some(_turn) = self.turn_if_free() else { return };
        // A manual start may have come between the pass's first look and this turn.
        if self.waits_to_start(key, now) {
            return;
        }
        if key.task.is_none() && !matches!(self.board.ledger().switch_of(key.member), Ok(None)) {
            return;
        }
        let wanted = self
            .slots()
            .get_mut(&key)
            .filter(|slot| {
                slot.start_blocked().is_none()
                    && !slot.ends_unconfirmed
                    && !slot.switching()
                    && slot.link_restart.is_none()
                    && !slot.link_incident.is_some_and(|incident| incident.relaunched)
            })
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

    #[cfg(all(test, unix))]
    pub(super) fn start_for(self: &Arc<Self>, key: PaneKey) {
        self.start_for_at(key, self.uptime_ms());
    }

    /// Starts a terminal that has something to read and no pane running. This is a change of
    /// the board, made with the board's turn held from the look to the terminal being the
    /// member's: a task is never accepted in between. Leftover cleanup runs before taking
    /// `self.turn` so waiting on stubborn earlier processes never stalls concurrent board calls.
    ///
    /// A terminal the board ended for its lost board link is started once, where its end was
    /// just confirmed ([`TerminalSlot::link_start_owed`]) and everything that let it be ended is
    /// looked at again and still holds. If anything does not, that start is not made later
    /// either: it is the person's.
    pub(super) fn start_for_at(self: &Arc<Self>, key: PaneKey, now: UptimeMs) {
        self.start_for_with_cleanup(key, now, || self.see_to_what_was_left(key.member).unwrap_or_default());
    }

    pub(super) fn start_for_with_cleanup(
        self: &Arc<Self>,
        key: PaneKey,
        now: UptimeMs,
        cleanup: impl FnOnce() -> SeenTo,
    ) {
        // Only start_as_new_at may retry a failed resume, even when there is unread mail.
        let needs_fresh_start = || self.slots().get(&key).is_some_and(|slot| slot.start_as_new);
        let can_start = || -> Option<(Member, Option<i64>)> {
            let recovery = {
                let slots = self.slots();
                let slot = slots.get(&key);
                if slot.is_some_and(|slot| slot.live.is_some() || matches!(slot.link_restart, Some(LinkRestart::Held)))
                {
                    return None;
                }
                let recovers = slot.filter(|slot| {
                    slot.link_incident.is_some_and(|now| now.relaunched || now.restart_failed.is_some())
                });
                match recovers {
                    Some(slot) if slot.link_start_owed && slot.free_to_recover() => Some(slot.restart_run()?),
                    Some(_) => return None,
                    None => None,
                }
            };
            self.next_unread(key)?;
            let member = self.board.ledger().member(key.member).ok().flatten()?;
            (self.has_place_for(&member, key)
                && self.may_start(&member, key, For::Board)
                && (recovery.is_none() || self.may_recover(&member, key)))
            .then(|| (self.member_at(&member, key), recovery))
        };
        // Claim start eligibility under a quick `self.turn.try_lock()` first so we NEVER race
        // with `ProjectResume` / `MemberStart` (which hold `self.turn` while starting members),
        // then drop `self.turn` during `see_to_what_was_left` so slow leftover cleanup never
        // stalls concurrent board calls (`ARCH-09`).
        let recovery = {
            let Some(_turn) = self.turn_if_free() else { return };
            if needs_fresh_start() {
                return;
            }
            let Some((_, recovery)) = can_start() else {
                self.slots().get_mut(&key).and_then(TerminalSlot::decide_restart);
                return;
            };
            recovery
        };
        // Clean up leftovers and check record existence OUTSIDE `self.turn` (`ARCH-09`, rules T1–T5).
        let seen_to = cleanup();
        let pre_conv = self.check_conversation_off_turn(key).unwrap_or_default();
        let _turn = self.turn.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // A manual start or failed resume during cleanup defers this start. Leave the restart
        // owed and keep the processes cleanup ended for the next launch below.
        let start = if needs_fresh_start() || self.waits_to_start(key, now) {
            None
        } else {
            let starts = can_start();
            // A different run taken while we were looking gets its own decision.
            let decision = self
                .slots()
                .get_mut(&key)
                .filter(|slot| slot.restart_run() == recovery)
                .and_then(TerminalSlot::decide_restart);
            starts.filter(|(_, current)| *current == recovery).map(|(member, _)| (member, decision))
        };
        if let Some((member, decision)) = start {
            let check = match (recovery, decision) {
                (Some(_), Some(LinkRestart::Taken { prior, .. })) => self.check_restart(&member, key, prior, pre_conv),
                (None, _) => Ok(pre_conv),
                _ => Err(CONVERSATION_CHANGED),
            };
            match check {
                Ok(check) => {
                    self.start_pane_with(&member, key, Some(seen_to), check);
                    return;
                }
                Err(why) => {
                    let mut slots = self.slots();
                    let slot = slots.entry(key).or_default();
                    if let Some(incident) = &mut slot.link_incident {
                        incident.restart_failed = Some(why);
                    }
                    slot.link_restart = Some(LinkRestart::Held);
                    slot.start_error = Some(why.to_owned());
                    slot.ended_unread = false;
                    drop(slots);
                    self.announce(key.member);
                }
            }
        }
        if !seen_to.ended.is_empty() {
            // Preserve any processes we just ended so the next start still tells the agent.
            self.slots().entry(key).or_default().ended_before.extend(seen_to.ended);
        }
    }

    /// Whether a member has work to be started for: a standing seat always, or a taking member while it holds a task.
    pub(super) fn has_place(&self, member: &Member) -> bool {
        if member.standing() {
            return true;
        }
        self.board.ledger().open_task_of(member.id).is_ok_and(|task| task.is_some())
    }

    /// Whether this terminal of a member's has work to be started for: a standing seat's own
    /// terminal always, a task's terminal while its member holds the task.
    pub(super) fn has_place_for(&self, member: &Member, key: PaneKey) -> bool {
        if member.standing() {
            return key.task.is_none();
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
    /// a Counsel's own; one beside it for each task's (`w1.T-7`), so that two terminals of a
    /// member never write over each other's.
    pub(super) fn launch_dir(&self, project: &Project, member: &Member, key: PaneKey) -> PathBuf {
        let name = match key.task {
            Some(task) => format!("{}.{}", member.name, cf_proto::board::task_label(task)),
            None => member.name.clone(),
        };
        self.cfg.launches_root.join(&project.slug).join(name)
    }

    /// Where a terminal's launch writes its own files as it starts on `kept`, the conversation it
    /// takes up (none for a new one): [`Self::launch_dir`], but for agy taking up a conversation an
    /// earlier task began. agy keeps the folder of its role rule (`--add-dir <launch_dir>/role`)
    /// in its saved conversation as a workspace it starts commands in; the earlier task's
    /// launch folder is deleted as that task ends, and every command of a later task that took
    /// the conversation up (`--after`) found no such directory. So such a task is started in the
    /// launch folder of the first task of its `--after` chain that had the same conversation
    /// (each walked once), made again as it starts. Its own folder where another terminal uses
    /// that one ([`LivePane::launch_dir`], [`TerminalSlot::launching_dir`]).
    pub(super) fn launch_dir_for_start(
        &self,
        project: &Project,
        member: &Member,
        key: PaneKey,
        kept: Option<&str>,
    ) -> PathBuf {
        let own = self.launch_dir(project, member, key);
        let (Some(task_id), Some(name)) = (key.task, kept) else {
            return own;
        };
        if member.harness != Harness::id(&cf_harness::Agy) {
            return own;
        }
        // The ledger first, then `slots()`: never the ledger with `slots()` held.
        let ledger = self.board.ledger();
        let shares = |task: i64| {
            ledger.earlier_conversation_for_task(member.id, task, &member.harness).ok().flatten().as_deref()
                == Some(name)
                || ledger
                    .conversation_of(member.id, Some(task))
                    .ok()
                    .flatten()
                    .is_some_and(|(on, was)| on == member.harness && was == name)
        };
        let mut root_id = task_id;
        let mut walked = HashSet::from([task_id]);
        while let Some(prev_id) = ledger.task(root_id).ok().flatten().and_then(|task| task.continue_from_task_id) {
            if !walked.insert(prev_id) || !shares(prev_id) {
                break;
            }
            root_id = prev_id;
        }
        if root_id == task_id {
            return own;
        }
        let candidate = self.launch_dir(project, member, PaneKey { member: member.id, task: Some(root_id) });
        let taken = self.slots().iter().any(|(k, slot)| {
            *k != key
                && (slot.launching_dir.as_deref() == Some(candidate.as_path())
                    || slot.live.as_ref().is_some_and(|live| live.launch_dir == candidate))
        });
        if taken {
            own
        } else {
            candidate
        }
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
        self.start_pane_as(member, key, pre_seen, pre_conv, None);
    }

    /// [`Self::start_pane_with`]; with `held`, the start of a held task's explicit relaunch
    /// ([`Self::held_start_allowed`]), let past that task's hold only while it is still the one read
    /// for it (`QM-06`).
    pub(super) fn start_pane_as(
        self: &Arc<Self>,
        member: &Member,
        key: PaneKey,
        pre_seen: Option<SeenTo>,
        pre_conv: ConvCheck,
        held: Option<&cf_ledger::RetryAttempt>,
    ) {
        let member = &self.member_at(member, key);
        let may_start = match held {
            Some(hold) => self.held_start_allowed(key, hold),
            None => self.may_start(member, key, For::Board),
        };
        if !may_start || self.slots().get(&key).is_some_and(|slot| slot.link_restart.is_some()) {
            return;
        }
        // A Chief or a Counsel taking its conversation up keeps the model the person picked in its
        // terminal (the harness's own /model), as ConsensFlow 3 does.
        let own = held.is_none().then(|| self.own_model_at_reopen(member, &pre_conv)).flatten();
        let member = own.as_ref().unwrap_or(member);
        // Taken before the start, so that what its record held before is never replayed.
        let record_status_seed = self.record_status_seed(member, key);
        let started = self.try_start(member, key, pre_seen, &pre_conv);
        // Recover any unacted message read right before a host crash / restart (`CutBy::Host`)
        // and consume `turns_under_way` atomically before locking `slots` (maintains strict
        // `ledger -> slots()` lock order and ensures `cut_turn_at_start` is visible before the
        // terminal's first inbox call, `REL-04`).
        let mut wake_requeued = false;
        let cut_turn_notice = if started.is_ok() {
            match recover_cut_turn(&self.board, member.id, key.task) {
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
                slot.rate_limited = false;
                slot.dismissed = None;
                slot.retry_attempt = held.copied();
                slot.start_as_new = false;
                slot.start_error = None;
                slot.told_unread = false;
                // Started on what the member runs on now: a change waiting for rest is in it,
                // and so is one whose terminal was ended for it.
                slot.change_at_rest = false;
                slot.changing = None;
                let mut live = live;
                let mut ended = std::mem::take(&mut slot.ended_before);
                if !ended.is_empty() {
                    ended.append(&mut live.ended_at_start);
                    live.left = said_line(&ended, &live.others_at_start);
                    live.ended_at_start = ended;
                }
                live.cut_turn_at_start = slot.cut_turn_before.take().or(cut_turn_notice);
                // A session its agent's call (or its harness's hook) named while the pane was
                // being started is this pane's: told to it here, and written down below, before
                // its watch begins; the new one it was started on, still to be written down once
                // its harness has got as far as idle, waits for that, as it does when heard later.
                let session_before =
                    slot.session_before.take().and_then(|session| Some((live.session_heard(&session)?, session)));
                // The pane holds its launch folder from here, in this same lock: not a moment
                // without one holding it ([`Launching`]).
                if slot.launching_dir.as_deref() == Some(live.launch_dir.as_path()) {
                    slot.launching_dir = None;
                }
                let follow_record = record_status_seed.map(|seed| {
                    (
                        live.started_on.0.clone(),
                        seed,
                        live.launched_at_ms,
                        (live.started_on.1.model.clone(), live.started_on.1.effort.clone()),
                    )
                });
                // A harness whose adapter answers prompts it reads in the log it writes in the
                // launch folder: that log is followed while the pane runs.
                let auto_answered = live.auto_answer_log.clone().and_then(|(log, from)| {
                    let harness = self.harnesses.get(live.started_on.0.as_str()).cloned()?;
                    harness.supports_auto_answer().then(|| (harness, log, from, Arc::clone(&live.auto_answer_suppress)))
                });
                slot.live = Some(live);
                drop(slots);
                // Under the board's turn: nothing on disk is looked at for a session it leaves,
                // which is kept (fail-closed).
                if let Some((heard, session)) = session_before {
                    self.keep_the_agents_session(member, key, heard, &session, &ConvCheck::Unchecked);
                }
                if wake_requeued {
                    self.wake.notify_one();
                }
                self.drop_ended_pane(old);
                self.rt.spawn(Arc::clone(self).watch(key, Arc::clone(&pane)));
                if let Some((harness, log_path, from, suppress)) = auto_answered {
                    self.rt.spawn(Arc::clone(self).watch_auto_answer(
                        key,
                        Arc::clone(&pane),
                        harness,
                        log_path,
                        from,
                        suppress,
                        super::auto_answer::AutoAnswerTiming::default(),
                    ));
                }
                // A harness that sends no status of its own here is followed in its record.
                if let Some((harness, seed, launched_at_ms, runs)) = follow_record {
                    self.rt.spawn(Arc::clone(self).follow_status_in_record(
                        key,
                        pane,
                        harness,
                        seed,
                        launched_at_ms,
                        runs,
                    ));
                }
            }
            Err(why) => {
                let recovers = slot.link_incident.is_some_and(|incident| incident.relaunched);
                tracing::warn!(
                    member_id = member.id,
                    task_id = key.task,
                    harness = %member.harness,
                    failed_starts = slot.failed_starts + u32::from(!recovers),
                    "member terminal start failed"
                );
                // On one line, whatever the system wrote: a member is shown on one.
                let why = why.split_whitespace().collect::<Vec<_>>().join(" ");
                slot.start_error = Some(why.clone());
                slot.ended_unread = false;
                // The one start again for a lost board link: the person's from here, with
                // nothing counted against the member and its task where it is.
                if let Some(incident) = slot.link_incident.as_mut().filter(|_| recovers) {
                    incident.restart_failed = Some(RESTART_NOT_STARTED);
                    drop(slots);
                    self.announce(member.id);
                    return;
                }
                // Counted like a harness that ended at start: not tried over and over.
                slot.failed_starts += 1;
            }
        }
    }

    pub(super) fn previous_conversation(&self, key: PaneKey) -> Option<PreviousConversation> {
        let ledger = self.board.ledger();
        let member = self.member_at(&ledger.member(key.member).ok()??, key);
        if ledger.conversation_of(key.member, key.task).ok()?.is_some_and(|(on, _)| on != member.harness) {
            return None;
        }
        let candidate = self.candidate_conversation(&member, key.task).ok()?;
        let began_at_ms = ledger.conversation_began(key.member, key.task).ok()?;
        Some(PreviousConversation { harness: member.harness, candidate, began_at_ms })
    }

    fn check_restart(
        &self,
        member: &Member,
        key: PaneKey,
        prior: Option<PreviousConversation>,
        checked: ConvCheck,
    ) -> Result<ConvCheck, &'static str> {
        let prior = prior.ok_or(CONVERSATION_CHANGED)?;
        if self.previous_conversation(key).as_ref() != Some(&prior) {
            return Err(CONVERSATION_CHANGED);
        }
        // A same-harness change during the record lookup can leave the ledger
        // untouched but make try_start defer to the arguments. Even an unnamed
        // recovery must not let those arguments choose another conversation. A
        // task with a conversation of its own is started without them (`member_at`).
        let harness = self.harnesses.get(member.harness.as_str()).ok_or(CONVERSATION_CHANGED)?;
        if harness.names_a_conversation(&member.args) {
            return Err(CONVERSATION_OVERRIDE);
        }
        match (&prior.candidate, checked) {
            (Some((name, _)), ConvCheck::Checked(checked, exists)) if *name == checked => {
                if !exists {
                    return Err(RECORD_MISSING);
                }
            }
            (Some((_, None)), ConvCheck::Imported(check)) => {
                let ledger = self.board.ledger();
                let project = ledger.project(member.project_id).ok().flatten().ok_or(CONVERSATION_CHANGED)?;
                check.validate(ledger, member, Path::new(&project.dir))?;
                return Ok(ConvCheck::Imported(check));
            }
            (None, ConvCheck::Unchecked) => {}
            _ => return Err(CONVERSATION_CHANGED),
        }
        Ok(ConvCheck::Recover(prior.candidate))
    }

    /// Reads the candidate conversation `(name, from_after_task_id)` for `(member, of_task)`
    /// without mutating the ledger or touching the filesystem.
    pub(super) fn candidate_conversation(
        &self,
        member: &Member,
        of_task: Option<i64>,
    ) -> Result<Option<(String, Option<i64>)>, String> {
        let ledger = self.board.ledger();
        let task = of_task.map(|tid| ledger.task(tid)).transpose().map_err(|e| e.to_string())?.flatten();
        let is_blind = task.as_ref().is_some_and(|t| t.blind == Some(true));
        if let Some(name) = ledger
            .conversation_of(member.id, of_task)
            .map_err(|e| e.to_string())?
            .filter(|(on, _)| *on == member.harness)
            .map(|(_, name)| name)
        {
            // Persisted `--blind` (`B2` / T-1500): ONLY allow `TakeUp` when the stored
            // conversation matches a host-created fresh session for this exact `(member, task)`.
            if is_blind {
                let Some(tid) = of_task else { return Ok(None) };
                let ok = ledger
                    .blind_session_matches(member.project_id, member.id, tid, &member.harness, &name)
                    .map_err(|e| e.to_string())?;
                return Ok(ok.then_some((name, None)));
            }
            return Ok(Some((name, None)));
        }
        if !is_blind {
            if let Some(prev_id) = task.and_then(|t| t.continue_from_task_id) {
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
    pub(super) fn check_conversation_off_turn(&self, key: PaneKey) -> Option<ConvCheck> {
        let ledger = self.board.ledger();
        let member = self.member_at(&ledger.member(key.member).ok().flatten()?, key);
        if key.task.is_none() {
            if let Some(session) = ledger.external_session_get(member.id).ok()? {
                return self.check_import_off_turn(&member, session).map(|check| ConvCheck::Imported(Box::new(check)));
            }
        }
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
        let exists = can_take_up(harness.as_ref(), &folders.place(&cwd, Some(&launch_dir)), &name);
        Some(ConvCheck::Checked(name, exists))
    }

    /// Prefetches on-disk conversation record existence outside `self.turn` for board calls that
    /// launch existing terminals (`ProjectResume`, `MemberStart`), or switch one off its
    /// conversation (`MemberSwitch`).
    pub(super) fn prefetch_conversations(
        &self,
        caller: &Caller,
        project: Option<&str>,
        call: &BoardCall,
    ) -> HashMap<PaneKey, ConvCheck> {
        let mut out = HashMap::new();
        let Ok(proj) = self.project_for(caller, project) else {
            return out;
        };
        let ledger = self.board.ledger();
        let keys: Vec<PaneKey> = match call {
            BoardCall::ProjectRetryQuota if matches!(caller, Caller::Person) => ledger
                .member_blocks_in_project(proj.id)
                .unwrap_or_default()
                .iter()
                .filter_map(|block| self.retry_candidate(block).ok().flatten())
                .collect(),
            BoardCall::MemberRetry { name, .. } if matches!(caller, Caller::Person) => ledger
                .member_by_name(proj.id, name)
                .ok()
                .flatten()
                .and_then(|member| ledger.member_block(member.id).ok().flatten())
                .and_then(|block| self.retry_candidate(&block).ok().flatten())
                .into_iter()
                .collect(),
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
            BoardCall::MemberSwitch { name, .. } | BoardCall::MemberSwitchNow { name } => ledger
                .member_by_name(proj.id, name)
                .ok()
                .flatten()
                .map(|m| vec![PaneKey::own(m.id)])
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
    /// lookups under `self.turn`). A missing record starts fresh with zero note, keeping any
    /// copied conversation of a standing seat in History. So does one that ran on another model or
    /// effort than the member does now, where its harness goes on with those it began with.
    pub(super) fn conversation_to_take_up(
        &self,
        project: &Project,
        member: &Member,
        of_task: Option<i64>,
        cwd: &Path,
        harness: &dyn cf_harness::Harness,
        pre_checked: &ConvCheck,
    ) -> Result<Option<TakeUp>, String> {
        let ledger = self.board.ledger();
        let is_blind = of_task
            .map(|tid| ledger.task(tid).map(|t| t.is_some_and(|t| t.blind == Some(true))))
            .transpose()
            .map_err(|e| e.to_string())?
            .unwrap_or(false);
        // Persisted `--blind` (`B2` / T-1500): on recovery (`ConvCheck::Recover`), NEVER resume
        // a recovered session — always force `Conversation::New`.
        if is_blind && matches!(pre_checked, ConvCheck::Recover(_)) {
            return Ok(None);
        }
        let imported =
            if of_task.is_none() { ledger.external_session_get(member.id).map_err(|e| e.to_string())? } else { None };
        let candidate = if let Some(session) = &imported {
            let ConvCheck::Imported(check) = pre_checked else {
                return Err("Cannot resume imported session without a current check. Retry the start.".into());
            };
            check.validate(ledger, member, cwd).map_err(|why| format!("Cannot resume imported session. {why}"))?;
            Some((session.session_id.clone(), None))
        } else {
            match pre_checked {
                ConvCheck::Imported(_) => return Err(CONVERSATION_CHANGED.into()),
                ConvCheck::ForceNew => None,
                ConvCheck::Recover(prior) => prior.clone(),
                _ => self.candidate_conversation(member, of_task)?,
            }
        };
        let Some((name, prev_task)) = candidate else {
            return Ok(None);
        };
        if ledger.imported_elsewhere(member.id, &member.harness, &name).map_err(|e| e.to_string())? {
            return Err(CONVERSATION_CHANGED.into());
        }
        if is_blind {
            let Some(tid) = of_task else { return Ok(None) };
            if prev_task.is_some()
                || !ledger
                    .blind_session_matches(project.id, member.id, tid, &member.harness, &name)
                    .map_err(|e| e.to_string())?
            {
                return Ok(None);
            }
        }
        let exists = imported.is_some()
            || match pre_checked {
                ConvCheck::Recover(_) => true,
                ConvCheck::Checked(checked, ok) if *checked == name => *ok,
                _ => crate::history::Folders::of(&self.cfg.env).is_none_or(|f| {
                    let record_key = PaneKey { member: member.id, task: prev_task.or(of_task) };
                    let record_dir = self.launch_dir(project, member, record_key);
                    can_take_up(harness, &f.place(cwd, Some(&record_dir)), &name)
                }),
            };
        let runs = self.runs_on(member);
        let keeps_its_model = harness.keeps_first_model_when_taken_up();
        if let Some(prev_id) = prev_task {
            // Defense-in-depth (`B2`): a blind task never adopts an earlier task's archived conversation.
            if let Some(tid) = of_task {
                if ledger.task(tid).map_err(|e| e.to_string())?.is_some_and(|t| t.blind == Some(true)) {
                    return Ok(None);
                }
            }
            if !exists {
                return Ok(None);
            }
            let ran_on =
                ledger.earlier_conversation_ran_on(member.id, prev_id, &member.harness).map_err(|e| e.to_string())?;
            if keeps_its_model && ran_on.is_some_and(|(model, effort)| !runs.is_on(model.as_deref(), effort.as_deref()))
            {
                return Ok(None);
            }
            ledger
                .conversation_set(member.id, of_task, &member.harness, &name, self.board.now())
                .map_err(|e| e.to_string())?;
        }
        let began_at_ms = ledger.conversation_began(member.id, of_task).map_err(|e| e.to_string())?;
        let mut take_up = TakeUp { name, began_at_ms, model: None, effort: None };
        // A task begun is on what it began on ([`Self::member_at`]).
        let mut on_another_model = false;
        if of_task.is_none() {
            let launched = ledger.conversation_launched_on(member.id, None).map_err(|e| e.to_string())?;
            on_another_model = keeps_its_model
                && launched.as_ref().is_some_and(|last| !runs.is_on(last.model.as_deref(), last.effort.as_deref()));
            let (model, effort) = match launched {
                Some(last) => (last.model, last.effort),
                None => (runs.model.clone(), runs.effort),
            };
            take_up.model = if model == runs.model { runs.model_name.or(model) } else { model };
            take_up.effort = effort;
        }
        if !exists || on_another_model {
            let key = PaneKey { member: member.id, task: of_task };
            take_up.retire(self, key, &member.harness, None).map_err(|e| e.to_string())?;
            return Ok(None);
        }
        Ok(Some(take_up))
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
        // Also where the arguments were set before another board came to the folder.
        self.check_latest_in_shared_folder(&project.dir, Some(project.id), &member.harness, &member.args)?;
        // Persisted `--blind` (`B2`): refuse to start a blind task if the member's own harness
        // arguments explicitly name/resume a conversation.
        let is_blind_task = key
            .task
            .map(|tid| ledger.task(tid).map(|t| t.is_some_and(|t| t.blind == Some(true))))
            .transpose()
            .map_err(|e| e.to_string())?
            .unwrap_or(false);
        if is_blind_task && harness.names_a_conversation(&member.args) {
            return Err(format!(
                "cannot start blind task on @{}: its harness arguments specify a conversation or resume flag",
                member.name
            ));
        }

        // As the harness itself will resolve it: a folder trusted for the launch is named so.
        let cwd = cf_base::paths::canonical(&place).unwrap_or_else(|_| place.clone());
        // The conversation it comes back to: its own for a member that outlives its tasks (the
        // Chief or Counsel), its task's for a worker's terminal of that task.
        // For `--after <T-prev>` (`A2-04`), if T-k has no pointer yet, look up T-prev's archived
        // row in `earlier_conversations` for the same `(member, harness)` and persist it onto T-k
        // before launching so chained `--after` tasks need no chain walk.
        let of_task = key.task;
        let fresh = Uuid::new_v4().to_string();
        let imported =
            if of_task.is_none() { ledger.external_session_get(member.id).map_err(|e| e.to_string())? } else { None };
        let kept = if imported.is_none() && harness.names_a_conversation(&member.args) {
            None
        } else {
            self.conversation_to_take_up(&project, member, of_task, &cwd, harness.as_ref(), pre_checked)?
        };
        // Known once the conversation it takes up is: an agy one an earlier task began is taken
        // up in that task's launch folder.
        let launch_dir = self.launch_dir_for_start(&project, member, key, kept.as_ref().map(|old| old.name.as_str()));
        let conversation = if let Some(session) = &imported {
            let name = &kept
                .as_ref()
                .filter(|old| old.name == session.session_id)
                .ok_or("cannot resume imported session")?
                .name;
            Some(if member.harness == "pi" {
                Conversation::TakeUpFile { name, path: session.locator.as_deref().ok_or("missing Pi session locator")? }
            } else {
                Conversation::TakeUp { name }
            })
        } else if harness.names_a_conversation(&member.args) {
            None
        } else {
            Some(match &kept {
                Some(old) => Conversation::TakeUp { name: &old.name },
                None => Conversation::New { name: &fresh },
            })
        };
        let runs = self.runs_on(member);
        // Its own arguments as they are kept, but for what the adapter sets itself (`m-3434`).
        let own_args = harness.drop_fixed(&runs.args);
        // The person's own settings, for a harness whose launch carries them along, and the
        // file its harness reads for every session, for one whose launch does not say over what
        // that says: read now, never written. A file the member's own arguments name is the
        // harness's, from `cwd`.
        let folders = crate::history::Folders::of(&self.cfg.env);
        let own = cf_harness::OwnRead::of(
            folders
                .as_ref()
                .and_then(|folders| harness.own_settings(&folders.host_env(), &own_args))
                .map(|path| cwd.join(path))
                .as_deref(),
        );
        let claude =
            (member.harness == "claude").then(|| quota::ClaudeLayers::read(&self.cfg.env, Some(&cwd), &member.args));
        let global = cf_harness::OwnRead::of(
            folders
                .as_ref()
                .filter(|_| claude.is_none())
                .and_then(|folders| harness.global_settings(&folders.host_env()))
                .as_deref(),
        );
        // Resolve the harness executable BEFORE calling `harness.launch` so launcher wrappers
        // (such as Muse Code's `muse.cmd` -> `muse-bin-<version>.exe`) resolve to their pinned
        // native binary and remaining Windows `.cmd`/`.bat` batch shims are detected up front
        // (`A2-05`, `#14`): Codex omits its multi-KB CLI brief under a batch shim and returns
        // `briefed: false` for safe first-inbox delivery, which an imported session is refused.
        let meta_program = harness.meta().program;
        let found_program = (!meta_program.is_empty()).then(|| find_program(&self.cfg.env, meta_program)).flatten();
        let pre_resolved = found_program.clone().map(|p| harness.resolve_executable(p));
        let via_batch_shim = pre_resolved.as_ref().is_some_and(|p| p.as_deref().is_ok_and(cf_harness::is_batch_shim));
        // Compute capability launch plan BEFORE building `agent_env`, `mcp`, and role brief so
        // `CF4_BROWSER_USE` and the `browser` command match the exact effective browser mode.
        let cap_settings = ledger.host_capabilities().unwrap_or_default();
        let cap_scan = folders
            .as_ref()
            .map(|f| cf_harness::capabilities::scan_harness_config(harness.id(), &f.host_env(), Some(&cwd)))
            .unwrap_or_else(|| cf_harness::capabilities::HarnessConfigScan::empty(harness.id()));
        let cap_fp = crate::capabilities::harness_cache_fingerprint(&cap_scan, found_program.as_deref());
        let cap_browser_probe = self.browser.probe_in_env(&self.cfg.env);
        let cap_runtime_fp = self.browser.runtime_fingerprint_in_env(&self.cfg.env);
        let cap_engine_key = crate::capabilities::browser_engine_state_key(&cap_browser_probe, &cap_runtime_fp);
        let cached_verify = self.verified_capabilities_get().filter(|cache| {
            cache.revision == cap_settings.revision
                && cache.browser_engine_state == cap_engine_key
                && cache.per_harness_fingerprints.get(harness.id()).is_some_and(|fp| fp == &cap_fp)
        });
        let cap_surface = cached_verify.as_ref().and_then(|cache| cache.probe_outcomes.get(harness.id()).cloned());
        let (cap_engine, cap_desktop) = match cached_verify.as_ref().and_then(|cache| cache.browser_self_test.as_ref())
        {
            Some(self_test_probe) => crate::capabilities::launch_engine_and_desktop(
                std::env::consts::OS,
                &self.cfg.env,
                self.desktop.as_ref(),
                self_test_probe,
                self_test_probe.available,
            ),
            None => crate::capabilities::launch_engine_and_desktop(
                std::env::consts::OS,
                &self.cfg.env,
                self.desktop.as_ref(),
                &cap_browser_probe,
                false,
            ),
        };
        let cap_machine = cf_harness::capabilities::MachineFacts {
            os: std::env::consts::OS.to_owned(),
            arch: std::env::consts::ARCH.to_owned(),
            desktop: cap_desktop,
            harness_installed: true,
            machine_label: format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
            launch_dir_has_percent: cf_harness::agy::hook_path_unsupported(&launch_dir, cfg!(windows)),
        };
        let cap_plan = cf_harness::capabilities::plan_member_launch_capabilities(
            harness.id(),
            cap_settings,
            &cap_scan,
            &own_args,
            Some(&cwd),
            &cap_machine,
            &cap_engine,
            cap_surface.as_ref(),
        );

        let socket = self.socket_path.to_string_lossy().into_owned();
        let cf4_dir = self.cfg.cf4.parent().unwrap_or(Path::new("/"));
        let path = cf_base::paths::with_first(cf4_dir, Some(&crate::found::programs_path(&self.cfg.env)));
        let role_in = self.role_in(member, Some(key));
        let role = role_in.word();
        let seat = text::BriefRole::of(member, role_in);
        let (supports_mcp, linked) = board_channels(harness.as_ref());
        // Which of the board's interfaces this terminal gets, for `cf4` to word what it says.
        let channel = if supports_mcp { "mcp" } else { "cli" };
        let browser_enabled = cap_plan.launch.browser_effective == cf_proto::HarnessEffectiveIntegration::ConsensFlow;
        let computer_enabled = cap_plan.launch.computer_effective == cf_proto::HarnessEffectiveIntegration::ConsensFlow;
        // Issue an opaque revocable per-run grant (`ARCH-02`) bound to `(member.id, key.task, gen)`
        // so a worker terminal can neither forge a sibling task's pass nor call the board after
        // its terminal is accepted, stopped, or failed over.
        let run_gen = self.run_gen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let grant = format!("{GRANT_PREFIX}{}", Uuid::new_v4());
        let grant_now = self.board.now();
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
            ("CF4_CHANNEL".to_owned(), channel.to_owned()),
            ("PATH".to_owned(), path.to_string_lossy().into_owned()),
        ];
        if let Some(task) = key.task {
            // Informational task number for scripts/diagnostics; never trusted for auth.
            agent_env.push(("CF4_TASK".to_owned(), task.to_string()));
        }
        if browser_enabled {
            agent_env.push(("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned()));
        }
        if computer_enabled {
            agent_env.push(("CF4_COMPUTER_USE".to_owned(), "consensflow".to_owned()));
        }
        // The person's own settings for each launch, which its adapter adds the member's model and effort
        // to: what it sets takes the place of what the terminal inherits.
        if harness.id() == "grok" {
            let own = self.cfg.env.text("GROK_CONFIG").map(|config| ("GROK_CONFIG".to_owned(), config.to_owned()));
            agent_env.extend(own);
        }
        // A Counsel's place in the Consensus Group, which decides the tools `cf4` offers it.
        let consensus_env = seat.consensus_word().map(|place| (CONSENSUS_ENV.to_owned(), place.to_owned()));
        agent_env.extend(consensus_env.clone());
        // A harness that opts in starts the board's MCP server in member mode, and its run is
        // held as unproven until that server shows it reaches the board. The run's grant reaches
        // it in its environment, as for every other harness, and never in its arguments.
        let mcp_args: &[&str] = if linked { &["mcp", "member"] } else { &["mcp"] };
        let mut mcp_env = vec![
            ("CF4_SOCKET".to_owned(), socket),
            ("CF4_MEMBER".to_owned(), grant.clone()),
            ("CF4_ROLE".to_owned(), role.to_owned()),
            ("CF4_CHANNEL".to_owned(), "mcp".to_owned()),
        ];
        if browser_enabled {
            mcp_env.push(("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned()));
        }
        if computer_enabled {
            mcp_env.push(("CF4_COMPUTER_USE".to_owned(), "consensflow".to_owned()));
        }
        mcp_env.extend(consensus_env);
        let mcp = McpServer {
            name: "cf-board".to_owned(),
            command: self.cfg.cf4.to_string_lossy().into_owned(),
            args: mcp_args.iter().map(|&arg| arg.to_owned()).collect(),
            env: mcp_env,
        };
        let brief = self.brief(
            member,
            brief::BriefOptions {
                role: role_in,
                channel: channel_of(supports_mcp),
                browser_enabled,
                computer_enabled,
                blind_task: is_blind_task,
            },
        );
        let mut role_brief = brief.whole();
        if imported.is_some() {
            role_brief.push_str("\n\nCurrent team");
            for (name, role) in self.roster_of(project.id, member) {
                role_brief.push_str(&format!("\n@{name} ({role})"));
            }
        }
        // A Chief or Counsel is started on its role where the launch cannot tell it otherwise. A
        // task's terminal has its task to read, and its role comes with it.
        let standing_terminal = member.standing() && key.task.is_none();
        let role_boot = (standing_terminal && kept.is_none()).then(|| text::role_boot(supports_mcp));
        let reminder_standing = ledger
            .reminder_of(member.id, key.task)
            .map_err(|e| format!("failed to check standing reminder: {e}"))?
            .is_some();
        // Nothing holds its line back but what would hold back one typed there: a reminder not
        // answered yet, or its member at work in another of its terminals.
        let waiting = (!reminder_standing && matches!(self.sibling_owns_turn(key), Ok(false)))
            .then(|| self.next_unread(key))
            .flatten()
            .map(|_| text::pointer(supports_mcp));
        // Asked of the very program the launch starts, and only where its adapter wants to know.
        let version = || {
            let program = pre_resolved.as_ref()?.as_ref().ok()?;
            crate::readiness::version_said(&self.cfg.env, program)
        };
        let accepts = |args: &[&str]| {
            pre_resolved
                .as_ref()
                .and_then(|result| result.as_ref().ok())
                .map_or(cf_harness::ProbeOutcome::Unknown, |program| {
                    crate::readiness::accepts_flags(&self.cfg.env, program, args)
                })
        };
        let launch = MemberLaunch {
            conversation,
            native_memory_enabled: !is_blind_task && self.native_memory_enabled(),
            model: runs.model.as_deref(),
            effort: runs.effort.as_deref(),
            args: &own_args,
            cwd: &cwd,
            launch_dir: &launch_dir,
            cf4: &self.cfg.cf4,
            agent_env: &agent_env,
            mcp: Some(&mcp),
            role_brief: &role_brief,
            board_only_ask: role_in.asks_on_board_only(),
            own_settings: own.as_own(),
            global_settings: claude.as_ref().map_or(&global, |layers| &layers.status).as_own(),
            via_batch_shim,
            // A Chief's or a Counsel's own terminal is told what changed of its team
            // before each turn, where its harness has a hook for it (`BCC-05`).
            pre_turn: standing_terminal,
            role_boot,
            waiting,
        };
        let mut spec = harness.launch_on_installed(&launch, &cap_plan.launch, &version, &accepts);
        let launch_warning = harness.launch_warning(&launch);
        if imported.is_some() && spec.conversation == Named::NotKept {
            warn_err("revoke_unresumable_import", ledger.run_grant_revoke_token(&grant, self.board.now()));
            return Err("this harness cannot resume the imported session with these arguments".into());
        }
        if imported.is_some() && !spec.briefed {
            warn_err("revoke_unbriefed_import", ledger.run_grant_revoke_token(&grant, self.board.now()));
            return Err(unbriefed_import(member, harness.meta().display_name, launch_warning.as_deref()));
        }
        let launch_profile = claude.and_then(|layers| self.configure_claude_quota(&mut spec, &launch_dir, layers));
        let resolved = if spec.program == meta_program {
            pre_resolved.or_else(|| find_program(&self.cfg.env, &spec.program).map(|p| harness.resolve_executable(p)))
        } else {
            find_program(&self.cfg.env, &spec.program).map(|p| cf_harness::resolve_executable(&spec.program, p))
        };
        let program = match resolved {
            Some(Ok(program)) => program,
            Some(Err(why)) => {
                warn_err("revoke_grant_refused_program", ledger.run_grant_revoke_token(&grant, self.board.now()));
                return Err(why);
            }
            None => {
                warn_err("revoke_grant_missing_program", ledger.run_grant_revoke_token(&grant, self.board.now()));
                return Err(format!("{} is not installed", spec.program));
            }
        };
        // The launch's own files, written fresh each time, its owner's alone (a copy of the
        // person's settings may be among them). A file may be in a folder of the launch
        // folder's (agy's role rule is). In use from here until its pane is in its slot, or
        // the start failed: no cleanup deletes it meanwhile.
        let launching = Launching::new(self, key, &launch_dir);
        if let Err(err) = std::fs::remove_dir_all(&launch_dir) {
            if err.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(op = "remove_launch_dir", error = %err, "board side-effect failed");
            }
        }
        if let Err(e) = crate::launch_files::make_folder(&launch_dir) {
            warn_err("revoke_grant_make_folder", ledger.run_grant_revoke_token(&grant, self.board.now()));
            return Err(format!("its launch folder could not be made: {e}"));
        }
        // A copy in it is this launch's from here: the end of an earlier terminal deletes none of it.
        self.programs().settings_copies.retain(|_, copy| !copy.is_in(&launch_dir));
        let settings_copy = crate::launch_files::SettingsCopy::among(&spec.files, &**harness, &launch_dir);
        for file in &spec.files {
            // One outside the launch folder (Grok Build's hooks) may be being read by another terminal.
            if std::fs::read(&file.path).is_ok_and(|there| there == file.contents.as_bytes()) {
                continue;
            }
            if let Err(e) = crate::launch_files::write_file(&file.path, &file.contents) {
                warn_err("revoke_grant_write_file", ledger.run_grant_revoke_token(&grant, self.board.now()));
                return Err(format!("{} could not be written: {e}", file.path.display()));
            }
        }

        let starts_on_a_line = [role_boot, waiting].into_iter().flatten().any(|line| spec.starts_on(line));
        let instructed = harness.instructs_role(&spec, &role_brief);
        let config = pane_config_for_launch(
            program.to_string_lossy().into_owned(),
            cwd.to_string_lossy().into_owned(),
            &self.cfg.env,
            spec.args,
            spec.env,
            browser_enabled,
            computer_enabled,
        );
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
        // Where its adapter answers prompts it reads in its harness's log: that log, and how much
        // of it is there before the pane starts, which is not read (`ARCH-13`).
        let auto_answer_log =
            harness.supports_auto_answer().then(|| harness.session_log(&launch_dir)).flatten().map(|log| {
                let from = std::fs::metadata(&log).map(|meta| meta.len()).unwrap_or(0);
                (log, from)
            });
        // Persist this terminal's effective capability snapshot BEFORE spawning the pane so even
        // its very first `BrowserRun`/`BrowserDiagnose` call observes the exact launched mode.
        // Rolled back automatically if `panes.spawn` or finalization returns `Err`.
        let recorded_caps = RecordedCapabilities::record(
            self,
            key,
            LaunchedCapabilities {
                harness: member.harness.clone(),
                revision: cap_settings.revision,
                run_gen,
                effective_browser: cap_plan.launch.browser_effective,
                effective_computer: cap_plan.launch.computer_effective,
                custom_args_browser_fallback: cap_plan.browser_row.reason == "memberCustomArgsConflict",
                custom_args_computer_fallback: cap_plan.computer_row.reason == "memberCustomArgsConflict",
            },
        );
        let mut programs = self.programs();
        let pane_id = match self.panes.spawn(config) {
            Ok(id) => id,
            Err(e) => {
                drop(programs);
                warn_err("revoke_grant_spawn", ledger.run_grant_revoke_token(&grant, self.board.now()));
                return Err(e.to_string());
            }
        };
        let Some(pane) = self.panes.get(&pane_id) else {
            drop(programs);
            warn_err("revoke_grant_gone", ledger.run_grant_revoke_token(&grant, self.board.now()));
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
        programs.settings_copies.extend(settings_copy.map(|copy| (pane_id.clone(), copy)));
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
                        task_id: key.task,
                        left_alone_said: false,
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
        let named = conversation.is_some();
        let took_up = kept.filter(|_| spec.conversation != Named::NotKept);
        // The team this host last told the conversation it takes up, where it does (`BCC-05`): a
        // new conversation, or one no pane here was told the team in, is told it whole.
        let team_told = took_up.as_ref().filter(|_| imported.is_none()).and_then(|took| {
            let slots = self.slots();
            let (name, roster) = slots.get(&key)?.last_team_told.as_ref()?;
            (*name == took.name).then(|| roster.clone())
        });
        // A conversation taken up: what this terminal is started on is written down with it, to
        // tell the person's own /model in it from the board's at the next reopen.
        if took_up.is_some() {
            warn_err(
                "conversation_launched_take_up",
                ledger.conversation_launched(
                    member.id,
                    of_task,
                    runs.model.as_deref(),
                    runs.effort.as_deref(),
                    self.board.now(),
                ),
            );
        }
        // What its session holds of the brief as it starts (`brief::held_at_start`).
        let carried = if instructed { brief.revisions() } else { AckedRevisions::default() };
        // Nothing is known of what a session brought in from outside the board was given.
        let was = match (&took_up, &imported) {
            (None, _) => None,
            (Some(_), Some(_)) => Some(AckedRevisions::default()),
            (Some(_), None) => Some(ledger.conversation_acked(member.id, of_task).unwrap_or_else(|err| {
                warn_err("conversation_acked", Err::<(), _>(err));
                AckedRevisions::default()
            })),
        };
        if let Some(warning) = &launch_warning {
            tracing::warn!(op = "launch_without_hooks", harness = %member.harness, warning, "degraded launch");
        }
        // Said on this terminal's line, which is shown from now: what of it was left alone is
        // not said again at the member's next starts while it runs.
        self.left_alone_said(member.id, &seen_to.left_alone_newly);
        // Started: its slot holds the folder until the pane is put in it, in the same lock
        // ([`Self::start_pane_with`]), and its recorded capabilities stay live with the pane.
        launching.started();
        self.quota.register_launch(key, member, &own, launch_profile);
        recorded_caps.commit();
        let mut telling = Telling::new(way_of(&spec.door), spec.status.settle_ms, self.uptime_ms().as_u64())
            .with_first_turn_within_ms(spec.status.first_turn_within_ms)
            .with_no_screen_commands(harness.no_screen_commands());
        if !harness.may_tell_in_error() {
            telling = telling.never_telling_in_error();
        }
        telling.reminder_unresolved(reminder_standing);
        // A manual Grok resume can open the same picker as a kept conversation. Gate
        // typing on SessionStart without creating a conversation pointer for it.
        let expected_resume_id = if harness.id() == "grok" && !is_blind_task {
            took_up
                .as_ref()
                .map(|old| old.name.clone())
                .or_else(|| cf_harness::grok::resume_id(&own_args).map(str::to_owned))
        } else {
            None
        };
        if expected_resume_id.is_some() {
            telling = telling.waiting_for_its_session(self.uptime_ms().as_u64());
        }
        if starts_on_a_line {
            telling.role_boot_launched(self.uptime_ms().as_u64());
        } else if standing_terminal && !spec.briefed && took_up.is_none() {
            telling.ask_for_role_boot();
        }
        let launched_at_ms = self.wall_now();
        Ok((
            LivePane {
                pane_id,
                grant,
                telling,
                door: spec.door,
                dispatch: None,
                proof_conn: None,
                refusal_check: false,
                refusal_seq: 0,
                error_check: false,
                error_seq: 0,
                acked: brief::held_at_start(harness.as_ref(), carried, was),
                carried,
                rules_of_its_task: brief.rules().filter(|_| !standing_terminal).map(str::to_owned),
                launch_warning,
                team_told,
                offered: None,
                mid_turn_hook_seen: false,
                announced: None,
                has_read: false,
                healthy_turns: 0,
                had_person_input: false,
                called_board: false,
                started_on: (member.harness.clone(), runs),
                seat,
                supports_mcp,
                said_with_its_report: false,
                last_seen_reply: None,
                read_this_turn: None,
                read_before_prompt: None,
                early_read: None,
                submitted_after: None,
                to_keep,
                overdue_kept: false,
                named_by_the_agent: (!is_blind_task && spec.conversation == Named::FromTheAgent && named)
                    .then(|| (of_task, member.harness.clone())),
                session_slot: (!is_blind_task
                    && matches!(spec.conversation, Named::FromTheAgent | Named::AsAsked)
                    && named)
                    .then(|| (of_task, member.harness.clone())),
                session_used: took_up.is_some(),
                named_by_its_record: (!is_blind_task && spec.conversation == Named::FromItsRecord && named)
                    .then(|| (of_task, member.harness.clone())),
                hook_session: HookSession::default(),
                expected_resume_id,
                launched_at_ms,
                launch_dir,
                took_up,
                turn_began_ms: None,
                left: said_line(&seen_to.ended, &seen_to.others),
                ended_at_start: seen_to.ended,
                cut_turn_at_start: None,
                others_at_start: seen_to.others,
                left_alone_newly: seen_to.left_alone_newly,
                told_trust: false,
                blocked_seq: 0,
                blocked_state: None,
                child_turn_active: false,
                child_blocked_seq: 0,
                child_blocked: std::collections::BTreeMap::new(),
                passive_permission_block: spec.status.passive_permission_block,
                passive_taken: None,
                auto_answer_log,
                auto_answer_suppress: Arc::new(std::sync::atomic::AtomicBool::new(false)),
                quota_recover_now: false,
                quota_recover_on_unread: false,
                link: linked.then(|| MemberLink::pending(run_gen, role_in, launched_at_ms)),
                first: FirstAttempt::Unused,
            },
            pane,
        ))
    }
}

/// Outcome of recovering an unacted message read immediately before a host crash or restart
/// (`CutBy::Host`, `REL-04`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum CutTurnRecovery {
    /// No unread message was waiting on this pane, so the cut message, and the notes read together
    /// with it, were marked unread for direct re-delivery once.
    Requeued(i64),
    /// An unread message is already queued on this pane, so the cut message was NOT pushed ahead
    /// of it; instead, a single notice is attached to the terminal's first inbox `standing` block.
    StandingNotice { message_id: i64, notice: String },
}

/// Recovers an unacted message read immediately before a host crash or restart (`CutBy::Host`)
/// and consumes the `turns_under_way` marker atomically so it never loops twice (`REL-04`).
///
/// - When no unread message is waiting on `task`, marks the cut message, and the notes read
///   together with it, unread so the reopened terminal receives them automatically.
/// - When an unread message is already waiting (e.g. a newer message from the person or a worker's
///   `started_again` nudge), keeps FIFO order intact and returns a single deduplicated notice
///   referencing each `m-<n>` to attach to the terminal's first `cf4 inbox` `standing` output.
pub(super) fn recover_cut_turn(
    board: &Board,
    member_id: i64,
    task: Option<i64>,
) -> Result<Option<CutTurnRecovery>, BoardError> {
    let ledger = board.ledger();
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
                    && message_still_needs_turn(board, task, &msg)?
                {
                    // What is brought in this terminal: not a question that waits no more
                    // (`T-378`).
                    let has_unread = match task {
                        Some(tid) => ledger.unread_for_member(member_id)?.iter().any(|m| m.task_id == Some(tid)),
                        None => board.waiting_for(member_id, None)? > 0,
                    };
                    let message_id = msg.id;
                    let read = board.read_together(msg)?;
                    recovery = Some(if has_unread {
                        CutTurnRecovery::StandingNotice { message_id, notice: cut_turn_notice_body(&read) }
                    } else {
                        for message in &read {
                            ledger.mark_unread(message.id)?;
                        }
                        CutTurnRecovery::Requeued(message_id)
                    });
                }
            }
        }
        ledger.turn_ended(member_id)?;
        Ok(recovery)
    })
}

fn cut_turn_notice_body(read: &[cf_ledger::Message]) -> String {
    let label = |msg: &cf_ledger::Message| cf_proto::board::message_label(msg.id);
    let previewed = |msg: &cf_ledger::Message| {
        let preview: String = msg.body.lines().next().unwrap_or_default().trim().chars().take(160).collect();
        if preview.is_empty() {
            label(msg)
        } else {
            format!("{} ({preview:?})", label(msg))
        }
    };
    format!(
        "Your earlier terminal stopped before finishing its turn on {}. \
         Check whether anything from {} still needs your attention.",
        read.iter().map(previewed).collect::<Vec<_>>().join(", "),
        read.iter().map(label).collect::<Vec<_>>().join(", "),
    )
}

fn message_still_needs_turn(
    board: &Board,
    pane_task: Option<i64>,
    msg: &cf_ledger::Message,
) -> Result<bool, BoardError> {
    let ledger = board.ledger();
    if msg.kind == cf_proto::MessageKind::Nudge {
        return Ok(false);
    }
    // A question is brought again only while it waits for its answer: not once answered, nor
    // once its task is over or deleted (`T-378`).
    if msg.kind == cf_proto::MessageKind::Question {
        return board.question_waits(msg);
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
        cf_proto::MessageKind::Result => match msg.task_id {
            Some(tid) => Ok(ledger.task(tid)?.is_some_and(|t| t.state == cf_proto::TaskState::Done)),
            None => Ok(true),
        },
        _ => Ok(true),
    }
}

fn is_env_var(name: &str, target: &str) -> bool {
    if cfg!(windows) {
        name.eq_ignore_ascii_case(target)
    } else {
        name == target
    }
}

fn is_browser_use_env_name(name: &str) -> bool {
    is_env_var(name, "CF4_BROWSER_USE")
}

fn is_computer_use_env_name(name: &str) -> bool {
    is_env_var(name, "CF4_COMPUTER_USE")
}

/// What tells a terminal its member's place in the Consensus Group ([`text::BriefRole::consensus_word`]).
const CONSENSUS_ENV: &str = "CF4_CONSENSUS";

fn is_machine_env_name(name: &str) -> bool {
    is_env_var(name, "CF4_MACHINE")
}

/// Builds the [`PaneConfig`] for launching a member terminal, always stripping any inherited
/// `CF4_BROWSER_USE`, `CF4_COMPUTER_USE`, `CF4_CONSENSUS`, and `CF4_MACHINE` from the host process
/// environment so `Native` and `None` terminals never inherit capability overrides, nor any terminal
/// a place in the Consensus Group that is not its own or a conflicting remote machine default
/// (`BCU-08`, `BCU-09`).
fn pane_config_for_launch(
    program: String,
    cwd: String,
    host_env: &cf_base::env::Env,
    args: Vec<String>,
    mut env: Vec<(String, String)>,
    browser_enabled: bool,
    computer_enabled: bool,
) -> PaneConfig {
    let mut config = PaneConfig::new(program, cwd).with_env(host_env);
    if let Some(inherit) = config.inherit.as_mut() {
        inherit.retain(|(k, _)| {
            !k.to_str().is_some_and(|n| {
                is_browser_use_env_name(n)
                    || is_computer_use_env_name(n)
                    || is_machine_env_name(n)
                    || is_env_var(n, CONSENSUS_ENV)
                    || quota::HOOK_ENV.iter().any(|key| is_env_var(n, key))
            })
        });
    }
    if !browser_enabled {
        env.retain(|(k, _)| !is_browser_use_env_name(k));
    }
    if !computer_enabled {
        env.retain(|(k, _)| !is_computer_use_env_name(k));
    }
    env.retain(|(k, _)| !is_machine_env_name(k));
    config.args = args;
    config.env = env;
    config
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::board::tests::{make_runtime_with, member_on, project_of, MockHarness};
    use cf_base::env::Env;

    #[test]
    fn pane_config_for_launch_strips_inherited_cf4_browser_use() {
        let host_env = Env::from_pairs([
            ("HOME", "/tmp/home"),
            ("CF4_BROWSER_USE", "consensflow"),
            ("CF4_COMPUTER_USE", "consensflow"),
            ("CF4_CONSENSUS", "coordinator"),
            ("CF4_MACHINE", "remote-box"),
        ]);

        // Disabled (`Native` or `None`): stripped from BOTH `inherit` and `env`.
        let disabled = pane_config_for_launch(
            "/bin/sh".to_owned(),
            "/tmp".to_owned(),
            &host_env,
            Vec::new(),
            vec![
                ("CF4_ROLE".to_owned(), "worker".to_owned()),
                ("CF4_BROWSER_USE".to_owned(), "stale".to_owned()),
                ("CF4_COMPUTER_USE".to_owned(), "stale".to_owned()),
                ("CF4_MACHINE".to_owned(), "stale-box".to_owned()),
            ],
            false,
            false,
        );
        assert!(
            disabled.inherit.as_ref().is_some_and(|vars| vars
                .iter()
                .all(|(k, _)| k != "CF4_BROWSER_USE" && k != "CF4_COMPUTER_USE" && k != "CF4_MACHINE")),
            "disabled launch must never inherit capability or machine overrides: {:?}",
            disabled.inherit
        );
        assert!(
            disabled.inherit.as_ref().is_some_and(|vars| vars.iter().all(|(k, _)| k != "CF4_CONSENSUS")),
            "a place in the Consensus Group is the launch's own to give"
        );
        assert!(
            disabled.inherit.as_ref().is_some_and(|vars| vars.iter().any(|(k, _)| k == "HOME")),
            "unrelated host env vars stay intact"
        );
        assert!(
            disabled.env.iter().all(|(k, _)| k != "CF4_BROWSER_USE" && k != "CF4_COMPUTER_USE" && k != "CF4_MACHINE"),
            "disabled launch must not keep capability or machine overrides in config.env: {:?}",
            disabled.env
        );

        // Enabled (`ConsensFlow`): stale inherited values stripped; explicit
        // capability vars kept while `CF4_MACHINE` is always stripped.
        let enabled = pane_config_for_launch(
            "/bin/sh".to_owned(),
            "/tmp".to_owned(),
            &host_env,
            Vec::new(),
            vec![
                ("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned()),
                ("CF4_COMPUTER_USE".to_owned(), "consensflow".to_owned()),
                ("CF4_MACHINE".to_owned(), "remote-box".to_owned()),
            ],
            true,
            true,
        );
        assert!(
            enabled.inherit.as_ref().is_some_and(|vars| vars
                .iter()
                .all(|(k, _)| k != "CF4_BROWSER_USE" && k != "CF4_COMPUTER_USE" && k != "CF4_MACHINE")),
            "inherited capability/machine overrides are stripped before explicit env applies"
        );
        assert!(
            enabled.env.contains(&("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned())),
            "enabled launch keeps explicit CF4_BROWSER_USE=consensflow: {:?}",
            enabled.env
        );
        assert!(
            enabled.env.contains(&("CF4_COMPUTER_USE".to_owned(), "consensflow".to_owned())),
            "enabled launch keeps explicit CF4_COMPUTER_USE=consensflow: {:?}",
            enabled.env
        );
        assert!(
            enabled.env.iter().all(|(k, _)| k != "CF4_MACHINE"),
            "CF4_MACHINE is always stripped on member launch: {:?}",
            enabled.env
        );
    }

    /// Its launches share a file outside their own folders, as Grok Build's share their hooks. What it
    /// says is the member's model.
    struct SharesAFile;

    impl cf_harness::Harness for SharesAFile {
        fn id(&self) -> &'static str {
            "shares"
        }
        fn flags(&self) -> &'static [cf_harness::Flag] {
            &[]
        }
        fn launch(&self, member: &cf_harness::MemberLaunch<'_>) -> cf_harness::LaunchSpec {
            let path = member.launch_dir.with_file_name(".shared").join("hooks.json");
            cf_harness::LaunchSpec {
                files: vec![cf_harness::LaunchFile { path, contents: member.model.unwrap_or_default().to_owned() }],
                ..MockHarness("shares").launch(member)
            }
        }
    }

    /// A launch leaves a file that says what it would write as it is: another member's harness may be
    /// reading it as it starts.
    #[tokio::test]
    async fn a_launch_does_not_write_a_file_that_is_unchanged() {
        use cf_proto::MemberRole::{Chief, Counsel};

        let tmp = tempfile::tempdir().unwrap();
        let clock = Arc::new(cf_base::time::ManualClock::at(10_000));
        let rt = make_runtime_with(tmp.path(), clock, vec![Arc::new(SharesAFile)]);
        let project = project_of(&rt, tmp.path(), "p");
        let shared = rt.cfg.launches_root.join("p").join(".shared").join("hooks.json");
        let long_ago = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        for (name, role, model, written) in [
            ("chief", Chief, "m-1", true),
            ("counsel1", Counsel, "m-1", false),
            ("counsel2", Counsel, "m-2", true),
            ("counsel3", Counsel, "m-2", false),
        ] {
            let member = member_on(&rt, &project, name, role, "shares", Some(model));
            rt.try_start(&member, PaneKey::own(member.id), None, &ConvCheck::Unchecked).unwrap();
            assert_eq!(std::fs::read_to_string(&shared).unwrap(), model, "{name}");
            let modified = std::fs::metadata(&shared).unwrap().modified().unwrap();
            assert_eq!(modified != long_ago, written, "{name}");
            std::fs::File::options().write(true).open(&shared).unwrap().set_modified(long_ago).unwrap();
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn browser_env_scoping_and_role_briefs_across_native_consensflow_and_counsel() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Mutex;
        use std::time::Duration;

        use cf_base::time::ManualClock;
        use cf_harness::{
            DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec, MemberLaunch,
            StatusSource,
        };
        use cf_proto::{BoardCall, BoardReply, CapabilityMode, MemberRole};

        use crate::browser::{
            BrowserEngine, BrowserEngineError, BrowserEngineProbe, BrowserLaunchRequest, BrowserService,
            OwnedBrowserSession,
        };

        struct ReadyEngine;
        impl BrowserEngine for ReadyEngine {
            fn probe(&self) -> BrowserEngineProbe {
                BrowserEngineProbe {
                    available: true,
                    engine_name: "mock-playwright".to_owned(),
                    browser_version: Some("130.0.0".to_owned()),
                    detail: None,
                }
            }

            fn self_test_in_env(&self, env: &Env) -> BrowserEngineProbe {
                self.probe_in_env(env)
            }

            fn runtime_fingerprint_in_env(&self, _env: &Env) -> String {
                "mock-ready-v1".to_owned()
            }

            fn start(&self, _launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
                Err(BrowserEngineError::Unsupported("mock only".to_owned()))
            }
        }

        #[derive(Debug, Clone)]
        struct RecordedLaunch {
            harness: &'static str,
            native_memory_enabled: bool,
            agent_env: Vec<(String, String)>,
            mcp_env: Vec<(String, String)>,
            role_brief: String,
            env_dump: PathBuf,
        }

        struct RecordingHarness {
            id: &'static str,
            supports_mcp: bool,
            dump_dir: PathBuf,
            seq: Arc<AtomicUsize>,
            launches: Arc<Mutex<Vec<RecordedLaunch>>>,
        }

        impl Harness for RecordingHarness {
            fn id(&self) -> &'static str {
                self.id
            }

            fn meta(&self) -> HarnessMeta {
                HarnessMeta {
                    id: self.id,
                    display_name: self.id,
                    program: "",
                    capabilities: HarnessCapabilities { supports_mcp: self.supports_mcp, ..Default::default() },
                    install: InstallPaths::default(),
                    asks_folder_trust: false,
                    login_args: &[],
                }
            }

            fn flags(&self) -> &'static [Flag] {
                &[]
            }

            fn launch(&self, member: &MemberLaunch<'_>) -> LaunchSpec {
                let n = self.seq.fetch_add(1, Ordering::Relaxed);
                let dump_path = self.dump_dir.join(format!("env-{}-{n}.txt", self.id));
                self.launches.lock().unwrap().push(RecordedLaunch {
                    harness: self.id,
                    native_memory_enabled: member.native_memory_enabled,
                    agent_env: member.agent_env.to_vec(),
                    mcp_env: member.mcp.map(|m| m.env.clone()).unwrap_or_default(),
                    role_brief: member.role_brief.to_owned(),
                    env_dump: dump_path.clone(),
                });
                let mut env = member.agent_env.to_vec();
                env.push(("OUT_FILE".to_owned(), dump_path.to_string_lossy().into_owned()));
                LaunchSpec {
                    program: "/bin/sh".to_owned(),
                    args: vec![
                        "-c".to_owned(),
                        "printf '%s' \"${CF4_BROWSER_USE:-UNSET}\" > \"$OUT_FILE.tmp\" && mv \"$OUT_FILE.tmp\" \"$OUT_FILE\"; exec /bin/sleep 60".to_owned(),
                    ],
                    env,
                    files: Vec::new(),
                    door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
                    status: StatusSource { settle_ms: 400, first_turn_within_ms: 0, passive_permission_block: None },
                    briefed: true,
                    conversation: Named::NotKept,
                }
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path().join("home");
        let proj_dir = tmp.path().join("project");
        let dump_dir = tmp.path().join("dumps");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&proj_dir).unwrap();
        std::fs::create_dir_all(&dump_dir).unwrap();

        // Host env intentionally carries `CF4_BROWSER_USE=consensflow` to prove `Native`
        // terminals strip it instead of inheriting it from the host process.
        let host_env = Env::from_pairs([
            ("HOME", home.to_string_lossy().as_ref()),
            ("PATH", "/usr/bin:/bin"),
            ("CF4_BROWSER_USE", "consensflow"),
        ]);

        let seq = Arc::new(AtomicUsize::new(0));
        let launches: Arc<Mutex<Vec<RecordedLaunch>>> = Arc::new(Mutex::new(Vec::new()));
        let harnesses: Vec<Arc<dyn Harness>> = vec![
            Arc::new(RecordingHarness {
                id: "codex",
                supports_mcp: true,
                dump_dir: dump_dir.clone(),
                seq: Arc::clone(&seq),
                launches: Arc::clone(&launches),
            }),
            Arc::new(RecordingHarness {
                id: "agy",
                supports_mcp: false,
                dump_dir: dump_dir.clone(),
                seq: Arc::clone(&seq),
                launches: Arc::clone(&launches),
            }),
        ];

        let ledger = cf_ledger::Ledger::in_memory().unwrap();
        let clock = Arc::new(ManualClock::at(10_000));
        let project = ledger.project_add("demo", "Demo", &proj_dir.to_string_lossy(), 10_000).unwrap();
        let add_member =
            |name: &str, role: MemberRole, harness: &str, tier: Option<cf_proto::Tier>, args: &[String]| {
                ledger
                    .member_add(
                        &cf_ledger::NewMember {
                            project_id: project.id,
                            name,
                            role,
                            harness,
                            model: None,
                            effort: None,
                            model_name: None,
                            args,
                            pass: &format!("pass-{name}"),
                            tier,
                            roles: if tier.is_some() { std::slice::from_ref(&role) } else { &[] },
                        },
                        10_000,
                    )
                    .unwrap()
            };
        let chief = add_member("chief", MemberRole::Chief, "codex", None, &[]);
        let worker = add_member("w1", MemberRole::Worker, "agy", Some(cf_proto::Tier::Standard), &[]);
        let counsel_mcp = add_member("counsel-mcp", MemberRole::Counsel, "codex", None, &[]);
        let counsel_cli = add_member("counsel-cli", MemberRole::Counsel, "agy", None, &[]);
        let lead = add_member("lead", MemberRole::Counsel, "codex", None, &[]);
        ledger.member_set_consensus(lead.id, true, false).unwrap();
        let coordinator = ledger.member(lead.id).unwrap().unwrap();
        let codex_pw = add_member(
            "reviewer-pw",
            MemberRole::Reviewer,
            "codex",
            Some(cf_proto::Tier::Standard),
            &[
                "-c".to_owned(),
                "mcp_servers.pw.command=\"npx\"".to_owned(),
                "-c".to_owned(),
                "mcp_servers.pw.args=[\"@playwright/mcp\"]".to_owned(),
            ],
        );
        let codex_gh = add_member(
            "reviewer-gh",
            MemberRole::Reviewer,
            "codex",
            Some(cf_proto::Tier::Standard),
            &["-c".to_owned(), "mcp_servers.github.command=\"github-mcp\"".to_owned()],
        );
        let worker_task = ledger.task_add(project.id, "Check page", "Inspect it.", 10_000).unwrap();
        ledger.task_set_assignee(worker_task.id, Some(worker.id), 10_000).unwrap();
        ledger.task_set_state(worker_task.id, cf_proto::TaskState::Queued, 10_000).unwrap();
        let blind_task = ledger.task_add_with_blind(project.id, "Review page", "Inspect it.", true, 10_000).unwrap();
        ledger.task_set_assignee(blind_task.id, Some(worker.id), 10_000).unwrap();
        ledger.task_set_state(blind_task.id, cf_proto::TaskState::Queued, 10_000).unwrap();

        let cfg = BoardConfig {
            ledger_path: tmp.path().join("unused.sqlite3"),
            launches_root: tmp.path().join("launches"),
            cf4: PathBuf::from("/usr/bin/true"),
            env: host_env,
            harnesses,
            leftovers: Leftovers::End,
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let rt = BoardRuntime::open_with_browser(
            ledger,
            clock,
            cfg,
            &tmp.path().join("host.sock"),
            Arc::new(PaneRegistry::new()),
            Arc::new(BrowserService::with_engine(Arc::new(ReadyEngine))),
            tokio::runtime::Handle::current(),
        )
        .unwrap();

        let wait_dump = |path: PathBuf| async move {
            for _ in 0..150 {
                if let Ok(text) = std::fs::read_to_string(&path) {
                    return text;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            panic!("timed out waiting for spawned child env dump at {}", path.display());
        };
        let role_read_brief =
            |grant: &str| match rt.handle(Some(grant), None, None, None, BoardCall::RoleBrief).unwrap() {
                BoardReply::RoleBrief { brief, .. } => brief,
                other => panic!("expected RoleBrief, got {other:?}"),
            };
        let launch_member = |member: &Member, key: PaneKey| {
            let (live, _pane) = rt.try_start(member, key, None, &ConvCheck::Unchecked).unwrap();
            let grant = live.grant.clone();
            let pane_id = live.pane_id.clone();
            let mut slots = rt.slots();
            let slot = slots.entry(key).or_default();
            slot.launching_dir = None;
            slot.live = Some(live);
            drop(slots);
            let rec = launches.lock().unwrap().last().cloned().expect("recorded launch");
            (grant, pane_id, rec)
        };
        let stop_pane = |key: PaneKey, pane_id: &str| {
            rt.panes.kill(pane_id);
            rt.slots().remove(&key);
            rt.clear_launched_capabilities(key);
        };

        // 1. Default `Native` settings: EVEN with host env `CF4_BROWSER_USE=consensflow`,
        //    spawned terminals have NO `CF4_BROWSER_USE` and briefs have NO browser command.
        for (member, key) in
            [(&chief, PaneKey::own(chief.id)), (&worker, PaneKey { member: worker.id, task: Some(worker_task.id) })]
        {
            let (grant, pane_id, rec) = launch_member(member, key);
            assert!(!rec.native_memory_enabled);
            assert!(rec.agent_env.iter().all(|(k, _)| k != "CF4_BROWSER_USE"), "{}: {:?}", rec.harness, rec.agent_env);
            assert!(rec.mcp_env.iter().all(|(k, _)| k != "CF4_BROWSER_USE"), "{}: {:?}", rec.harness, rec.mcp_env);
            assert_eq!(rec.mcp_env.len(), 4, "default Native mcp.env keeps exactly 4 baseline vars");
            assert_eq!(wait_dump(rec.env_dump).await, "UNSET", "Native child must not inherit CF4_BROWSER_USE");
            assert!(
                !rec.role_brief.contains("cf4 browser") && !rec.role_brief.contains("- `browser` — "),
                "Native launch brief must omit browser:\n{}",
                rec.role_brief
            );
            let live_brief = role_read_brief(&grant);
            assert!(
                !live_brief.contains("cf4 browser") && !live_brief.contains("- `browser` — "),
                "Native role_read brief must omit browser:\n{live_brief}"
            );
            stop_pane(key, &pane_id);
        }

        // 2. Switch BrowserUse to `ConsensFlow`:
        //    every member, Counsel included, gets `CF4_BROWSER_USE=consensflow` in `agent_env`,
        //    `mcp.env`, and spawned child env, plus the `browser` command in its brief.
        rt.host_capabilities_set(Some(CapabilityMode::ConsensFlow), Some(CapabilityMode::Native), Some(true)).unwrap();

        // 2a. Chief (MCP) under ConsensFlow.
        {
            let key = PaneKey::own(chief.id);
            let (grant, pane_id, rec) = launch_member(&chief, key);
            assert!(rec.native_memory_enabled);
            assert!(rec.agent_env.contains(&("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned())));
            assert!(rec.mcp_env.contains(&("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned())));
            assert_eq!(wait_dump(rec.env_dump).await, "consensflow");
            assert!(rec.role_brief.contains("- `browser` — Control the CF4 browser"));
            assert!(!rec.role_brief.contains("cf4 browser"));
            let live_brief = role_read_brief(&grant);
            assert!(live_brief.contains("- `browser` — Control the CF4 browser"));
            assert!(!live_brief.contains(text::BRIEF_REPLACES_EARLIER));
            stop_pane(key, &pane_id);
        }

        // 2b. Worker (CLI) under ConsensFlow.
        {
            let key = PaneKey { member: worker.id, task: Some(worker_task.id) };
            let (grant, pane_id, rec) = launch_member(&worker, key);
            assert!(rec.native_memory_enabled);
            assert!(rec.agent_env.contains(&("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned())));
            assert!(rec.mcp_env.contains(&("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned())));
            assert_eq!(wait_dump(rec.env_dump).await, "consensflow");
            assert!(rec.role_brief.contains("- `cf4 browser <open|inspect|screenshot|click|hover|scroll|fill|fill-fields|upload|download|press|wait|select-tab|close-tab|close-session|request-login|diagnose> ...` — "));
            let live_brief = role_read_brief(&grant);
            assert!(live_brief.contains("- `cf4 browser <open|inspect|screenshot|click|hover|scroll|fill|fill-fields|upload|download|press|wait|select-tab|close-tab|close-session|request-login|diagnose> ...` — "));
            assert!(!live_brief.contains(text::BRIEF_REPLACES_EARLIER));
            stop_pane(key, &pane_id);
        }

        // 2b'. The same worker on a `--blind` task: the same browser, request-login included.
        {
            let key = PaneKey { member: worker.id, task: Some(blind_task.id) };
            let (grant, pane_id, rec) = launch_member(&worker, key);
            assert!(!rec.native_memory_enabled, "blind overrides the host opt-in");
            assert!(rec.agent_env.contains(&("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned())));
            assert_eq!(wait_dump(rec.env_dump).await, "consensflow");
            for brief in [rec.role_brief, role_read_brief(&grant)] {
                assert!(brief.contains("|request-login|diagnose> ...` — "), "{brief}");
            }
            stop_pane(key, &pane_id);
        }

        // 2c. Counsel and Coordinator get the same browser and memory settings as other members.
        for counsel in [&counsel_mcp, &counsel_cli, &coordinator] {
            let key = PaneKey::own(counsel.id);
            let (grant, pane_id, rec) = launch_member(counsel, key);
            assert!(rec.native_memory_enabled);
            assert_eq!(
                rec.agent_env.iter().any(|(key, value)| key == CONSENSUS_ENV && value == "coordinator"),
                counsel.is_consensus_coordinator
            );
            assert!(rec.agent_env.contains(&("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned())));
            assert!(rec.mcp_env.contains(&("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned())));
            assert_eq!(wait_dump(rec.env_dump).await, "consensflow");
            let command = if rec.harness == "codex" { "- `browser` — " } else { "- `cf4 browser <open|" };
            for brief in [rec.role_brief, role_read_brief(&grant)] {
                assert!(brief.contains(command), "Counsel brief must name the browser:\n{brief}");
                assert!(brief.contains("Never modify the project's files"), "{brief}");
            }
            stop_pane(key, &pane_id);
        }

        // 2d. Codex member with custom `-c mcp_servers.pw...` MUST fall back to `Native` for
        //     that launch (zero dual browser controls: no `CF4_BROWSER_USE`, no `browser` tool,
        //     and runtime `BrowserRun` refused), while benign `-c mcp_servers.github...` keeps
        //     `ConsensFlow` cleanly (`T-1639` #4).
        {
            let key = super::super::tests::routed_task_on(&rt, &project, &codex_pw);
            let (grant, pane_id, rec) = launch_member(&codex_pw, key);
            assert!(
                rec.agent_env.iter().all(|(k, _)| k != "CF4_BROWSER_USE"),
                "Codex custom -c mcp_servers.pw must never receive CF4_BROWSER_USE: {:?}",
                rec.agent_env
            );
            assert!(
                rec.mcp_env.iter().all(|(k, _)| k != "CF4_BROWSER_USE"),
                "Codex custom -c mcp_servers.pw mcp.env must never receive CF4_BROWSER_USE: {:?}",
                rec.mcp_env
            );
            assert_eq!(wait_dump(rec.env_dump).await, "UNSET");
            assert!(
                !rec.role_brief.contains("- `browser` — ") && !rec.role_brief.contains("cf4 browser"),
                "Codex custom -c mcp_servers.pw brief must not advertise CF4 browser:\n{}",
                rec.role_brief
            );
            let live_brief = role_read_brief(&grant);
            assert!(
                !live_brief.contains("- `browser` — ") && !live_brief.contains("cf4 browser"),
                "Codex custom -c mcp_servers.pw live brief must not advertise CF4 browser:\n{live_brief}"
            );
            assert_eq!(
                rt.caller_effective_browser(codex_pw.id, key.task),
                Some(cf_proto::HarnessEffectiveIntegration::Native)
            );
            let refused = rt.handle(
                Some(&grant),
                Some("demo"),
                None,
                None,
                BoardCall::BrowserRun {
                    target: cf_proto::BrowserTarget::Isolated,
                    action: cf_proto::BrowserAction::Inspect,
                },
            );
            assert!(
                matches!(refused, Err(cf_engine::BoardError::Refused(_))),
                "runtime BrowserRun must be refused when custom args forced Native fallback: {refused:?}"
            );
            stop_pane(key, &pane_id);
        }
        {
            let key = super::super::tests::routed_task_on(&rt, &project, &codex_gh);
            let (_grant, pane_id, rec) = launch_member(&codex_gh, key);
            assert!(rec.agent_env.contains(&("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned())));
            assert!(rec.mcp_env.contains(&("CF4_BROWSER_USE".to_owned(), "consensflow".to_owned())));
            assert_eq!(wait_dump(rec.env_dump).await, "consensflow");
            assert!(rec.role_brief.contains("- `browser` — Control the CF4 browser"));
            assert_eq!(
                rt.caller_effective_browser(codex_gh.id, key.task),
                Some(cf_proto::HarnessEffectiveIntegration::ConsensFlow)
            );
            stop_pane(key, &pane_id);
        }

        rt.closing();
        rt.closed();
    }

    /// Regression for `T-1660` #3:
    /// 1. A delayed browser call authenticated with an older standing member's `grant.run_gen`
    ///    MUST be refused once that standing member restarts on a newer `run_gen` (never borrowing
    ///    the restarted run's generation).
    /// 2. `ProjectRemove` MUST retire `project_incarnation` cleanly without reinserting it, and
    ///    any subsequent `lookup_live_project_incarnation(&removed_project)` MUST return `None`
    ///    without mutating `project_incarnations`.
    #[cfg(unix)]
    #[tokio::test]
    async fn browser_delayed_old_run_gen_refused_and_removed_project_incarnation_never_reinserts() {
        use crate::browser::{
            BrowserEngine, BrowserEngineError, BrowserEngineProbe, BrowserLaunchRequest, BrowserService,
            BrowserShutdownState, OwnedBrowserSession,
        };
        use cf_base::time::ManualClock;
        use cf_harness::{
            DeliveryDoor, Flag, Harness, HarnessCapabilities, HarnessMeta, InstallPaths, LaunchSpec, MemberLaunch,
            StatusSource,
        };
        use cf_proto::{BrowserAction, BrowserActionResult, BrowserTarget, CapabilityMode};

        struct StubSession;
        impl OwnedBrowserSession for StubSession {
            fn perform(&self, _action: &BrowserAction) -> Result<BrowserActionResult, BrowserEngineError> {
                Ok(BrowserActionResult {
                    ok: true,
                    target: BrowserTarget::Isolated,
                    tab_ref: Some("tab-1".to_owned()),
                    open_tabs: vec!["tab-1".to_owned()],
                    url: Some("about:blank".to_owned()),
                    title: Some("ok".to_owned()),
                    observation: "ok".to_owned(),
                    ..BrowserActionResult::default()
                })
            }
            fn diagnose(
                &self,
                _kind: cf_proto::BrowserDiagnosticKind,
                _url: Option<&str>,
            ) -> Result<cf_proto::BrowserDiagnosticResult, BrowserEngineError> {
                Err(BrowserEngineError::Unsupported("stub".to_owned()))
            }
            fn close(&self, _deadline_ms: u64) -> Result<BrowserShutdownState, BrowserEngineError> {
                Ok(BrowserShutdownState::Closed)
            }
        }
        struct ReadyStubEngine;
        impl BrowserEngine for ReadyStubEngine {
            fn probe(&self) -> BrowserEngineProbe {
                BrowserEngineProbe {
                    available: true,
                    engine_name: "stub".to_owned(),
                    browser_version: Some("1.0".to_owned()),
                    detail: None,
                }
            }
            fn start(&self, _launch: BrowserLaunchRequest) -> Result<Box<dyn OwnedBrowserSession>, BrowserEngineError> {
                Ok(Box::new(StubSession))
            }
        }
        struct SleepHarness;
        impl Harness for SleepHarness {
            fn id(&self) -> &'static str {
                "claude"
            }
            fn meta(&self) -> HarnessMeta {
                HarnessMeta {
                    id: "claude",
                    display_name: "Claude Code",
                    program: "",
                    capabilities: HarnessCapabilities { supports_mcp: true, ..Default::default() },
                    install: InstallPaths::default(),
                    asks_folder_trust: false,
                    login_args: &[],
                }
            }
            fn flags(&self) -> &'static [Flag] {
                &[]
            }
            fn launch(&self, _: &MemberLaunch<'_>) -> LaunchSpec {
                LaunchSpec {
                    program: "/bin/sh".to_owned(),
                    args: vec!["-c".to_owned(), "exec /bin/sleep 60".to_owned()],
                    env: Vec::new(),
                    files: Vec::new(),
                    door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
                    status: StatusSource { settle_ms: 400, first_turn_within_ms: 0, passive_permission_block: None },
                    briefed: true,
                    conversation: Named::NotKept,
                }
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let ledger_path = tmp.path().join("board.sqlite3");
        let ledger = cf_ledger::Ledger::open(&ledger_path).unwrap();
        let project = ledger.project_add("standing-demo", "Standing Demo", &repo.to_string_lossy(), 1000).unwrap();
        let chief = ledger
            .member_add(
                &cf_ledger::NewMember {
                    project_id: project.id,
                    name: "chief",
                    role: MemberRole::Chief,
                    harness: "claude",
                    model: None,
                    effort: None,
                    model_name: None,
                    args: &[],
                    pass: "legacy-chief-pass",
                    tier: None,
                    roles: &[],
                },
                1000,
            )
            .unwrap();
        let env = Env::from_pairs([("HOME", tmp.path().to_string_lossy().as_ref()), ("PATH", "/usr/bin:/bin")]);
        let browser = Arc::new(
            BrowserService::with_engine(Arc::new(ReadyStubEngine))
                .with_env(env.clone())
                .with_browser_root(tmp.path().join("browser")),
        );
        let cfg = BoardConfig {
            ledger_path,
            launches_root: tmp.path().join("launches"),
            cf4: PathBuf::from("/usr/bin/true"),
            env,
            harnesses: vec![Arc::new(SleepHarness)],
            leftovers: Leftovers::End,
            #[cfg(feature = "fault-inject")]
            crash_at: None,
        };
        let rt = BoardRuntime::open_with_browser(
            ledger,
            Arc::new(ManualClock::at(1000)),
            cfg,
            &tmp.path().join("host.sock"),
            Arc::new(PaneRegistry::new()),
            browser,
            tokio::runtime::Handle::current(),
        )
        .unwrap();
        rt.host_capabilities_set(Some(CapabilityMode::ConsensFlow), Some(CapabilityMode::Native), None).unwrap();

        let key = PaneKey::own(chief.id);
        let launch_chief = || {
            let (live, _pane) = rt.try_start(&chief, key, None, &ConvCheck::Unchecked).unwrap();
            let grant = live.grant.clone();
            let pane_id = live.pane_id.clone();
            let mut slots = rt.slots();
            let slot = slots.entry(key).or_default();
            slot.launching_dir = None;
            slot.live = Some(live);
            drop(slots);
            let run_gen = rt.board.ledger().run_grant_lookup(&grant).unwrap().unwrap().run_gen;
            (grant, pane_id, run_gen)
        };

        let (_grant1, pane1, run_gen1) = launch_chief();
        rt.panes.kill(&pane1);
        rt.slots().remove(&key);
        rt.clear_launched_capabilities(key);

        let (_grant2, pane2, run_gen2) = launch_chief();
        assert!(run_gen2 > run_gen1);

        // 1. Delayed call bound to `run_gen1` MUST be refused and NEVER borrow `run_gen2`!
        let chief_caller = Caller::Member(chief.clone());
        let stale_err = rt
            .handle_browser_call(
                &chief_caller,
                Some(run_gen1),
                &project,
                BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
            )
            .expect_err("delayed call with old standing run_gen must be refused after restart");
        assert!(
            matches!(stale_err, cf_engine::BoardError::Refused(ref msg) if msg.contains("previous terminal run is gone")),
            "{stale_err:?}"
        );

        // Call bound to live `run_gen2` succeeds cleanly!
        let fresh_ok = rt
            .handle_browser_call(
                &chief_caller,
                Some(run_gen2),
                &project,
                BoardCall::BrowserRun { target: BrowserTarget::Isolated, action: BrowserAction::Inspect },
            )
            .unwrap();
        assert!(matches!(fresh_ok, BoardReply::BrowserAction { result } if result.ok));

        // 2. Remove project -> incarnation is retired (NOT reinserted by `in_the_list`!), and a
        //    stale `lookup_live_project_incarnation(&project)` returns `None` without reinserting!
        let inc_before = rt.lookup_live_project_incarnation(&project).expect("live project has incarnation");
        assert!(rt.is_project_incarnation_live(project.id, inc_before));

        rt.panes.kill(&pane2);
        let removed = rt
            .handle(
                None,
                Some(&project.slug),
                None,
                None,
                BoardCall::ProjectRemove { expected_store_id: None, allow_delete_store: None },
            )
            .unwrap();
        assert!(matches!(removed, BoardReply::ProjectRemoved { .. }));

        assert!(!rt.is_project_incarnation_live(project.id, inc_before), "ProjectRemove must retire incarnation");
        assert_eq!(
            rt.lookup_live_project_incarnation(&project),
            None,
            "stale lookup after ProjectRemove must return None and never reinsert"
        );
        assert!(
            !rt.project_incarnations.lock().unwrap().contains_key(&project.id),
            "ProjectRemove + stale lookup must leave project_incarnations empty for removed project"
        );

        rt.closing();
        rt.closed();
    }
}
