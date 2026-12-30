use super::member_link::LinkState;
use super::*;
use cf_engine::text::{board_link_reason, start_waits_for_an_end};
use cf_proto::{
    Availability, BlockAction, BoardLinkAction, BoardLinkState, BoardLinkView, ConsensusParticipantLiveState,
    ConsensusParticipantStatus, ConsensusParticipantView, ConsensusRoundState, ConsensusRoundView, ConsensusView,
    LimitKind, CONSENSUS_RECENT_ROUNDS_LIMIT,
};

const PRIVATE_START_ERROR: &str = "terminal could not be started";

/// Who a member's view is shown to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Viewer {
    /// The person: told the `cf4` commands for what only the person can do.
    Person,
    /// The Chief reading the board sees which Counsel is the Consensus Coordinator.
    ChiefBoard,
    /// Any other agent: told only what it can do.
    Member,
}

impl Viewer {
    fn for_board(caller: &Caller) -> Self {
        match caller {
            Caller::Person => Self::Person,
            Caller::Member(member) if member.role == MemberRole::Chief => Self::ChiefBoard,
            Caller::Member(_) => Self::Member,
        }
    }

    fn for_the_person(self) -> bool {
        self == Self::Person
    }
}

/// Whether `member` is kept from `viewer`: a Counsel sees no other Counsel, on the board or in
/// what its inbox tells of the team (`BFR-08`).
pub(super) fn hidden_from(viewer: &Member, member: &Member) -> bool {
    viewer.role.is_counsel() && member.role.is_counsel() && member.id != viewer.id
}

/// Where the board link of `slot`'s terminal stands as the board shows it, what is to be done
/// about it, and since when (`BC-12`). `None` when there is nothing to say: nothing was told to
/// its run yet, or it is connected and waits for no first read, whatever went wrong before.
///
/// The board is said to start it again ([`BoardLinkAction::BoardRestartsWhenSafe`]) only where
/// it would as things stand (`restarts`): the person looks at any other terminal whose link is
/// lost, and at one the board ended, whatever comes of it.
fn link_shown(
    slot: &TerminalSlot,
    stopped: bool,
    restarts: bool,
) -> Option<(BoardLinkState, BoardLinkAction, EpochMs)> {
    use BoardLinkAction as Action;
    use BoardLinkState as Shown;
    use FirstAttempt::{Cancelled, Done, LineAwaitingEnter, Submitted};
    if let (Some(guard), Some(since)) = (&slot.stop_guard, slot.link_stop_since) {
        // Nothing is started here until the end of the terminal before is confirmed.
        return Some(match guard.state {
            StopState::Ending if !stopped => (Shown::Restarting, Action::None, since),
            StopState::Ending | StopState::EndUnconfirmed => {
                (Shown::EndUnconfirmed, Action::PersonStopThenStart, since)
            }
        });
    }
    let Some(live) = &slot.live else {
        let incident = slot.link_incident?;
        let (state, since) = match slot.link_restart {
            _ if incident.restart_failed.is_some() => (Shown::RestartFailed, incident.since_ms),
            Some(lifecycle::LinkRestart::Held) => match incident.last_warning {
                (text::BoardLinkNotice::Unverified, since) => (Shown::Unverified, since),
                (text::BoardLinkNotice::Lost, since) => (Shown::Lost, since),
            },
            _ if incident.relaunched => (Shown::Lost, incident.since_ms),
            _ => return None,
        };
        return Some((state, Action::PersonInspect, since));
    };
    let link = live.link.as_ref()?;
    // A read takes the first message, not what is in the prompt: that waits for the person.
    let prompt_held = live.first == Cancelled || live.first == Done && live.telling.prompt_held();
    let (state, action) = match (link.state, live.first) {
        // A confirmed loss is said before anything of a first message.
        (LinkState::Lost(_), _) if restarts => (Shown::Lost, Action::BoardRestartsWhenSafe),
        (LinkState::Lost(_), _) => (Shown::Lost, Action::PersonInspect),
        _ if prompt_held => (Shown::PromptHeld, Action::PersonInspect),
        (LinkState::Unverified, _) => (Shown::Unverified, Action::PersonInspect),
        (LinkState::Pending, LineAwaitingEnter { .. } | Submitted { .. }) => (Shown::Connecting, Action::None),
        (LinkState::Ready, LineAwaitingEnter { .. } | Submitted { .. }) => (Shown::AwaitingReceipt, Action::None),
        (LinkState::Pending | LinkState::Ready, _) => return None,
    };
    Some((state, action, link.since_ms))
}

/// Whether `slot`'s terminal has an end to be confirmed that its board link's entry tells of:
/// only where the board ended it for that link, whatever else a terminal is stopped for. Its own
/// reason is all it says then.
fn says_its_stop(slot: &TerminalSlot) -> bool {
    slot.stop_guard.is_some() && slot.link_stop_since.is_some()
}

impl BoardRuntime {
    pub(super) fn project_shown(&self, project: &Project, caller: &Caller) -> cf_proto::board::ProjectView {
        let mut shown = Board::project_view(project, caller);
        shown.paused = self.is_paused(project.id);
        // What waits for the person is the person's alone: no member is shown it.
        if matches!(caller, Caller::Person) {
            shown.inbox_for_you = self.seen_inbox_for_you(project.id).filter(|count| *count > 0);
        }
        shown
    }

    // Views

    /// Recovery controls for the same incident that the scheduler and launch gate see.
    fn availability_shown(&self, member: &Member, viewer: Viewer) -> Result<Availability, BoardError> {
        let mut shown = self.board.availability(member)?;
        let Availability::Blocked { actions, retrying: false, key, .. } = &mut shown else { return Ok(shown) };
        if !viewer.for_the_person() {
            return Ok(shown);
        }
        let Some(block) = self.board.ledger().member_block(member.id)? else { return Ok(shown) };
        if cf_engine::retry_key_shown(&block) != *key {
            return Ok(shown);
        }
        if self.retry_eligible(member, &block)? {
            actions.extend([BlockAction::TryAgain, BlockAction::ScheduleRetry]);
        } else if self.verify_eligible(member, &block)? {
            actions.push(BlockAction::VerifyAccess);
        }
        if block.scheduled.is_some() {
            actions.push(BlockAction::CancelRetry);
        }
        if self.member_start_blocked(member).is_none() && self.board.ledger().switch_of(member.id)?.is_none() {
            actions.push(BlockAction::Switch);
        }
        if member.role.takes_tasks() && !block.tasks.is_empty() {
            actions.push(BlockAction::Reassign);
        }
        Ok(shown)
    }

    pub(super) fn member_view(&self, member: &Member, viewer: Viewer) -> Result<MemberView, BoardError> {
        let availability = self.availability_shown(member, viewer)?;
        let keys = self.keys_of(member);
        // Count only active/deliverable unread messages so stale closed-task rows in pre-upgrade
        // stores never pin a ghost `unread: 1` onto subsequent tasks (`A1`). Build each terminal's
        // ordered queue once and reuse both its count and next-unread head for every terminal view.
        let mut key_unread = Vec::with_capacity(keys.len());
        for key in &keys {
            key_unread.push((*key, self.board.unread_queue_summary(key.member, key.task)?));
        }
        let unread_count = key_unread.iter().fold(0usize, |total, (_, (count, _))| total.saturating_add(*count));
        let runs = self.runs_on(member);
        let first = keys.first().copied().unwrap_or(PaneKey::own(member.id));
        let links = self.board_links(member, &keys);
        let start_waits = start_waits_for_an_end(&links);
        // One that ran is over, not ready for its first start, also once its pane was closed. Read
        // before the terminals are: one that starts meanwhile is then seen to run.
        let ran = self.slots().get(&first).is_some_and(|slot| slot.live.is_some() || slot.ended_pane.is_some());
        let mut shown = Vec::with_capacity(key_unread.len());
        for (key, (unread, newest)) in key_unread {
            shown.push((key, self.terminal_shown(member, key, viewer, start_waits, unread, newest)?));
        }
        // What a terminal says in `held`: its board link's reason first, which names its screen
        // only where it has one, then its own.
        let link_first = |task: Option<&str>, held: Option<String>, screen: bool| {
            let Some(link) = links.iter().find(|link| link.task.as_deref() == task) else { return held };
            let reason = board_link_reason(link, &member.name, viewer.for_the_person(), screen);
            Some(held.map_or_else(|| reason.clone(), |held| format!("{reason}; {held}")))
        };
        let restarts_at_rest =
            self.slots().get(&PaneKey::own(member.id)).is_some_and(|slot| slot.change_at_rest && slot.live.is_some());
        let uptime = self.uptime_ms();
        let own_key = PaneKey::own(member.id);
        let rest_blocker = self.slot_rest_blocker_for(first, uptime, viewer.for_the_person());
        let at_rest = rest_blocker.is_none();
        let saved_switch = self.board.ledger().switch_of(member.id)?;
        let switching_to = saved_switch.as_ref().map(|switch| RunsOn::after(switch).words(&switch.harness));
        let pending_switch = saved_switch.map(|switch| {
            let to = switching_to.clone().unwrap_or_default();
            let waiting_on = if first == own_key {
                rest_blocker.clone()
            } else {
                self.slot_rest_blocker_for(own_key, uptime, viewer.for_the_person())
            };
            cf_proto::PendingSwitchView {
                to,
                harness: Some(switch.harness),
                model: switch.model_name.or(switch.model),
                effort: switch.effort,
                skip_history: switch.skip_history,
                waiting_on,
            }
        });
        // Said only of a terminal that runs on something else than the member does now.
        let started_on = self
            .slots()
            .get(&first)
            .and_then(|slot| slot.live.as_ref())
            .map(|live| &live.started_on)
            .filter(|(harness, was)| *harness != member.harness || *was != runs)
            .map(|(harness, was)| was.words(harness));
        // Of the terminals that run now: how each came to be on the conversation it is on, and
        // what was done about what the terminals before it left running; a task's with the task.
        let note: Vec<String> = keys
            .iter()
            .filter_map(|key| {
                let slots = self.slots();
                let slot = slots.get(key)?;
                slot.live.as_ref()?;
                let said: Vec<String> = [slot.note.clone(), slot.live.as_ref().and_then(|live| live.left.clone())]
                    .into_iter()
                    .flatten()
                    .collect();
                if said.is_empty() {
                    return None;
                }
                let said = said.join("; ");
                Some(match key.task {
                    Some(task) if keys.len() > 1 => format!("{}: {said}", cf_proto::board::task_label(task)),
                    _ => said,
                })
            })
            .collect();
        let launch_warning = |key: PaneKey| self.slots().get(&key)?.live.as_ref()?.launch_warning.clone();
        // One that is over is said to be what it would be started on.
        let harness_of = |key: PaneKey| {
            let runs = self.slots().get(&key).and_then(|slot| Some(slot.live.as_ref()?.started_on.0.clone()));
            runs.unwrap_or_else(|| self.member_at(member, key).harness)
        };
        let own_warning = launch_warning(own_key);
        let (pane_id, running, status, held) = shown
            .first()
            .map(|(_, shown)| (shown.pane_id.clone(), shown.running, shown.status.clone(), shown.held.clone()))
            .unwrap_or_default();
        let terminals = shown
            .into_iter()
            .filter_map(|(key, shown)| {
                let task = key.task.map(cf_proto::board::task_label);
                let pane_id = shown.pane_id?;
                let held = link_first(task.as_deref(), shown.held, true);
                Some(TerminalView {
                    task,
                    pane_id,
                    running: shown.running,
                    status: shown.status,
                    held,
                    launch_warning: launch_warning(key),
                    harness: Some(harness_of(key)),
                })
            })
            .collect();
        // A task terminal whose live error is a rate limit now: this host's own indication, which
        // ends when the error clears or a turn begins, and which no ledger row keeps (`QM-07`).
        let rate_task = {
            let slots = self.slots();
            let live_rate =
                |key: &&PaneKey| slots.get(key).is_some_and(|slot| slot.rate_limited && slot.live.is_some());
            keys.iter().filter(|key| key.task.is_some()).find(live_rate).and_then(|key| key.task)
        };
        let limit = if viewer.for_the_person() { self.board.member_limit(member, rate_task)? } else { None };
        let has_place = self.has_place(member);
        let has_start_error = keys.iter().any(|k| self.slots().get(k).is_some_and(|s| s.start_error.is_some()));
        let waiting_first_start = !has_start_error && !ran && held.as_deref() == Some(Hold::NoPane.reason());
        let off = if running || matches!(availability, Availability::Blocked { .. } | Availability::Resting { .. }) {
            None
        } else if matches!(availability, Availability::Stopping { .. }) {
            Some(cf_proto::Off::Ended)
        } else if member.stopped {
            Some(cf_proto::Off::Stopped)
        } else if self.is_member_paused(member) && has_place {
            Some(cf_proto::Off::Paused)
        } else if waiting_first_start {
            Some(cf_proto::Off::Starting)
        } else if !has_place {
            Some(cf_proto::Off::Ready)
        } else {
            Some(cf_proto::Off::Ended)
        };
        let held = link_first(first.task.map(cf_proto::board::task_label).as_deref(), held, pane_id.is_some());
        let effective_role = member.role.effective();
        let stored_role = (member.role != effective_role).then_some(member.role);
        let shown = MemberView {
            name: member.name.clone(),
            role: effective_role,
            stored_role,
            tier: member.tier,
            harness: member.harness.clone(),
            model: runs.model,
            effort: runs.effort,
            model_name: runs.model_name,
            args: runs.args,
            pane_id,
            running,
            status,
            unread: u32::try_from(unread_count).unwrap_or(u32::MAX),
            held,
            stopped: member.stopped,
            started_on: started_on.filter(|_| running),
            restarts_at_rest: restarts_at_rest && running,
            switching_to,
            at_rest,
            pending_switch,
            note: (!note.is_empty()).then(|| note.join("; ")),
            launch_warning: own_warning,
            terminals,
            off,
            availability,
            board_links: (!links.is_empty()).then_some(links),
            limit,
            is_consensus_coordinator: member.is_consensus_coordinator,
            in_consensus: member.in_consensus,
        };
        Ok(if viewer.for_the_person() { shown } else { scope_board_member(shown, viewer) })
    }

    /// The board links of `member`'s terminals that have something to say ([`link_shown`]), in the
    /// order of their tasks: of each of `keys`, whether or not it has something to read or a
    /// pane, and of any other whose terminal's end is still to be confirmed
    /// ([`says_its_stop`]).
    fn board_links(&self, member: &Member, keys: &[PaneKey]) -> Vec<BoardLinkView> {
        let now = self.uptime_ms();
        // The ledger is looked at with `slots()` let go, and only for those it decides on.
        let mut restart: Vec<PaneKey> = {
            let slots = self.slots();
            let may = |key: &&PaneKey| slots.get(key).is_some_and(|slot| slot.restarts_for_its_link(now).is_some());
            keys.iter().filter(may).copied().collect()
        };
        restart.retain(|key| self.may_recover(member, *key));
        let mut links: Vec<_> = self
            .slots()
            .iter()
            .filter(|(key, slot)| key.member == member.id && (says_its_stop(slot) || keys.contains(key)))
            .filter_map(|(key, slot)| {
                let restarts = restart.contains(key) && slot.restarts_for_its_link(now).is_some();
                Some((key.task, link_shown(slot, member.stopped, restarts)?))
            })
            .collect();
        links.sort_by_key(|(task, _)| *task);
        links
            .into_iter()
            .map(|(task, (state, action, since))| BoardLinkView {
                task: task.map(cf_proto::board::task_label),
                state,
                since_ms: since.as_u64(),
                action,
            })
            .collect()
    }

    /// One terminal of a member's as the board shows it: its pane (running, or ended with its
    /// last screen kept), what its harness reports, and why it is not getting on, when it is
    /// not. While a start of its member waits for an end ([`start_waits_for_an_end`]) only what
    /// is so is said, not how to start it again.
    fn terminal_shown(
        &self,
        member: &Member,
        key: PaneKey,
        viewer: Viewer,
        start_waits: bool,
        unread: usize,
        newest: Option<i64>,
    ) -> Result<Shown, BoardError> {
        let for_the_person = viewer.for_the_person();
        let has_place = self.has_place_for(member, key);
        let (named, started_on, never_reported, start_error, ended_unread, stopping, spent, held_on_close) = {
            let slots = self.slots();
            let slot = slots.get(&key);
            (
                slot.and_then(|s| s.live.as_ref().map(|live| live.pane_id.clone()).or_else(|| s.ended_pane.clone())),
                slot.and_then(|s| s.live.as_ref().map(|live| live.started_on.0.clone())),
                slot.is_some_and(|s| s.live.as_ref().is_some_and(|live| live.telling.never_reported())),
                slot.and_then(|s| s.start_error.clone()),
                slot.is_some_and(|s| s.ended_unread),
                slot.is_some_and(says_its_stop),
                // Started again for its lost board link once, or ended for that and not started:
                // nothing that is written to it has the board start it once more.
                slot.is_some_and(|s| s.link_incident.is_some_and(|incident| incident.relaunched)),
                slot.is_some_and(|s| matches!(s.link_restart, Some(lifecycle::LinkRestart::Held))),
            )
        };
        // Looked up once, with the slots let go, for all that is said of it below. One that ended
        // by itself is still held, with its last screen; one that was closed is not, and the ID
        // its slot may still name it by is of no screen.
        let pane = named.and_then(|id| self.panes.get(&id)).map(|pane| pane.snapshot());
        let pane_id = pane.as_ref().map(|snapshot| snapshot.pane_id.clone());
        // The command that shows its last screen, where it has one: a task's names the task.
        // Only the person is told it; other viewers are told only the user can inspect the
        // terminal. With no pane there is nothing to look at, and why it is so is said alone.
        let screen = pane_id.as_ref().map(|_| match key.task {
            Some(task) if !member.standing() => {
                format!("cf4 screen {} {}", member.name, cf_proto::board::task_label(task))
            }
            _ => format!("cf4 screen {}", member.name),
        });
        let look = |why: &str, at: &str| match &screen {
            None => why.to_owned(),
            Some(screen) if for_the_person => format!("{why}; {at}: {screen}"),
            Some(_) => format!("{why}; only the user can inspect the terminal"),
        };
        let reason = |why: Hold| {
            if for_the_person {
                why.reason()
            } else {
                why.reason_for_a_member()
            }
        };
        let start_error = start_error.map(|why| {
            if !for_the_person {
                PRIVATE_START_ERROR.to_owned()
            } else if why == ENDED_AS_IT_STARTED {
                look(&why, "last screen")
            } else {
                why
            }
        });
        let live = pane.filter(|snapshot| snapshot.alive);
        let running = live.is_some();
        // As the board takes it (`LivePane::taken`): a block that waits on nobody is none.
        let status = live.and_then(|snapshot| self.taken(key, &snapshot.pane_id, snapshot.root_status));
        let status = status.map(|mut status| {
            // A harness whose line while it works is its conversation's title (agy, `BUC-04`):
            // what it is doing is not said, and the title is no news of it.
            let title =
                started_on.as_deref().and_then(|id| self.harnesses.get(id)).is_some_and(|h| h.working_line_is_title());
            if status.state == ProgramState::Working && title {
                status.msg = None;
            }
            status
        });
        let waits_for_resume =
            !running && !held_on_close && !member.stopped && self.is_member_paused(member) && has_place;
        let held = if waits_for_resume && !stopping {
            // The project and availability already say paused. Keep the guidance on an unresolved stop.
            None
        } else if waits_for_resume {
            // Archived, it is restored before it is resumed.
            let archived = self.board.ledger().project(member.project_id)?.is_some_and(|project| project.archived);
            Some(
                match (archived, for_the_person) {
                    (true, true) => "project is archived; restore with: cf4 project restore",
                    (true, false) => "project is archived; only the user can restore it",
                    (false, true) => "project is paused; resume with: cf4 project resume",
                    (false, false) => "project is paused; only the user can resume it",
                }
                .to_owned(),
            )
        } else if !running && !member.stopped && self.board.ledger().member_block(member.id)?.is_some() {
            Some(
                if self.start_blocked(key).is_some() {
                    if for_the_person {
                        "Blocked until the previous terminal stops"
                    } else {
                        "Blocked; only the user can stop it"
                    }
                } else {
                    "Blocked"
                }
                .to_owned(),
            )
        } else if unread == 0 {
            if member.stopped || !has_place {
                None
            } else if running {
                // Nothing waits, and nothing could be told it if it did.
                never_reported.then(|| look(reason(Hold::NeverReported), "see"))
            } else if let Some(why) = start_error {
                Some(why)
            } else if stopping {
                // No start would be taken now: its board link's reason says what is.
                None
            } else {
                self.board.under_way_with_nothing_to_read(member, key.task)?.map(|task| {
                    let task_id = task.id;
                    let label = cf_proto::board::task_label(task_id);
                    let exited = format!("terminal exited while {label} is in progress");
                    let ledger = self.board.ledger();
                    let stop_unproven = self.start_blocked(key).is_some()
                        || self.slots().get(&key).is_some_and(|s| s.ends_unconfirmed)
                        || ledger.stop_unproven(member.id, Some(task_id)).unwrap_or(true);
                    let failed_twice = self.slots().get(&key).is_some_and(|s| s.failed_starts >= START_TRIES);
                    let pending_handoff = ledger.pending_handoff_get(task_id).ok().flatten();
                    let interrupted_or_moving = pending_handoff.is_some();
                    if start_waits {
                        exited
                    } else if stop_unproven || pending_handoff.is_some_and(|h| h.blocked) {
                        if for_the_person {
                            exited
                        } else {
                            format!("{exited}; only the user can stop it")
                        }
                    } else if interrupted_or_moving || spent || failed_twice {
                        if for_the_person {
                            format!("{exited}; restart with: cf4 team start {}", member.name)
                        } else {
                            format!("{exited}; only the user can start it")
                        }
                    } else if for_the_person {
                        format!("{exited}; restart with: cf4 team start {}", member.name)
                    } else {
                        format!("{exited}; a message to @{} about {label} restarts it", member.name)
                    }
                })
            }
        } else if !has_place {
            Some("no active task; unread messages will be read with the next task".to_owned())
        } else if member.stopped {
            let stopped = if for_the_person { "stopped by you" } else { "stopped by the user" };
            Some(if start_waits {
                stopped.to_owned()
            } else if for_the_person {
                format!("{stopped}; start again with: cf4 team start {}", member.name)
            } else {
                format!("{stopped}; only the user can start it")
            })
        } else {
            let from_pane = self
                .slots()
                .get(&key)
                .and_then(|slot| slot.live.as_ref())
                .map(|live| live.telling.held(self.uptime_ms().as_u64(), newest));
            match from_pane {
                Some(Some(
                    why @ (Hold::NeverReported
                    | Hold::Silent
                    | Hold::ToldNotStarted
                    | Hold::ToldNotRead
                    | Hold::ScreenOpen
                    | Hold::DoorNotTaken
                    | Hold::DraftUnsure
                    | Hold::ThreadUnconfirmed
                    | Hold::ReminderUnresolved
                    | Hold::DoorFailed),
                )) => Some(look(reason(why), "see")),
                Some(why) => why.map(|why| reason(why).to_owned()),
                None => match start_error {
                    Some(why) if ended_unread && for_the_person => Some(look(&why, "see")),
                    Some(why) => Some(why),
                    // Its board link's reason says what is: no start of it is on its way.
                    None if stopping || spent => None,
                    None => Some(Hold::NoPane.reason().to_owned()),
                },
            }
        };
        Ok(Shown { pane_id, running, status, held })
    }

    pub(super) fn view(&self, project: &Project, caller: &Caller) -> Result<BoardView, BoardError> {
        // Persisted `--blind` (`B2`, `T-1639` #7): return ONLY project header + own neutral
        // `blind_task_view` (empty `members`, `unread_for_you: 0`, neutralized `change: 0`,
        // `pending_approvals: None`, stripped `checks`) BEFORE reading host-wide activity counters.
        if let Some(own_blind) = self.board.blind_caller_task(caller)? {
            return self.board.blind_board_view(project, caller, &own_blind);
        }
        // Read before the board is: the board may then be newer than its number says, which
        // costs one more asking, and never older.
        let change = self.changes.load(std::sync::atomic::Ordering::SeqCst);
        let ledger = self.board.ledger();
        let team = ledger.members(project.id)?;
        let mut members = Vec::new();
        let board_viewer = Viewer::for_board(caller);
        for member in &team {
            if matches!(caller, Caller::Member(viewer) if hidden_from(viewer, member)) {
                continue;
            }
            members.push(self.member_view(member, board_viewer)?);
        }
        let raw_tasks = ledger.tasks(project.id)?;
        let mut tasks = self.board.task_views(project.id, &raw_tasks)?;
        if !may_see_checks(caller) {
            for task in &mut tasks {
                task.checks.clear();
            }
        }
        self.board.stamp_task_owners(project.id, caller, &raw_tasks, &mut tasks)?;
        if matches!(caller, Caller::Member(_)) {
            for task in &mut tasks {
                task.slot_wait = task.slot_wait.take().and_then(scope_slot_wait);
            }
        }
        let pending_approvals = if matches!(caller, Caller::Person) {
            let pending = ledger.pending_approvals(project.id)?;
            if pending.is_empty() {
                None
            } else {
                Some(self.board.message_views(project.id, &pending)?)
            }
        } else {
            None
        };
        Ok(BoardView {
            project: self.project_shown(project, caller),
            members,
            tasks,
            // The person's unread count is the person's alone: a member is never shown it.
            unread_for_you: match caller {
                Caller::Person => u32::try_from(ledger.unread_for_person_count(project.id)?).unwrap_or(u32::MAX),
                Caller::Member(_) => 0,
            },
            change,
            pending_approvals,
            // The Default Team is the person's: a member is told nothing of it.
            default_team_differing: match caller {
                Caller::Person => self.default_team_differing(&team),
                Caller::Member(_) => Vec::new(),
            },
            // The person's, sealed positions and all, and no member's.
            consensus: match caller {
                Caller::Person => {
                    let (mut rounds, total) =
                        self.board.consensus_recent(caller, project, CONSENSUS_RECENT_ROUNDS_LIMIT)?;
                    self.stamp_consensus_live(caller, project, &mut rounds)?;
                    Some(ConsensusView { rounds, total_rounds: Some(total) })
                }
                Caller::Member(_) => None,
            },
            routines_attention: match caller {
                Caller::Person => Some(self.board.routines_attention(project)?),
                Caller::Member(_) => None,
            },
        })
    }

    /// Every Consensus round the caller may read.
    pub(super) fn consensus_rounds(
        &self,
        caller: &Caller,
        project: &Project,
    ) -> Result<Vec<ConsensusRoundView>, BoardError> {
        let mut rounds = self.board.consensus_list(caller, project)?;
        self.stamp_consensus_live(caller, project, &mut rounds)?;
        Ok(rounds)
    }

    /// The reply to a call about one Consensus round.
    pub(super) fn consensus_round(
        &self,
        caller: &Caller,
        project: &Project,
        mut round: ConsensusRoundView,
        amended: bool,
    ) -> Result<BoardReply, BoardError> {
        self.stamp_consensus_live(caller, project, std::slice::from_mut(&mut round))?;
        Ok(BoardReply::ConsensusRound { round, amended })
    }

    /// Adds, for the person alone, what the terminal of each participant whose reply is awaited does
    /// now, where the active round is one of `rounds`.
    fn stamp_consensus_live(
        &self,
        caller: &Caller,
        project: &Project,
        rounds: &mut [ConsensusRoundView],
    ) -> Result<(), BoardError> {
        let active = rounds.iter_mut().find(|round| round.state == ConsensusRoundState::Active);
        let Some(round) = active.filter(|_| *caller == Caller::Person) else {
            return Ok(());
        };
        let awaited = |part: &&mut ConsensusParticipantView| part.status == ConsensusParticipantStatus::Pending;
        for part in round.participants.iter_mut().filter(awaited) {
            if let Some(member) = self.board.ledger().member_by_name(project.id, &part.member)? {
                (part.live_state, part.block_reason) = self.consensus_live(&member)?;
            }
        }
        Ok(())
    }

    /// What a participant whose reply is awaited does now, and why where it waits for the person.
    fn consensus_live(&self, member: &Member) -> Result<(ConsensusParticipantLiveState, Option<String>), BoardError> {
        let shown = self.member_view(member, Viewer::Person)?;
        let slots = self.slots();
        let slot = slots.get(&PaneKey::own(member.id));
        let unsent = slot.and_then(|slot| slot.live.as_ref()).is_some_and(|live| live.telling.unsent_input());
        let start_error = slot.and_then(|slot| slot.start_error.as_deref());
        Ok(live_state_of(&shown, unsent, start_error))
    }
}

/// What a terminal shown as `shown`, with something of the person's `unsent` in its prompt, says of a
/// participant whose reply is awaited. One that nothing starts again but the person waits for the
/// person.
fn live_state_of(
    shown: &MemberView,
    unsent: bool,
    start_error: Option<&str>,
) -> (ConsensusParticipantLiveState, Option<String>) {
    let blocked = |why: &str| (ConsensusParticipantLiveState::Blocked, Some(why.to_owned()));
    let status = shown.status.as_ref();
    let state = status.map(|status| status.state);
    match (&shown.availability, state) {
        (Availability::Blocked { kind: LimitKind::Credit, .. }, _) => blocked("out of credit"),
        (Availability::Blocked { .. }, _) => blocked("usage limit reached"),
        (Availability::Stopped, _) => blocked("stopped by you"),
        (Availability::Paused, _) => blocked("the project is paused"),
        (_, Some(ProgramState::Blocked)) => {
            blocked(status.and_then(|status| status.msg.as_deref()).unwrap_or(Hold::Blocked.reason()))
        }
        (_, Some(ProgramState::Error)) => blocked(Hold::Errored.reason()),
        _ if unsent => (ConsensusParticipantLiveState::UnsentDraft, None),
        (_, Some(ProgramState::Working)) => (ConsensusParticipantLiveState::Working, None),
        _ => match start_error {
            Some(why) => blocked(why),
            None => (ConsensusParticipantLiveState::Idle, None),
        },
    }
}

/// Only the person and the Chief see check references on explicit reads.
pub(super) fn may_see_checks(caller: &Caller) -> bool {
    match caller {
        Caller::Person => true,
        Caller::Member(member) => member.standing() && member.role.coordinates(),
    }
}

/// Strips non-blocking `checks` from any [`TaskView`] embedded in `reply` so `checks` NEVER
/// appear in mutation replies, `operation_receipts`, non-coordinator reads, or blind views.
pub(super) fn strip_checks_from_reply(reply: &mut BoardReply) {
    match reply {
        BoardReply::Board { board } => {
            for task in &mut board.tasks {
                task.checks.clear();
            }
        }
        BoardReply::Task { task } | BoardReply::Accept { task } | BoardReply::TaskCancelled { task, .. } => {
            task.checks.clear();
        }
        _ => {}
    }
}

/// Neutralizes project-global sequence/change handles inside a [`BoardReply`] returned to a blind
/// task caller — covering BOTH fresh replies AND historical receipts persisted before
/// `BLIND_MEMORY_HANDLE` masking (`T-1639` #7, `T-1660`).
pub(super) fn mask_blind_reply(reply: &mut BoardReply) {
    match reply {
        BoardReply::MemorySaved { saved } => {
            saved.handle = cf_engine::BLIND_MEMORY_HANDLE.to_owned();
            saved.supersedes = None;
            saved.detached_specs.clear();
        }
        BoardReply::MemoryWithdrawn { withdrawn } => {
            withdrawn.handle = cf_engine::BLIND_MEMORY_HANDLE.to_owned();
            withdrawn.detached_specs.clear();
        }
        BoardReply::Board { board } => {
            board.change = 0;
        }
        _ => {}
    }
}

/// Only the person sees diagnostic detail. Scope fresh and replayed replies identically.
/// Uses exhaustive matching on BoardReply, Coverage and SlotWait, and
/// exhaustive struct destructuring on `BoardView`, `MemberView`, `TerminalView`, `Osc7501Record`,
/// `TaskView`, `TaskRefusalView` (no `_ =>` and no `..`) so any future variant or field fails to
/// compile until explicitly classified.
pub(super) fn scope_reply(caller: &Caller, reply: BoardReply) -> BoardReply {
    if caller.reads_diagnostics() {
        return reply;
    }
    scope_reply_non_diagnostic(reply, Viewer::for_board(caller))
}

/// Deferred task receipts capture only the diagnostics permission, never a Chief's board access.
pub(super) fn scope_reply_for_flag(reads_diagnostics: bool, reply: BoardReply) -> BoardReply {
    if reads_diagnostics {
        return reply;
    }
    scope_reply_non_diagnostic(reply, Viewer::Member)
}

fn scope_status(status: cf_proto::Osc7501Record) -> cf_proto::Osc7501Record {
    let cf_proto::Osc7501Record { state, kind, app: _, id, progress, msg: _, blocked_seq } = status;
    cf_proto::Osc7501Record { state, kind, app: None, id, progress, msg: None, blocked_seq }
}

fn scope_terminal(terminal: TerminalView) -> TerminalView {
    let TerminalView { task, pane_id, running, status, held, launch_warning: _, harness: _ } = terminal;
    TerminalView { task, pane_id, running, status: status.map(scope_status), held, launch_warning: None, harness: None }
}

fn scope_member(member: MemberView) -> MemberView {
    scope_board_member(member, Viewer::Member)
}

fn scope_board_member(member: MemberView, viewer: Viewer) -> MemberView {
    let MemberView {
        name,
        role,
        stored_role,
        tier,
        harness: _,
        model: _,
        effort: _,
        model_name: _,
        args: _,
        pane_id,
        running,
        status,
        unread,
        held,
        stopped,
        started_on: _,
        restarts_at_rest,
        switching_to: _,
        at_rest,
        pending_switch: _,
        note: _,
        launch_warning: _,
        terminals,
        off,
        mut availability,
        board_links,
        limit: _,
        is_consensus_coordinator,
        in_consensus: _,
    } = member;
    if let Availability::Blocked { actions, .. } = &mut availability {
        actions.clear();
    }
    MemberView {
        name,
        role,
        stored_role,
        tier,
        harness: String::new(),
        model: None,
        effort: None,
        model_name: None,
        args: Vec::new(),
        pane_id,
        running,
        status: status.map(scope_status),
        unread,
        held,
        stopped,
        started_on: None,
        restarts_at_rest,
        switching_to: None,
        at_rest,
        pending_switch: None,
        note: None,
        launch_warning: None,
        terminals: terminals.into_iter().map(scope_terminal).collect(),
        off,
        availability,
        board_links,
        limit: None,
        is_consensus_coordinator: viewer == Viewer::ChiefBoard && is_consensus_coordinator,
        in_consensus: false,
    }
}

fn scope_coverage(coverage: cf_proto::Coverage) -> cf_proto::Coverage {
    use cf_proto::Coverage;
    match coverage {
        Coverage::Held { not_moved_to } => Coverage::Held { not_moved_to },
        Coverage::Moving { to } => Coverage::Moving { to },
        Coverage::Blocked { to } => Coverage::Blocked { to },
        Coverage::Moved { to, by } => Coverage::Moved { to, by },
    }
}

fn scope_task_refusal(refusal: cf_proto::TaskRefusalView) -> cf_proto::TaskRefusalView {
    let cf_proto::TaskRefusalView { member, heading: _, at_ms, coverage } = refusal;
    cf_proto::TaskRefusalView { member, heading: "On hold".to_owned(), at_ms, coverage: scope_coverage(coverage) }
}

fn scope_slot_wait(wait: cf_proto::SlotWait) -> Option<cf_proto::SlotWait> {
    use cf_proto::SlotWait;
    Some(match wait {
        SlotWait::Empty => SlotWait::Empty,
        SlotWait::Blocked { member } => SlotWait::Blocked { member },
        SlotWait::QuotaThreshold { .. } => return None,
        SlotWait::Stopped { member } => SlotWait::Stopped { member },
        SlotWait::Busy { member, holding } => SlotWait::Busy { member, holding },
        SlotWait::Resting { member, until_ms: _ } => SlotWait::Resting { member, until_ms: None },
    })
}

fn scope_task(task: cf_proto::TaskView) -> cf_proto::TaskView {
    let cf_proto::TaskView {
        id,
        title,
        brief,
        state,
        assignee,
        result,
        changed_at_ms,
        routed,
        needs,
        continue_from,
        slot_wait,
        answer_queued,
        refusal,
        cancelled_needs,
        owner,
        caller_owns,
        outcome,
        outcome_needs,
        checks,
        blind,
    } = task;
    cf_proto::TaskView {
        id,
        title,
        brief,
        state,
        assignee,
        result,
        changed_at_ms,
        routed,
        needs,
        continue_from,
        slot_wait: slot_wait.and_then(scope_slot_wait),
        answer_queued,
        refusal: refusal.map(scope_task_refusal),
        cancelled_needs,
        owner,
        caller_owns,
        outcome,
        outcome_needs,
        checks,
        blind,
    }
}

fn scope_board(board: BoardView, viewer: Viewer) -> BoardView {
    let BoardView {
        project,
        members,
        tasks,
        unread_for_you,
        change,
        pending_approvals,
        default_team_differing,
        consensus: _,
        routines_attention: _,
    } = board;
    BoardView {
        project,
        members: members.into_iter().map(|member| scope_board_member(member, viewer)).collect(),
        tasks: tasks.into_iter().map(scope_task).collect(),
        unread_for_you,
        change,
        pending_approvals,
        default_team_differing,
        consensus: None,
        routines_attention: None,
    }
}

/// Layouts before 48 could tell the Chief to reassign held work. Keep the
/// original note in the ledger and show current guidance on member reads.
pub(super) fn scope_held_note(body: &mut String) {
    let Some((task, _)) = body.split_once(" is on hold with @") else { return };
    let Some((status, advice)) = body.split_once(" A note does not retry it. Reassign ") else { return };
    if advice.strip_prefix(task).is_some_and(|rest| rest.starts_with(" by role and tier, keeping its progress,")) {
        *body = format!(
            "{status} A note does not retry it. You can cancel {task}, or tell the user if it is needed sooner."
        );
    }
}

fn scope_messages(mut messages: Vec<cf_proto::MessageView>) -> Vec<cf_proto::MessageView> {
    for msg in &mut messages {
        if msg.from == cf_proto::board::BOARD && msg.kind == cf_proto::MessageKind::Note && msg.task_id.is_some() {
            scope_held_note(&mut msg.body);
        }
    }
    messages
}

fn scope_reply_non_diagnostic(reply: BoardReply, board_viewer: Viewer) -> BoardReply {
    match reply {
        BoardReply::Projects { projects } => BoardReply::Projects { projects },
        BoardReply::Project { project } => BoardReply::Project { project },
        BoardReply::ProjectRenamed { project, was } => BoardReply::ProjectRenamed { project, was },
        BoardReply::ProjectDescribed { project } => BoardReply::ProjectDescribed { project },
        BoardReply::ProjectRemoved { project, ended, all_ended } => {
            BoardReply::ProjectRemoved { project, ended, all_ended }
        }
        BoardReply::History { text, page, pages, items, earlier } => {
            BoardReply::History { text, page, pages, items, earlier }
        }
        BoardReply::MemberSwitched { member, start } => {
            BoardReply::MemberSwitched { member: scope_member(member), start }
        }
        BoardReply::MemberChanged { member } => BoardReply::MemberChanged { member: scope_member(member) },
        BoardReply::ProjectStarted { project, chief_failed, not_started } => {
            BoardReply::ProjectStarted { project, chief_failed, not_started }
        }
        BoardReply::QuotaRetries { requested } => BoardReply::QuotaRetries { requested },
        BoardReply::ProjectResumed { project, started, not_started } => {
            BoardReply::ProjectResumed { project, started, not_started }
        }
        BoardReply::ProjectClosed { project, ended, all_ended } => {
            BoardReply::ProjectClosed { project, ended, all_ended }
        }
        BoardReply::ProjectArchived { project } => BoardReply::ProjectArchived { project },
        BoardReply::ProjectRestored { project } => BoardReply::ProjectRestored { project },
        BoardReply::Harnesses { harnesses } => BoardReply::Harnesses { harnesses },
        BoardReply::Models { harness, listing, read } => BoardReply::Models { harness, listing, read },
        BoardReply::Member { member } => BoardReply::Member { member: scope_member(member) },
        BoardReply::MemberStopped { member, all_ended } => {
            BoardReply::MemberStopped { member: scope_member(member), all_ended }
        }
        BoardReply::MemberRemoved { name } => BoardReply::MemberRemoved { name },
        BoardReply::MemberStarted { member, failed } => {
            BoardReply::MemberStarted { member: scope_member(member), failed }
        }
        BoardReply::Board { board } => BoardReply::Board { board: scope_board(board, board_viewer) },
        BoardReply::Task { task } => BoardReply::Task { task: scope_task(task) },
        BoardReply::Message { message, queued_while_working } => BoardReply::Message { message, queued_while_working },
        BoardReply::ForYou { messages } => BoardReply::ForYou { messages },
        BoardReply::Heard => BoardReply::Heard,
        BoardReply::TeamNews { news, revision } => BoardReply::TeamNews { news, revision },
        BoardReply::MidTurn { count, read_role } => BoardReply::MidTurn { count, read_role },
        BoardReply::LogPage { messages, has_more } => {
            BoardReply::LogPage { messages: scope_messages(messages), has_more }
        }
        BoardReply::Inbox { messages, brief, standing, more, again } => {
            BoardReply::Inbox { messages: scope_messages(messages), brief, standing, more, again }
        }
        BoardReply::Accept { task } => BoardReply::Accept { task: scope_task(task) },
        BoardReply::TaskCancelled { task } => BoardReply::TaskCancelled { task: scope_task(task) },
        BoardReply::RoleBrief { brief, revision } => BoardReply::RoleBrief { brief, revision },
        BoardReply::TasksDeleted { deleted, kept } => BoardReply::TasksDeleted { deleted, kept },
        BoardReply::SpecsTree { tree } => BoardReply::SpecsTree { tree },
        BoardReply::SpecsFile { file } => BoardReply::SpecsFile { file },
        BoardReply::ThreadRules { settings, notified } => BoardReply::ThreadRules { settings, notified },
        BoardReply::RuleSets { sets, block_max_bytes, built_in } => {
            BoardReply::RuleSets { sets, block_max_bytes, built_in }
        }
        BoardReply::RuleSetSaved { set, sets, block_max_bytes, built_in } => {
            BoardReply::RuleSetSaved { set, sets, block_max_bytes, built_in }
        }
        BoardReply::RuleSetDeleted { id, sets, block_max_bytes, built_in } => {
            BoardReply::RuleSetDeleted { id, sets, block_max_bytes, built_in }
        }
        BoardReply::DefaultTeam { members, revision } => BoardReply::DefaultTeam { members, revision },
        BoardReply::DefaultTeamSaved { members, revision, updated_projects } => {
            BoardReply::DefaultTeamSaved { members, revision, updated_projects }
        }
        BoardReply::DefaultCounsel { config } => BoardReply::DefaultCounsel { config },
        BoardReply::Members { members } => {
            BoardReply::Members { members: members.into_iter().map(scope_member).collect() }
        }
        BoardReply::Screen { member, task, text } => BoardReply::Screen { member, task, text },
        BoardReply::MemorySearch { hits, total_matched, truncated } => {
            BoardReply::MemorySearch { hits, total_matched, truncated }
        }
        BoardReply::MemorySaved { saved } => BoardReply::MemorySaved { saved },
        BoardReply::MemoryWithdrawn { withdrawn } => BoardReply::MemoryWithdrawn { withdrawn },
        BoardReply::BrowserAction { result } => BoardReply::BrowserAction { result },
        BoardReply::BrowserDiagnostic { result } => BoardReply::BrowserDiagnostic { result },
        BoardReply::DesktopRun { result } => BoardReply::DesktopRun { result },
        BoardReply::DesktopStatus { snapshot, availability } => BoardReply::DesktopStatus { snapshot, availability },
        BoardReply::DesktopDone { snapshot } => BoardReply::DesktopDone { snapshot },
        BoardReply::NativeSpecs { specs } => BoardReply::NativeSpecs { specs },
        BoardReply::NativeSpec { spec } => BoardReply::NativeSpec { spec },
        BoardReply::NativeSpecExport { bundle } => BoardReply::NativeSpecExport { bundle },
        BoardReply::ConsensusRounds { rounds } => BoardReply::ConsensusRounds { rounds },
        BoardReply::ConsensusSearch { rounds, total_matches, has_more } => {
            BoardReply::ConsensusSearch { rounds, total_matches, has_more }
        }
        BoardReply::ConsensusRound { round, amended } => BoardReply::ConsensusRound { round, amended },
        BoardReply::Routines { routines } => BoardReply::Routines { routines },
        BoardReply::RoutineRuns { runs, has_more } => BoardReply::RoutineRuns { runs, has_more },
        BoardReply::RoutinePreview { next_at_ms } => BoardReply::RoutinePreview { next_at_ms },
        BoardReply::Routine { routine } => BoardReply::Routine { routine },
        BoardReply::RoutineRemoved { id } => BoardReply::RoutineRemoved { id },
    }
}

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use cf_base::time::ManualClock;
    use cf_harness::{Flag, LaunchSpec, StatusSource};

    use super::super::member_link::{fixture, LinkLoss};
    use super::super::tests::{dummy_live_pane, make_runtime_with, member_on, project_of, routed_task_on};
    use super::*;

    const AT: u64 = 1_000_000;
    const FOR_PERSON: &str = "no screen is available; check this member's status and holds on the Board";
    const FOR_AGENT: &str =
        "no screen is available; only the user can check this member's status and holds on the Board";
    const LOOK: &str = "only the user can inspect the terminal";
    const NOT_INSTALLED: &str = "cf4-test-not-installed is not installed";

    /// A harness whose program is not installed.
    #[derive(Default)]
    struct NotInstalled {
        launches: AtomicUsize,
    }

    impl Harness for NotInstalled {
        fn id(&self) -> &'static str {
            "mock"
        }

        fn flags(&self) -> &'static [Flag] {
            &[]
        }

        fn launch(&self, _member: &MemberLaunch<'_>) -> LaunchSpec {
            self.launches.fetch_add(1, Ordering::Relaxed);
            LaunchSpec {
                program: "cf4-test-not-installed".to_owned(),
                args: Vec::new(),
                env: Vec::new(),
                files: Vec::new(),
                door: DeliveryDoor::TypedLine { enter_after_ms: 250 },
                status: StatusSource { settle_ms: 0, first_turn_within_ms: 0, passive_permission_block: None },
                briefed: true,
                conversation: Named::NotKept,
            }
        }
    }

    struct Team {
        rt: Arc<BoardRuntime>,
        project: Project,
        _tmp: tempfile::TempDir,
    }

    impl Team {
        fn runtime(harness: Arc<NotInstalled>) -> (Arc<BoardRuntime>, tempfile::TempDir) {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/test-scratch");
            std::fs::create_dir_all(&root).unwrap();
            let tmp = tempfile::tempdir_in(cf_base::paths::canonical(root).unwrap()).unwrap();
            let rt = make_runtime_with(tmp.path(), Arc::new(ManualClock::at(AT)), vec![harness]);
            (rt, tmp)
        }

        fn new() -> Self {
            let (rt, tmp) = Self::runtime(Arc::default());
            let project = project_of(&rt, tmp.path(), "p");
            Self { rt, project, _tmp: tmp }
        }

        /// Let the board capture the detached run and its conversation, then confirm its end.
        fn after_loss(name: &str, role: MemberRole, harness: Arc<NotInstalled>) -> (Self, Member, PaneKey) {
            let (rt, tmp) = Self::runtime(harness);
            let runs = fixture::Team::with_runtime(tmp.path(), rt.clone());
            let pane = runs.spawn(name, role);
            let key = pane.key;
            let member = rt.board.ledger().member(key.member).unwrap().unwrap();
            let project = rt.board.ledger().project(member.project_id).unwrap().unwrap();
            let (scope, conn) = runs.ready(&pane);
            conn.close();
            rt.member_closed(&scope);
            let (generation, due) = {
                let mut slots = rt.slots();
                let live = slots.get_mut(&key).unwrap().live.as_mut().unwrap();
                live.telling.status(0, Some(ProgramState::Idle));
                (live.run_gen().unwrap(), live.link_deadline().unwrap())
            };
            // The fixture issued this grant directly.
            rt.run_gen.store(generation, Ordering::Relaxed);
            let taken = rt.take_lost_link(key, pane.handle.pane_id(), generation, due).unwrap();
            rt.end_lost_link(&taken);
            assert!(rt.slots()[&key].link_start_owed);
            (Self { rt, project, _tmp: tmp }, member, key)
        }

        fn member(&self, name: &str, role: MemberRole) -> Member {
            member_on(&self.rt, &self.project, name, role, "mock", None)
        }

        fn task(&self, member: &Member) -> PaneKey {
            routed_task_on(&self.rt, &self.project, member)
        }

        fn queue(&self, key: PaneKey) {
            let message = cf_ledger::NewMessage {
                project_id: self.project.id,
                to: Party::Member(key.member),
                from: Party::Person,
                task_id: key.task,
                kind: cf_proto::MessageKind::Note,
                body: "Read me.",
                reply_to: None,
                subject_member_id: None,
            };
            self.rt.board.ledger().message_add(&message, 1).unwrap();
        }

        fn view(&self, member: &Member, viewer: Viewer) -> MemberView {
            self.rt.member_view(member, viewer).unwrap()
        }

        /// What `cf4 screen <member> [<T-n>]` shows the person of `key`'s terminal.
        fn screen(&self, member: &Member, key: PaneKey) -> Result<String, BoardError> {
            let call = BoardCall::Screen { member: member.name.clone(), task_id: label(key) };
            self.rt.handle(None, Some(&self.project.slug), None, None, call).map(|reply| match reply {
                BoardReply::Screen { text, .. } => text,
                reply => panic!("{reply:?}"),
            })
        }

        /// A pane of the test's own: it says `says`, then stays until it is given a line.
        fn pane(&self, says: &str) -> Arc<PaneHandle> {
            let mut config = PaneConfig::new("/bin/sh", self.project.dir.clone()).with_env(self.rt.env());
            config.args = vec!["-c".to_owned(), format!("echo '{says}'; read -r line")];
            config.inherit = Some(Vec::new());
            let id = self.rt.panes.spawn(config).unwrap();
            self.rt.panes.get(&id).unwrap()
        }

        /// One whose program is over, its last screen kept.
        async fn ended(&self, says: &str) -> Arc<PaneHandle> {
            let pane = self.pane(says);
            end(&pane).await;
            pane
        }

        /// A terminal in `key`, started again for its lost board link.
        fn restarted(&self, key: PaneKey, says: &str) -> Arc<PaneHandle> {
            let pane = self.pane(says);
            let live = Some(run(pane.pane_id()));
            self.rt.slots().insert(key, TerminalSlot { live, ..ended_by_the_board(false, None) });
            pane
        }
    }

    impl Drop for Team {
        fn drop(&mut self) {
            self.rt.panes.kill_all();
        }
    }

    /// Gives `pane` the line it waits for, and waits until its program is over.
    async fn end(pane: &PaneHandle) {
        let mut ends = pane.subscribe_lifecycle();
        pane.write_input(b"\n").unwrap();
        let exited = async { while !matches!(ends.recv().await.unwrap(), PaneLifecycleEvent::Exited { .. }) {} };
        tokio::time::timeout(Duration::from_secs(90), exited).await.expect("it ends once it has its line");
    }

    fn label(key: PaneKey) -> Option<String> {
        key.task.map(cf_proto::board::task_label)
    }

    /// The name of `key`'s terminal as `cf4 screen` takes it.
    fn named(member: &Member, key: PaneKey) -> String {
        label(key).map_or_else(|| member.name.clone(), |task| format!("{} {task}", member.name))
    }

    /// A run whose board link is lost.
    fn run(pane_id: &str) -> LivePane {
        let mut live = dummy_live_pane(pane_id, "rg-1", Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0));
        let mut link = MemberLink::pending(1, MemberRole::Worker, EpochMs::from_raw(AT));
        link.state = LinkState::Lost(LinkLoss::ConnectionClosed);
        live.link = Some(link);
        live
    }

    /// Ended by the board for its lost board link, with nothing running since: its one start
    /// was not made, or `failed`. `kept` is the pane that ended by itself, if one did.
    fn ended_by_the_board(failed: bool, kept: Option<&str>) -> TerminalSlot {
        let link_incident = Some(LinkIncident {
            noticed: true,
            relaunched: true,
            restart_failed: failed.then_some("not said"),
            ..LinkIncident::new(text::BoardLinkNotice::Lost, EpochMs::from_raw(AT))
        });
        TerminalSlot { link_incident, ended_pane: kept.map(str::to_owned), ..Default::default() }
    }

    /// `BC-12`: a lost board link, or a restart of it that failed, sends nobody to a screen that
    /// is not there. Whose terminal it is and whether it has a screen is told by its own pane,
    /// running or kept: of the first task and of one that is not, and of a standing seat, beside
    /// another task's terminal that has a pane, or whose end is awaited. What is typed stays as it
    /// was, and no start, stop or retry is advised for it.
    #[tokio::test]
    async fn a_board_link_names_a_screen_only_where_its_own_terminal_has_one() {
        let team = Team::new();
        let (w1, chief) = (team.member("w1", MemberRole::Worker), team.member("chief", MemberRole::Chief));
        let (first, second) = (team.task(&w1), team.task(&w1));
        let own = PaneKey::own(chief.id);
        let put = |key, slot| team.rt.slots().insert(key, slot);
        let (runs, beside_runs) = (team.pane("it runs"), team.pane("the one beside it runs"));
        let (its_last, beside_last) = (team.ended("its last").await, team.ended("the last beside it").await);
        for (member, key, beside) in [(&w1, first, Some(second)), (&w1, second, Some(first)), (&chief, own, None)] {
            for sibling in ["none", "running", "kept", "awaited"] {
                let guard = StopGuard { pane_id: "p-old".to_owned(), run_gen: 1, state: StopState::EndUnconfirmed };
                let awaited = beside.is_some() && sibling == "awaited";
                if let Some(beside) = beside {
                    put(
                        beside,
                        match sibling {
                            "none" => TerminalSlot::default(),
                            "running" => {
                                let mut live = run(beside_runs.pane_id());
                                live.link = None;
                                TerminalSlot { live: Some(live), ..Default::default() }
                            }
                            "kept" => TerminalSlot {
                                ended_pane: Some(beside_last.pane_id().to_owned()),
                                ..Default::default()
                            },
                            _ => TerminalSlot {
                                stop_guard: Some(guard),
                                link_stop_since: Some(EpochMs::from_raw(AT)),
                                ..Default::default()
                            },
                        },
                    );
                }
                let kept = Some(its_last.pane_id());
                for (failed, pane) in [(false, None), (false, kept), (true, None), (true, kept)] {
                    put(key, ended_by_the_board(failed, pane));
                    let case = format!("{} beside: {sibling}, failed: {failed}, pane: {pane:?}", named(member, key));
                    let state = if failed { BoardLinkState::RestartFailed } else { BoardLinkState::Lost };
                    let word = if failed { "board link restart failed" } else { "board link lost" };
                    for viewer in [Viewer::Person, Viewer::ChiefBoard, Viewer::Member] {
                        let view = team.view(member, viewer);
                        let links = view.board_links.clone().unwrap();
                        let link = links.iter().find(|link| link.task == label(key)).unwrap();
                        assert_eq!((link.state, link.action), (state, BoardLinkAction::PersonInspect), "{case}");
                        assert_eq!(links.len(), 1 + usize::from(awaited), "{case}");

                        let shown = view.terminals.iter().find(|shown| shown.task == label(key));
                        assert_eq!(shown.is_some(), pane.is_some(), "{case}");
                        let screen = format!("see: cf4 screen {}", named(member, key));
                        let action = match (viewer, pane) {
                            (Viewer::Person, Some(_)) => screen.as_str(),
                            (Viewer::ChiefBoard | Viewer::Member, Some(_)) => LOOK,
                            (Viewer::Person, None) => FOR_PERSON,
                            (Viewer::ChiefBoard | Viewer::Member, None) => FOR_AGENT,
                        };
                        // The member's own `held` is its first terminal's, with a pane or not.
                        let is_first = key != second;
                        let held = if is_first { view.held.as_ref() } else { shown.and_then(|s| s.held.as_ref()) };
                        assert_eq!(held.is_some(), is_first || pane.is_some(), "{case}");
                        if let Some(held) = held {
                            let after = held.strip_prefix(&format!("{word}; {action}")).expect(&case);
                            assert!(after.is_empty() || after.starts_with("; "), "{case}: {held}");
                            for not in ["cf4 team stop", "board link", "screen", "inspect"] {
                                assert!(!after.contains(not), "{case}: {held}");
                            }
                        }
                        let all = serde_json::to_string(&view).unwrap();
                        assert_eq!(all.matches(&screen).count() > 0, pane.is_some() && viewer == Viewer::Person);
                        assert_eq!(all.contains("no screen is available"), is_first && pane.is_none(), "{case}");
                        assert!(viewer == Viewer::Person || !all.contains("cf4 "), "{case}: {all}");
                        // A Start is not advised by itself while a sibling's end is awaited.
                        let after_the_stop = "cf4 team stop w1 to stop all its terminals. Run cf4 team start w1 only \
                                              after the board confirms all have stopped";
                        let starts = all.matches("cf4 team start w1").count();
                        assert!(!awaited || starts == all.matches(after_the_stop).count(), "{case}: {all}");
                    }
                }
                // Running, its link lost: there is a screen, and it is this one.
                put(key, TerminalSlot { live: Some(run(runs.pane_id())), ..Default::default() });
                let view = team.view(member, Viewer::Person);
                let shown = view.terminals.iter().find(|shown| shown.task == label(key)).unwrap();
                let said = format!("board link lost; see: cf4 screen {}", named(member, key));
                assert!(shown.held.as_ref().unwrap().starts_with(&said), "{:?}", shown.held);
            }
        }
    }

    /// `BC-12`: the two ways the board's own start after a lost link leaves no pane, by that
    /// start itself: its program is not installed, or what let it be ended holds no more. There
    /// is no screen then, as asking for it says, and none is named; why it did not start is said
    /// after the link's reason, once.
    #[tokio::test]
    async fn a_restart_that_left_no_pane_names_no_screen() {
        for standing in [false, true] {
            for vetoed in [false, true] {
                let harness = Arc::new(NotInstalled::default());
                let (name, role) = if standing { ("chief", MemberRole::Chief) } else { ("w1", MemberRole::Worker) };
                let (team, member, key) = Team::after_loss(name, role, harness.clone());
                assert_eq!(key.task.is_none(), standing);
                assert_eq!(harness.launches.load(Ordering::Relaxed), 0);
                if vetoed {
                    team.rt.board.ledger().turn_began(member.id, AT).unwrap();
                }
                assert_eq!(team.rt.may_recover(&member, key), !vetoed);
                team.rt.start_for(key);
                let check_spent = || {
                    assert_eq!(harness.launches.load(Ordering::Relaxed), usize::from(!vetoed));
                    let slots = team.rt.slots();
                    let slot = &slots[&key];
                    assert!(!slot.link_start_owed);
                    assert_eq!(slot.failed_starts, 0);
                    assert!(!slot.told_unread);
                };
                check_spent();

                let (state, word) = if vetoed {
                    (BoardLinkState::Lost, "board link lost")
                } else {
                    (BoardLinkState::RestartFailed, "board link restart failed")
                };
                for (viewer, action) in [(Viewer::Person, FOR_PERSON), (Viewer::Member, FOR_AGENT)] {
                    let view = team.view(&member, viewer);
                    let links: Vec<_> = view
                        .board_links
                        .iter()
                        .flatten()
                        .map(|link| (link.task.clone(), link.state, link.action))
                        .collect();
                    assert_eq!(links, [(label(key), state, BoardLinkAction::PersonInspect)]);
                    assert_eq!((&view.pane_id, view.terminals.len()), (&None, 0));
                    let why = if vetoed {
                        String::new()
                    } else if viewer == Viewer::Member {
                        format!("; {PRIVATE_START_ERROR}")
                    } else {
                        format!("; {NOT_INSTALLED}")
                    };
                    assert_eq!(view.held, Some(format!("{word}; {action}{why}")));
                }
                let refused = team.screen(&member, key).unwrap_err().to_string();
                assert!(refused.contains("has no terminal running"), "{refused}");

                // Even with the veto lifted and work still unread, the one decision is spent.
                if vetoed {
                    team.rt.board.ledger().turn_ended(member.id).unwrap();
                }
                assert!(team.rt.may_recover(&member, key));
                team.rt.start_for(key);
                check_spent();
            }
        }
    }

    /// `BC-12`: one started again that ends early is kept to be looked at, and the command the
    /// person is given shows the last screen of that very terminal, not of the one beside it. Once
    /// that pane is closed (`PaneKill`), which leaves its ID behind in the slot, there is no screen
    /// of it, as asking for it says: it has no terminal to show, its ID is said nowhere, and
    /// whoever reads is sent to no screen. All else of the member stays as it was, the working
    /// terminal beside it least of all touched.
    #[tokio::test]
    async fn the_screen_named_for_a_restart_over_early_is_its_own_observed() {
        // Of a standing seat, and of the first of a member's two tasks and the second.
        for (standing, is_first) in [(true, true), (false, true), (false, false)] {
            let team = Team::new();
            let (name, role) = if standing { ("chief", MemberRole::Chief) } else { ("w1", MemberRole::Worker) };
            let member = team.member(name, role);
            let mut keys =
                if standing { vec![PaneKey::own(member.id)] } else { vec![team.task(&member), team.task(&member)] };
            let key = keys.remove(usize::from(!is_first));
            let beside = keys.pop().map(|beside| {
                let pane = team.restarted(beside, "the one beside it");
                team.rt.slots().get_mut(&beside).unwrap().live.as_mut().unwrap().link = None;
                (beside, pane)
            });
            let pane = team.restarted(key, "why it ended");
            end(&pane).await;
            team.rt.pane_ended(key, pane.pane_id());

            let view = team.view(&member, Viewer::Person);
            let link = view.board_links.iter().flatten().find(|link| link.task == label(key)).unwrap();
            assert_eq!(
                (link.state, link.action),
                (BoardLinkState::RestartFailed, BoardLinkAction::PersonInspect),
                "{view:?}"
            );
            let shown = view.terminals.iter().find(|shown| shown.task == label(key)).unwrap();
            assert_eq!((shown.pane_id.as_str(), shown.running), (pane.pane_id(), false));
            let look = format!("cf4 screen {}", named(&member, key));
            let held = shown.held.as_deref().unwrap();
            assert!(held.starts_with(&format!("board link restart failed; see: {look}; ")), "{held}");
            assert_eq!(held.matches(ENDED_AS_IT_STARTED).count(), 1, "{held}");
            assert!(!held.contains("no screen is available"), "{held}");
            let screen = team.screen(&member, key).unwrap();
            assert!(screen.contains("why it ended") && !screen.contains("beside"), "{screen}");

            // Closed, by what `PaneKill` calls.
            let before = [Viewer::Person, Viewer::Member].map(|viewer| (viewer, team.view(&member, viewer)));
            assert!(team.rt.panes.kill(pane.pane_id()));
            assert_eq!(team.rt.slots()[&key].ended_pane.as_deref(), Some(pane.pane_id()), "its ID is left behind");
            for (viewer, before) in before {
                let case = format!("{} {viewer:?}", named(&member, key));
                let none = if viewer == Viewer::Person { FOR_PERSON } else { FOR_AGENT };
                // What is gone from the view with its pane; everything else is as it was.
                let mut want = before;
                want.terminals.retain(|shown| shown.task != label(key));
                if is_first {
                    want.pane_id = None;
                    let why = if viewer == Viewer::Member { PRIVATE_START_ERROR } else { ENDED_AS_IT_STARTED };
                    want.held = Some(format!("board link restart failed; {none}; {why}"));
                }
                let view = team.view(&member, viewer);
                assert_eq!(view, want, "{case}");
                assert_eq!(view.terminals.len(), usize::from(!standing), "{case}");
                let all = serde_json::to_string(&view).unwrap();
                for never in [pane.pane_id(), look.as_str()] {
                    assert!(!all.contains(never), "{case}: {never} in {all}");
                }
            }
            let refused = team.screen(&member, key).unwrap_err().to_string();
            assert!(refused.contains("terminal is no longer running"), "{refused}");
            if let Some((beside, pane)) = beside {
                let view = team.view(&member, Viewer::Person);
                assert_eq!((view.terminals[0].pane_id.as_str(), view.terminals[0].running), (pane.pane_id(), true));
                let screen = team.screen(&member, beside).unwrap();
                assert!(screen.contains("the one beside it") && !screen.contains("why it ended"), "{screen}");
            }
        }
    }

    /// `BC-12`: a pane closed under its slot is no screen, whichever way the slot still names it:
    /// as kept after it ended, or as the one that runs, until its end is told. A member that ran
    /// and is over is not said to be ready to start for that, and its own reason is as it was,
    /// without the screen it named.
    #[tokio::test]
    async fn a_closed_pane_is_no_screen_and_leaves_the_rest_as_it_was() {
        for role in [MemberRole::Worker, MemberRole::Counsel, MemberRole::Chief] {
            for queued in [false, true] {
                for (live, linked) in [(false, false), (true, false), (true, true)] {
                    let team = Team::new();
                    let member = team.member("m1", role);
                    let key = if role.takes_tasks() { team.task(&member) } else { PaneKey::own(member.id) };
                    if queued {
                        team.queue(key);
                    }
                    let pane = team.ended("its last").await;
                    let mut slot = TerminalSlot::default();
                    if live {
                        let mut live = run(pane.pane_id());
                        live.link = live.link.filter(|_| linked);
                        slot.live = Some(live);
                    } else {
                        slot.ended_pane = Some(pane.pane_id().to_owned());
                    }
                    team.rt.slots().insert(key, slot);
                    let before = [Viewer::Person, Viewer::Member].map(|viewer| (viewer, team.view(&member, viewer)));
                    assert!(team.screen(&member, key).unwrap().contains("its last"));
                    assert!(team.rt.panes.kill(pane.pane_id()));
                    let see = format!("see: cf4 screen {}", named(&member, key));
                    for (viewer, before) in before {
                        let case = format!("{role:?} queued: {queued}, live: {live}, linked: {linked}, {viewer:?}");
                        assert_eq!((before.terminals.len(), before.off), (1, Some(cf_proto::Off::Ended)), "{case}");
                        assert_eq!(before.pane_id.as_deref(), Some(pane.pane_id()), "{case}");
                        // With something to read and no run, it waits for a start, as before its first.
                        let waits = before.held.as_deref() == Some(Hold::NoPane.reason());
                        assert_eq!(waits, queued && !live, "{case}");
                        let (look, none) =
                            if viewer == Viewer::Person { (see.as_str(), FOR_PERSON) } else { (LOOK, FOR_AGENT) };
                        let mut want = before;
                        (want.pane_id, want.terminals) = (None, Vec::new());
                        if linked {
                            let held = want.held.unwrap();
                            let own = held.strip_prefix(&format!("board link lost; {look}")).expect(&case);
                            want.held = Some(format!("board link lost; {none}{own}"));
                        }
                        want.held = want.held.map(|held| held.replace(&format!("; {look}"), ""));
                        assert_eq!(team.view(&member, viewer), want, "{case}");
                    }
                    assert!(team.screen(&member, key).is_err());
                }
            }
        }
    }

    /// `BC-12`: the same of a terminal closed while it runs: no screen at once, and none when its
    /// end is told, which keeps the ID of a pane that is held no more.
    #[tokio::test]
    async fn a_terminal_closed_while_it_runs_has_no_screen_before_or_after_its_end_is_told() {
        let team = Team::new();
        let w1 = team.member("w1", MemberRole::Worker);
        let key = team.task(&w1);
        let pane = team.restarted(key, "it ran");
        assert!(team.view(&w1, Viewer::Person).running);
        assert!(team.rt.panes.kill(pane.pane_id()));
        for (told, word) in [(false, "board link lost"), (true, "board link restart failed")] {
            if told {
                team.rt.pane_ended(key, pane.pane_id());
                assert_eq!(team.rt.slots()[&key].ended_pane.as_deref(), Some(pane.pane_id()));
            }
            for (viewer, none) in [(Viewer::Person, FOR_PERSON), (Viewer::Member, FOR_AGENT)] {
                let view = team.view(&w1, viewer);
                assert_eq!((view.running, view.off), (false, Some(cf_proto::Off::Ended)), "{word} {viewer:?}");
                assert_eq!((&view.pane_id, view.terminals.len()), (&None, 0), "{word} {viewer:?}");
                let held = view.held.unwrap();
                assert!(held.starts_with(&format!("{word}; {none}; ")), "{held}");
                assert!(!held.contains("cf4 screen") && !held.contains(LOOK), "{held}");
            }
            assert!(team.screen(&w1, key).is_err());
        }
    }

    /// Why a start did not come up is said whether or not there is a screen that says more: the
    /// screen is named only where there is one, also for a terminal with no board link.
    #[tokio::test]
    async fn a_failed_start_names_its_last_screen_only_where_it_is_kept() {
        let team = Team::new();
        let w1 = team.member("w1", MemberRole::Worker);
        let key = team.task(&w1);
        let look = format!("cf4 screen {}", named(&w1, key));
        let last = team.ended("its last").await;
        let unread = "harness exited 2 times in a row without reading its inbox";
        for queued in [false, true] {
            if queued {
                team.queue(key);
            }
            for (why, ended_unread, person) in [
                (ENDED_AS_IT_STARTED, false, format!("last screen: {look}")),
                (unread, true, format!("see: {look}")),
                (NOT_INSTALLED, false, String::new()),
            ] {
                for kept in [false, true] {
                    let slot = TerminalSlot {
                        start_error: Some(why.to_owned()),
                        ended_unread,
                        ended_pane: kept.then(|| last.pane_id().to_owned()),
                        ..Default::default()
                    };
                    team.rt.slots().insert(key, slot);
                    // With nothing to read, what `ended_unread` adds was never said.
                    let says_where = kept && !person.is_empty() && (queued || !ended_unread);
                    for (viewer, action) in [(Viewer::Person, person.as_str()), (Viewer::Member, LOOK)] {
                        let want = if viewer == Viewer::Member {
                            PRIVATE_START_ERROR.to_owned()
                        } else if says_where {
                            format!("{why}; {action}")
                        } else {
                            why.to_owned()
                        };
                        assert_eq!(team.view(&w1, viewer).held, Some(want), "queued: {queued}, kept: {kept}");
                    }
                }
            }
        }
    }

    impl Team {
        /// In a folder of its own under the temporary folder its run is given (`TMPDIR`), not in
        /// one shared with other runs.
        fn private() -> Self {
            let root = cf_base::paths::canonical(std::env::temp_dir()).unwrap();
            let tmp = tempfile::tempdir_in(root).unwrap();
            let rt =
                make_runtime_with(tmp.path(), Arc::new(ManualClock::at(AT)), vec![Arc::new(NotInstalled::default())]);
            let project = project_of(&rt, tmp.path(), "p");
            Self { rt, project, _tmp: tmp }
        }
    }

    /// A terminal keeps the harness it was started on, whatever its member is on by now. One that is over
    /// is said to be on what it would be started on.
    #[tokio::test]
    async fn a_terminal_says_which_harness_runs_in_it() {
        let team = Team::new();
        for (name, role) in [("w1", MemberRole::Worker), ("c1", MemberRole::Counsel)] {
            let member = team.member(name, role);
            let key = if name == "w1" { team.task(&member) } else { PaneKey::own(member.id) };
            let shown = |viewer| {
                let view = team.view(&member, viewer);
                (view.harness, view.terminals.into_iter().map(|one| (one.running, one.harness)).collect::<Vec<_>>())
            };
            let pane = team.pane("at work");
            let mut live = run(pane.pane_id());
            live.started_on.0 = "grok".to_owned();
            team.rt.slots().insert(key, TerminalSlot { live: Some(live), ..Default::default() });
            assert_eq!(shown(Viewer::Person), ("mock".to_owned(), vec![(true, Some("grok".to_owned()))]), "{name}");

            let ended_pane = Some(team.ended("its last").await.pane_id().to_owned());
            team.rt.slots().insert(key, TerminalSlot { ended_pane, ..Default::default() });
            assert_eq!(shown(Viewer::Person).1, [(false, Some("mock".to_owned()))], "{name}");
        }
    }

    #[tokio::test]
    async fn quota_and_model_details_are_private_in_replayed_replies() {
        let team = Team::new();
        let worker = team.member("w1", MemberRole::Worker);
        let key = team.task(&worker);
        let mut board = team.rt.view(&team.project, &Caller::Person).unwrap();
        let shown = &mut board.members[0];
        let secret = "PRIVATE_MODEL";
        shown.model = Some(secret.into());
        shown.effort = Some(secret.into());
        shown.model_name = Some(secret.into());
        shown.args = vec![secret.into()];
        shown.note = Some(secret.into());
        shown.launch_warning = Some(secret.into());
        shown.started_on = Some(secret.into());
        shown.status = Some(cf_proto::Osc7501Record {
            state: ProgramState::Working,
            kind: None,
            app: None,
            id: None,
            progress: None,
            msg: Some(secret.into()),
            blocked_seq: None,
        });
        shown.terminals.push(TerminalView {
            task: label(key),
            pane_id: "one".into(),
            running: true,
            status: shown.status.clone(),
            held: None,
            launch_warning: Some(secret.into()),
            harness: Some(secret.into()),
        });
        board.tasks[0].slot_wait = Some(cf_proto::SlotWait::QuotaThreshold { member: worker.name.clone() });
        let reply = BoardReply::Board { board };
        let person = scope_reply(&Caller::Person, reply.clone());
        assert_eq!(person, reply);
        let scoped = scope_reply(&Caller::Member(worker), reply);
        assert!(!serde_json::to_string(&scoped).unwrap().contains(secret));
        let BoardReply::Board { board } = scoped else { panic!() };
        assert_eq!(board.tasks[0].slot_wait, None);
        assert!(board.members[0].harness.is_empty());
    }

    /// What the person is shown of a participant whose reply is awaited: what its terminal does, and
    /// first what only the person can do something about.
    #[tokio::test]
    async fn a_participants_state_is_its_terminals() {
        use cf_proto::{BlockedKind, ConsensusParticipantLiveState as Live, Osc7501Record, RetryKey};

        let team = Team::private();
        let c1 = team.member("c1", MemberRole::Counsel);
        let shown = team.view(&c1, Viewer::Person);
        let state_of = |change: &dyn Fn(&mut MemberView), unsent, start_error| {
            let mut shown = shown.clone();
            shown.availability = Availability::Available;
            change(&mut shown);
            live_state_of(&shown, unsent, start_error)
        };
        let says = |state, msg: Option<&str>| {
            let msg = msg.map(str::to_owned);
            let kind = (state == ProgramState::Blocked).then_some(BlockedKind::Permission);
            Osc7501Record { state, kind, app: None, id: None, progress: None, msg, blocked_seq: None }
        };
        let reports = |state, msg, unsent| state_of(&|shown| shown.status = Some(says(state, msg)), unsent, None);
        let blocked = |why: &str| (Live::Blocked, Some(why.to_owned()));

        assert_eq!(reports(ProgramState::Idle, None, false), (Live::Idle, None));
        assert_eq!(reports(ProgramState::Done, None, false), (Live::Idle, None));
        assert_eq!(reports(ProgramState::Working, None, false), (Live::Working, None));
        for state in [ProgramState::Idle, ProgramState::Done, ProgramState::Working] {
            assert_eq!(reports(state, None, true), (Live::UnsentDraft, None), "{state:?}");
        }
        for unsent in [false, true] {
            assert_eq!(reports(ProgramState::Blocked, Some("approve Bash"), unsent), blocked("approve Bash"));
            assert_eq!(reports(ProgramState::Error, None, unsent), blocked("harness reported an error"));
        }
        assert_eq!(reports(ProgramState::Blocked, None, false), blocked("waiting for input in its terminal"));
        assert_eq!(state_of(&|_| (), false, Some(NOT_INSTALLED)), blocked(NOT_INSTALLED));
        for (availability, why) in
            [(Availability::Stopped, "stopped by you"), (Availability::Paused, "the project is paused")]
        {
            assert_eq!(state_of(&|shown| shown.availability = availability.clone(), false, None), blocked(why));
        }
        for (kind, why) in [(LimitKind::Usage, "usage limit reached"), (LimitKind::Credit, "out of credit")] {
            let limit = |shown: &mut MemberView| {
                shown.status = Some(says(ProgramState::Idle, None));
                shown.availability = Availability::Blocked {
                    kind,
                    key: RetryKey { incident: 1, version: 1 },
                    task: None,
                    since_ms: AT,
                    retry_at_ms: None,
                    retrying: false,
                    actions: Vec::new(),
                };
            };
            assert_eq!(state_of(&limit, false, None), blocked(why));
        }
    }

    #[tokio::test]
    async fn blocked_member_and_live_rate_are_distinct_and_scoped() {
        use cf_proto::{Coverage, LimitKind};
        let team = Team::private();
        let w1 = team.member("w1", MemberRole::Worker);
        let w2 = team.member("w2", MemberRole::Worker);
        let (t1, t2) = (team.task(&w1), team.task(&w2));
        let ledger = team.rt.board.ledger();
        super::super::tests::block_on(ledger, t1);
        super::super::tests::proven_stop(ledger, t1);
        let runs = team.pane("it runs");
        let telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        let live = Some(dummy_live_pane(runs.pane_id(), "grant-2", telling));
        team.rt.slots().insert(t2, TerminalSlot { live, rate_limited: true, ..Default::default() });
        let board = team.rt.view(&team.project, &Caller::Person).unwrap();
        for member in &board.members {
            let alone =
                team.view(&ledger.member_by_name(team.project.id, &member.name).unwrap().unwrap(), Viewer::Person);
            assert_eq!(member.limit, alone.limit);
            assert_eq!(member.availability, alone.availability);
            assert_eq!(member.terminals, alone.terminals);
        }
        let held = team.view(&w1, Viewer::Person);
        assert!(matches!(held.availability, Availability::Blocked { ref actions, .. }
            if actions.contains(&BlockAction::TryAgain) && actions.contains(&BlockAction::Reassign)));
        let replayed = scope_member(held.clone());
        for scoped in [team.view(&w1, Viewer::Member), replayed] {
            assert!(matches!(scoped.availability,Availability::Blocked { ref actions, .. } if actions.is_empty()));
        }
        assert_eq!(held.off, None);
        assert_eq!(held.limit.unwrap().kind, LimitKind::Credit);
        let rate = team.view(&w2, Viewer::Person);
        assert_eq!(rate.availability, Availability::Available);
        assert_eq!(rate.limit.unwrap().kind, LimitKind::Rate);
        for worker in [&w1, &w2] {
            assert_eq!(team.view(worker, Viewer::Member).limit, None);
        }
        let task = board.tasks.iter().find(|task| Some(&task.id) == label(t1).as_ref()).unwrap();
        assert!(matches!(&task.refusal, Some(r) if r.member == "w1" && matches!(r.coverage, Coverage::Held { .. })));
        assert_eq!(board.tasks.iter().filter(|task| task.refusal.is_some()).count(), 1);
        team.rt.set_paused(team.project.id, true);
        for worker in [&w1, &w2] {
            assert_eq!(team.view(worker, Viewer::Person).availability, Availability::Paused);
        }
        team.rt.set_paused(team.project.id, false);
        team.rt.slots().get_mut(&t2).unwrap().rate_limited = false;
        team.rt.slots().insert(t2, TerminalSlot { rate_limited: true, ..Default::default() });
        assert_eq!(team.view(&w2, Viewer::Person).limit, None);
    }

    /// Protocol 22 readiness & rest semantics (`SW-02`, `SW-04`):
    /// - `waiting_first_start` reports `Off::Starting` (NEVER `Off::Ready`);
    /// - idle members without a task stay `Off::Ready`;
    /// - `at_rest` mirrors `slot_rest_blocker` across `telling`, `command_running`, `early_read`,
    ///   and `stop_guard`;
    /// - `pending_switch` populates `{ to, skip_history, waiting_on }` alongside `switching_to`.
    #[tokio::test]
    async fn switch_readiness_maps_waiting_first_start_to_starting_and_populates_at_rest_and_pending_switch() {
        let team = Team::new();
        let ledger = team.rt.board.ledger();
        let chief = team.member("chief", MemberRole::Chief);
        let counsel = team.member("counsel1", MemberRole::Counsel);
        let worker = team.member("w1", MemberRole::Worker);

        assert_eq!(team.view(&worker, Viewer::Person).off, Some(cf_proto::Off::Ready));

        // Both standing roles show Starting once queued.
        let chief_key = PaneKey::own(chief.id);
        let counsel_key = PaneKey::own(counsel.id);
        team.queue(chief_key);
        team.queue(counsel_key);
        let chief_view = team.view(&chief, Viewer::Person);
        let counsel_view = team.view(&counsel, Viewer::Person);
        assert_eq!(chief_view.off, Some(cf_proto::Off::Starting), "{chief_view:?}");
        assert_eq!(counsel_view.off, Some(cf_proto::Off::Starting), "{counsel_view:?}");
        // Idle worker that gets a task with an unread message before spawn is also `Off::Starting`.
        let task_key = team.task(&worker);
        team.queue(task_key);
        assert_eq!(team.view(&worker, Viewer::Person).off, Some(cf_proto::Off::Starting));

        // Running Chief pane: `at_rest` and `pending_switch.waiting_on` mirror `slot_rest_blocker`.
        let pane = team.pane("chief running");
        let mut telling = Telling::new(Way::Typed { enter_after_ms: 100 }, 0, 0);
        telling.status(0, Some(ProgramState::Idle));
        telling.status(0, Some(ProgramState::Working));
        let live = dummy_live_pane(pane.pane_id(), "rg-chief", telling);
        team.rt.slots().insert(chief_key, TerminalSlot { live: Some(live), ..Default::default() });
        ledger
            .switch_set(
                chief.id,
                &cf_ledger::Switch {
                    harness: "pi".to_owned(),
                    model: Some("what-its-launch-passes".to_owned()),
                    effort: Some("low".to_owned()),
                    model_name: Some("openai/gpt-5.6-luna".to_owned()),
                    asked_at_ms: AT,
                    skip_history: true,
                },
            )
            .unwrap();

        let visible = team.view(&chief, Viewer::Member);
        assert!(visible.harness.is_empty() && visible.model.is_none() && visible.note.is_none());
        assert!(visible.switching_to.is_none() && visible.pending_switch.is_none() && visible.started_on.is_none());
        let busy = team.view(&chief, Viewer::Person);
        assert_eq!(busy.off, None);
        assert!(!busy.at_rest);
        assert_eq!(busy.switching_to.as_deref(), Some("pi (openai/gpt-5.6-luna · low)"));
        assert_eq!(
            busy.pending_switch,
            Some(cf_proto::PendingSwitchView {
                to: "pi (openai/gpt-5.6-luna · low)".to_owned(),
                harness: Some("pi".to_owned()),
                model: Some("openai/gpt-5.6-luna".to_owned()),
                effort: Some("low".to_owned()),
                skip_history: true,
                waiting_on: Some(Hold::Working.reason().to_owned()),
            })
        );

        // Once the turn ends and settles, `at_rest` becomes true and `waiting_on` clears to None.
        {
            let mut slots = team.rt.slots();
            let live = slots.get_mut(&chief_key).unwrap().live.as_mut().unwrap();
            live.telling.status(0, Some(ProgramState::Done));
        }
        let rested = team.view(&chief, Viewer::Person);
        assert!(rested.at_rest);
        assert_eq!(
            rested.pending_switch,
            Some(cf_proto::PendingSwitchView {
                to: "pi (openai/gpt-5.6-luna · low)".to_owned(),
                harness: Some("pi".to_owned()),
                model: Some("openai/gpt-5.6-luna".to_owned()),
                effort: Some("low".to_owned()),
                skip_history: true,
                waiting_on: None,
            })
        );

        // `command_running` and future `early_read` both make `at_rest == false` and populate `waiting_on`.
        {
            let mut slots = team.rt.slots();
            let live = slots.get_mut(&chief_key).unwrap().live.as_mut().unwrap();
            live.set_command_running(true);
        }
        let cmd_busy = team.view(&chief, Viewer::Person);
        assert!(!cmd_busy.at_rest);
        assert_eq!(
            cmd_busy.pending_switch.as_ref().and_then(|s| s.waiting_on.as_deref()),
            Some("a harness delivery command is running")
        );
        {
            let mut slots = team.rt.slots();
            let live = slots.get_mut(&chief_key).unwrap().live.as_mut().unwrap();
            live.set_command_running(false);
            live.early_read = Some(EarlyRead {
                message_id: 1,
                began: EpochMs::from_raw(AT),
                deliver_at: team.rt.uptime_ms().saturating_add_ms(60_000),
                next_line: false,
            });
        }
        let early_busy = team.view(&chief, Viewer::Person);
        assert!(!early_busy.at_rest);
        assert_eq!(
            early_busy.pending_switch.as_ref().and_then(|s| s.waiting_on.as_deref()),
            Some("waiting for a read message's turn to start")
        );

        // A `StopGuard` also blocks rest and populates `waiting_on` for a pending switch.
        ledger
            .switch_set(
                counsel.id,
                &cf_ledger::Switch {
                    harness: "mock".to_owned(),
                    model: None,
                    effort: None,
                    model_name: None,
                    asked_at_ms: AT,
                    skip_history: false,
                },
            )
            .unwrap();
        team.rt.slots().insert(
            counsel_key,
            TerminalSlot {
                stop_guard: Some(StopGuard { pane_id: "old".to_owned(), run_gen: 1, state: StopState::Ending }),
                ..Default::default()
            },
        );
        let guarded = team.view(&counsel, Viewer::Person);
        assert!(!guarded.at_rest);
        assert_eq!(guarded.pending_switch.as_ref().map(|s| s.skip_history), Some(false));
        assert!(guarded.pending_switch.as_ref().and_then(|s| s.waiting_on.as_deref()).is_some());
    }
}
