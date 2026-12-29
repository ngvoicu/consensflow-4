//! A project's team, one member at a time: hired, changed, switched to another harness, stopped,
//! started, retried and removed. What changes a team as a whole is planned in `board/team.rs`.

use super::*;
use crate::board::team::fresh_pass;

impl BoardRuntime {
    /// Every `Member*` call but `MemberConsensusSet`, with `MembersAdd`, `TeamApplyDefault` and
    /// `ProjectRetryQuota`.
    pub(super) fn team_call(
        self: &Arc<Self>,
        on: &OnProject<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let Prepared { prefetched, imports, .. } = on.prepared;
        match call {
            BoardCall::TeamApplyDefault { slots } => {
                self.default_team_apply(caller, project, slots.as_deref(), prefetched, changes)
            }
            BoardCall::MembersAdd { members } => self.members_add(caller, project, members, prefetched),
            BoardCall::MemberAdd {
                name,
                role,
                tier,
                harness,
                model,
                effort,
                read,
                args,
                session_id: _,
                is_consensus_coordinator,
                in_consensus,
            } => {
                imports.check_dir(&project.dir)?;
                let member = cf_proto::board::MemberSpec {
                    name,
                    role,
                    harness,
                    model,
                    effort,
                    read,
                    args,
                    tier,
                    is_consensus_coordinator,
                    in_consensus,
                };
                let (member, model_name) = self.checked_hire(&project.dir, Some(project.id), member, prefetched)?;
                let pass = fresh_pass();
                let session = imports.seats.first().map(|(_, session)| session);
                let member = board.member_hire(caller, project, &member, model_name.as_deref(), &pass, session)?;
                Ok(BoardReply::Member { member: self.member_view(&member, Viewer::Person)? })
            }
            BoardCall::MemberChange { .. } => self.member_change(on, call, changes),
            BoardCall::MemberSwitch { .. } => self.member_switch(on, call, changes),
            BoardCall::MemberSwitchNow { name } => self.member_switch_now(on, &name, changes),
            BoardCall::MemberTier { name, tier } => Ok(BoardReply::Member {
                member: self.member_view(&board.member_tier(caller, project, &name, tier)?, Viewer::Person)?,
            }),
            BoardCall::MemberRemove { name } => {
                let gone = board.member_remove(caller, project, &name)?;
                changes.desktop_revocations.push(self.clear_after_removal(gone.id));
                Ok(BoardReply::MemberRemoved { name: gone.name })
            }
            BoardCall::MemberStop { name } => self.member_stop(on, &name, changes),
            BoardCall::MemberStart { name } => self.member_start(on, &name, changes),
            op @ (BoardCall::MemberRetry { .. }
            | BoardCall::MemberVerifyAccess { .. }
            | BoardCall::MemberRetrySchedule { .. }
            | BoardCall::MemberRetryCancel { .. }) => self.recovery_request(project, op, &mut changes.quota_retries),
            BoardCall::ProjectRetryQuota => {
                Board::may_resume_or_close(caller, "retry quota holds")?;
                changes.quota_retries = self.claim_project_retries(project)?;
                let requested = u32::try_from(changes.quota_retries.len()).unwrap_or(u32::MAX);
                Ok(BoardReply::QuotaRetries { requested })
            }
            _ => Err(misrouted("team")),
        }
    }

    /// Changes what a member is called and runs on, where nothing under way is in the way of it. A
    /// Chief or Counsel whose conversation cannot go on with a new model or effort is handed over to a
    /// new one on it, by a Switch that waits for its terminal to rest.
    fn member_change(
        &self,
        on: &OnProject<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let BoardCall::MemberChange { name, new_name, harness, model, effort, read, args } = call else {
            return Err(misrouted("member change"));
        };
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let prefetched = &on.prepared.prefetched;
        self.known_harness(&harness)?;
        self.check_latest_in_shared_folder(&project.dir, Some(project.id), &harness, &args)
            .map_err(|why| refused(format!("{name}: {why}")))?;
        let was = board.ledger().member_by_name(project.id, &name)?;
        if let Some(was) = &was {
            // Kept on the harness it was given before, whatever that has.
            if was.harness != harness {
                self.harness_fits_role(&harness, was.role)?;
            }
            let seat = was.id;
            if let Some(import) = board.ledger().external_session_get(seat)? {
                if import.harness != harness {
                    return Err(refused("use Switch to leave an imported session"));
                }
                let adapter = self.harnesses.get(harness.as_str()).ok_or_else(|| refused("harness unavailable"))?;
                external_sessions::check_args(adapter.as_ref(), &args).map_err(refused)?;
            }
            if board.ledger().member_block(seat)?.is_some() && self.member_start_blocked(was).is_some() {
                return Err(refused("wait for the previous terminal to stop before changing this member"));
            }
            if was.role.outlives_tasks() {
                let key = PaneKey::own(seat);
                if let Some(why) = self.start_blocked(key) {
                    return Err(refused(format!("{}: {why}", was.name)));
                }
                let (unconfirmed_leftovers, switch_stopping) =
                    self.slots().get(&key).map_or((false, false), |s| (s.ends_unconfirmed, s.switching()));
                if unconfirmed_leftovers {
                    return Err(refused(format!("{}: {}", was.name, lifecycle::STOP_NOT_CONFIRMED)));
                }
                if switch_stopping {
                    return Err(refused(format!("{}: {}", was.name, lifecycle::STILL_ENDING)));
                }
            }
            // Persisted `--blind` (`B2` / T-1500): refuse adding conversation-naming/resume
            // args onto a member if any open or lined blind task in the project targets
            // this member directly, its slot via an
            // unassigned lined route, or a pending handoff targeting `was`.
            if self.harness_names_a_conversation(&harness, &args) {
                let mut targets_blind = false;
                for t in board.ledger().tasks(project.id)? {
                    let active_or_lined = t.blind == Some(true)
                        && matches!(
                            t.state,
                            cf_proto::TaskState::Lined
                                | cf_proto::TaskState::Queued
                                | cf_proto::TaskState::Working
                                | cf_proto::TaskState::Waiting
                                | cf_proto::TaskState::Done
                        );
                    if !active_or_lined {
                        continue;
                    }
                    if t.assignee == Some(was.id)
                        || board.ledger().pending_handoff_get(t.id)?.is_some_and(|h| h.to_member == was.id)
                    {
                        targets_blind = true;
                        break;
                    }
                    if t.state == cf_proto::TaskState::Lined && t.assignee.is_none() {
                        if let Some(route) = t.route {
                            if board.member_holds_route_slot(project.id, was, route)? {
                                targets_blind = true;
                                break;
                            }
                        }
                    }
                }
                if targets_blind {
                    return Err(refused(format!(
                        "cannot set conversation-naming or resume arguments on @{} while an open or lined \
                         blind task targets it or its slot",
                        was.name
                    )));
                }
            }
        }
        // A Chief or a Counsel goes to another harness by a Switch alone, which hands its
        // work over to the new conversation; a change would leave it with none.
        if let Some(was) = was.as_ref().filter(|was| was.standing() && was.harness != harness) {
            return Err(refused(format!(
                "{} runs on {}: another harness is a Switch, which hands its work over to the new \
                 conversation (cf4 team switch {} --harness {harness} --model …; in the window, Switch)",
                was.name, was.harness, was.name
            )));
        }
        let (model, effort, model_name) = self.checked(
            &harness,
            model.as_deref(),
            effort.as_deref(),
            read.as_deref(),
            was.as_ref(),
            prefetched.get(&harness),
        )?;
        let runs = cf_engine::Runs {
            harness: &harness,
            model: model.as_deref(),
            effort: effort.as_deref(),
            model_name: model_name.as_deref(),
            args: &args,
        };
        let new_name = new_name.as_deref();
        let member = match was.as_ref().filter(|was| was.standing()) {
            Some(was) => self.change_standing_member(on, was, new_name, runs, changes)?,
            None => self.change_member(caller, project, &name, new_name, &runs, changes)?,
        };
        warn_err("dispatch_change", board.dispatch_all_free_slots(project.id));
        Ok(BoardReply::MemberChanged { member: self.member_view(&member, Viewer::Person)? })
    }

    /// Changes `was`, a Chief or a Counsel, within its harness. Of a Switch to that harness that waits, a
    /// change to what it goes to leaves it as it is, and one to what the member runs on now takes it
    /// back; any other takes its place. Where a conversation keeps the model and effort it began with
    /// ([`cf_harness::Harness::keeps_first_model_when_taken_up`]), others are a Switch, which begins
    /// another one.
    fn change_standing_member(
        &self,
        on: &OnProject<'_>,
        was: &Member,
        new_name: Option<&str>,
        runs: cf_engine::Runs<'_>,
        changes: &mut Changes,
    ) -> Result<Member, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let ledger = self.board.ledger();
        let next = RunsOn::of(&self.harnesses, runs);
        let now = self.runs_on(was);
        let waiting = ledger.switch_of(was.id)?.filter(|switch| switch.harness == was.harness);
        // First, as a Switch may wait to begin another conversation on just what the member runs on.
        let is_what_waits =
            waiting.as_ref().is_some_and(|switch| (&switch.model, &switch.effort) == (&next.model, &next.effort));
        let is_what_it_runs_on = (&now.model, &now.effort) == (&next.model, &next.effort);
        let in_a_conversation = self.slots().get(&PaneKey::own(was.id)).is_some_and(|slot| slot.live.is_some())
            || ledger.conversation_of(was.id, None)?.is_some();
        let keeps_its_first_model =
            self.harnesses.get(was.harness.as_str()).is_some_and(|harness| harness.keeps_first_model_when_taken_up());
        let needs_a_switch = keeps_its_first_model && !is_what_it_runs_on && (waiting.is_some() || in_a_conversation);
        if !is_what_waits && !needs_a_switch {
            let member = self.change_member(caller, project, &was.name, new_name, &runs, changes)?;
            if waiting.is_some() {
                self.drop_waiting_switch(member.id)?;
            }
            return Ok(member);
        }
        // Its name and arguments now, its model and effort with the Switch.
        let still = cf_engine::Runs {
            harness: &was.harness,
            model: now.model.as_deref(),
            effort: now.effort.as_deref(),
            model_name: now.model_name.as_deref(),
            args: &next.args,
        };
        let (member, _) = self.save_change(caller, project, &was.name, new_name, &still, changes)?;
        if !is_what_waits {
            let request = cf_ledger::Switch {
                harness: was.harness.clone(),
                model: next.model,
                effort: next.effort,
                model_name: next.model_name,
                asked_at_ms: self.board.now(),
                skip_history: false,
            };
            self.switch_once_at_rest(project, member.id, &request)?;
        }
        Ok(member)
    }

    /// Keeps the Switch `request`, to be done as the member's terminal is next at rest
    /// ([`Self::switch_when_at_rest`]).
    fn switch_once_at_rest(
        &self,
        project: &Project,
        member_id: i64,
        request: &cf_ledger::Switch,
    ) -> Result<(), BoardError> {
        let board = &self.board;
        let members = board.ledger().members(project.id)?.iter().map(|one| one.id).collect();
        self.rearm_failed_starts(&members);
        // Onto what it runs on now, it is a new session on the same runs (`A2-04`): no
        // refusal, and turn-end waiting, History archiving and `copy_said_soon` stay one.
        board.ledger().switch_set(member_id, request)?;
        warn_err("clear_cooldown_switch", board.clear_cooldown(member_id));
        self.error_streaks.clear(member_id);
        // The later of the two acts stands: a change that waited for rest is not made.
        {
            let mut slots = self.slots();
            let slot = slots.entry(PaneKey::own(member_id)).or_default();
            slot.change_at_rest = false;
            slot.person_switch.take_if(|switch| !switch.waiting);
        }
        self.wake.notify_one();
        Ok(())
    }

    /// Hands a standing member over to a new conversation, on another harness or its own: at once, or
    /// as its terminal is next at rest.
    fn member_switch(
        &self,
        on: &OnProject<'_>,
        call: BoardCall,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let BoardCall::MemberSwitch { name, harness, model, effort, read, now, skip_history } = call else {
            return Err(misrouted("member switch"));
        };
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let Prepared { prefetched, pre_convs, .. } = on.prepared;
        self.known_harness(&harness)?;
        let member = board.member_to_switch(caller, project, &name)?;
        // Its own arguments go along, read now by the harness it goes to: to another,
        // without what its own harness sets itself or merges with its own (`m-3434`).
        let own_args = self.runs_on(&member).args;
        let kept = match self.harnesses.get(member.harness.as_str()) {
            Some(own) if member.harness != harness => own.args_elsewhere(&own_args),
            _ => own_args,
        };
        self.check_latest_in_shared_folder(&project.dir, Some(project.id), &harness, &kept)
            .map_err(|why| refused(format!("{name}: {why}")))?;
        let key = PaneKey::own(member.id);
        let (unconfirmed_leftovers, switch_stopping) =
            self.slots().get(&key).map_or((false, false), |s| (s.ends_unconfirmed, s.switching()));
        // An immediate request cannot replace a queued Switch while
        // the earlier terminal's end is still outstanding.
        if now || board.ledger().stop_unproven(key.member, key.task)? || unconfirmed_leftovers || switch_stopping {
            if let Some(why) = self.start_blocked(key) {
                return Err(refused(format!("{}: {why}", member.name)));
            }
            if unconfirmed_leftovers {
                return Err(refused(format!("{}: {}", member.name, lifecycle::STOP_NOT_CONFIRMED)));
            }
            if switch_stopping {
                return Err(refused(format!("{}: {}", member.name, lifecycle::STILL_ENDING)));
            }
        }
        // Onto what it runs on now, kept as it is: its list is not read again.
        let (model, effort, model_name) = self.checked(
            &harness,
            model.as_deref(),
            effort.as_deref(),
            read.as_deref(),
            Some(&member),
            prefetched.get(&harness),
        )?;
        let request =
            cf_ledger::Switch { harness, model, effort, model_name, asked_at_ms: self.board.now(), skip_history };
        // At rest as `switch_when_at_rest` sees it, which does the Switch otherwise:
        // shared `slot_rest_blocker` checks stop guard, early read, command, and telling.
        let waits = self.slot_rest_blocker(key, self.uptime_ms()).is_some();
        let start = if now || !waits {
            let pre_conv = pre_convs.get(&key).cloned().unwrap_or_default();
            let taken = match self.take_person_switch(&member, request, true, pre_conv, false)? {
                lifecycle::TakePersonSwitch::Taken(taken) => taken,
                lifecycle::TakePersonSwitch::Contended => {
                    return Err(refused("the terminal is receiving input"));
                }
            };
            let members = board.ledger().members(project.id)?.iter().map(|one| one.id).collect();
            self.rearm_failed_starts(&members);
            warn_err("clear_cooldown_switch", board.clear_cooldown(member.id));
            self.error_streaks.clear(member.id);
            changes.person_switch = Some(taken);
            None
        } else {
            self.switch_once_at_rest(project, member.id, &request)?;
            Some(cf_proto::SwitchStart::Deferred)
        };
        let member = board
            .ledger()
            .member(member.id)?
            .ok_or_else(|| BoardError::NotFound(format!("no team member is named {name}")))?;
        // What it runs on changes; no task moves (`QM-07`).
        Ok(BoardReply::MemberSwitched { member: self.member_view(&member, Viewer::Person)?, start })
    }

    /// Does at once the Switch that waits for the member's terminal to rest.
    fn member_switch_now(
        &self,
        on: &OnProject<'_>,
        name: &str,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let pre_convs = &on.prepared.pre_convs;
        let member = board.member_to_switch(caller, project, name)?;
        let saved = board
            .ledger()
            .switch_of(member.id)?
            .ok_or_else(|| refused(format!("{} has no pending switch", member.name)))?;
        self.known_harness(&saved.harness)?;
        let key = PaneKey::own(member.id);
        if let Some(why) = self.start_blocked(key) {
            return Err(refused(format!("{}: {why}", member.name)));
        }
        if self.slots().get(&key).is_some_and(TerminalSlot::switching) {
            return Err(refused(format!("{}: {}", member.name, lifecycle::STILL_ENDING)));
        }
        let pre_conv = pre_convs.get(&key).cloned().unwrap_or_default();
        let taken = match self.take_person_switch(&member, saved, false, pre_conv, false)? {
            lifecycle::TakePersonSwitch::Taken(taken) => taken,
            lifecycle::TakePersonSwitch::Contended => {
                return Err(refused("the terminal is receiving input"));
            }
        };
        let members = board.ledger().members(project.id)?.iter().map(|one| one.id).collect();
        self.rearm_failed_starts(&members);
        changes.person_switch = Some(taken);
        Ok(BoardReply::MemberSwitched { member: self.member_view(&member, Viewer::Person)?, start: None })
    }

    fn member_stop(&self, on: &OnProject<'_>, name: &str, changes: &mut Changes) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let member = board.member_to_stop_or_start(caller, project, name, "stop a team member")?;
        board.ledger().member_set_stopped(member.id, true)?;
        // Requests then waiting to give on a task held from it are spent (`QM-05`).
        self.held_joins_stopped(member.id);
        changes.desktop_revocations.push(self.desktop.fence_member(member.id, None, "member stopped"));
        warn_err(
            "revoke_member_grants_stop",
            board.ledger().run_grant_revoke_all_for_member(member.id, self.board.now()),
        );
        // Its terminals are ended (each task's, for a member that takes tasks), with
        // everything they started. That is the person's doing, and does not count as a
        // harness that ended by itself. Whether all of it is seen to be gone is part of
        // the answer.
        let (_, all_ended) = self.end_panes_of(member.id);
        let recheck_runs = self.unconfirmed_protected_runs_of(member.id);
        if !recheck_runs.is_empty() {
            changes.unconfirmed_recheck = Some(lifecycle::UnconfirmedRecheck {
                project_id: project.id,
                member_id: Some(member.id),
                runs: recheck_runs,
            });
        }
        let member = board.member_to_stop_or_start(caller, project, name, "stop a team member")?;
        Ok(BoardReply::MemberStopped { member: self.member_view(&member, Viewer::Person)?, all_ended })
    }

    fn member_start(
        self: &Arc<Self>,
        on: &OnProject<'_>,
        name: &str,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let &OnProject { caller, project, .. } = on;
        let board = &self.board;
        let pre_convs = &on.prepared.pre_convs;
        let member = board.member_to_stop_or_start(caller, project, name, "start a team member")?;
        // It is of all the member's terminals: the end of any of them holds it back. A Start that is
        // refused changes nothing: what follows is its first effect.
        let facts = StartFacts {
            ending: self.member_start_blocked(&member),
            ..self.start_facts(&member, PaneKey::own(member.id))?
        };
        match facts.bar(For::Start) {
            // None of its terminals is started, whatever the member's role.
            Some(StartBar::Archived) => {
                return Err(refused(format!(
                    "{} is archived; restore it first before starting {} (cf4 project restore)",
                    project.said(),
                    member.name
                )));
            }
            Some(StartBar::Paused) => {
                return Err(refused(format!(
                    "{} is paused; resume the project to start {} (cf4 project resume)",
                    project.said(),
                    member.name
                )));
            }
            Some(StartBar::Ending(why)) => return Err(refused(why)),
            Some(StartBar::Switching) => {
                return Err(refused(format!("{}: {}", member.name, lifecycle::STILL_ENDING)));
            }
            Some(StartBar::Blocked) if !member.stopped => {
                return Err(refused("member is blocked. Use an explicit recovery action"));
            }
            Some(StartBar::Blocked) => {
                board.ledger().member_set_stopped(member.id, false)?;
                let member = board.member_to_stop_or_start(caller, project, name, "start a team member")?;
                return Ok(BoardReply::MemberStarted {
                    member: self.member_view(&member, Viewer::Person)?,
                    failed: None,
                });
            }
            _ => {}
        }
        // Retry ordinary startup errors only.
        let members: HashSet<i64> = board.ledger().members(project.id)?.iter().map(|one| one.id).collect();
        self.rearm_failed_starts(&members);
        board.ledger().member_set_stopped(member.id, false)?;
        board.clear_cooldown(member.id)?;
        self.error_streaks.clear(member.id);
        if let Some(slot) = self.slots().get_mut(&PaneKey::own(member.id)) {
            slot.attention_until_ms = None;
        }
        self.quota_recovery_now(member.id);
        // It takes what waits in line for it: what was given by its tier while each of
        // the tier was stopped.
        board.member_started(member.id)?;
        let member = board.member_to_stop_or_start(caller, project, name, "start a team member")?;
        let mut failures = Vec::new();
        // Standing seat with a pending Switch and no live terminal (`BLKR-2`):
        // commit the Switch to the new harness off-turn — never launch the old harness.
        let pending_switch =
            if member.standing() && self.slots().get(&PaneKey::own(member.id)).is_none_or(|s| s.live.is_none()) {
                board.ledger().switch_of(member.id)?
            } else {
                None
            };
        if let Some(saved) = pending_switch {
            let key = PaneKey::own(member.id);
            if self.slots().get(&key).is_some_and(|s| s.ends_unconfirmed) {
                failures.push(lifecycle::STOP_NOT_CONFIRMED.to_owned());
            } else if let Err(why) = self.known_harness(&saved.harness) {
                failures.push(why.to_string());
            } else {
                let pre_conv = pre_convs.get(&key).cloned().unwrap_or_default();
                match self.take_person_switch(&member, saved, false, pre_conv, false) {
                    Ok(lifecycle::TakePersonSwitch::Taken(taken)) => {
                        changes.start_person_switch = Some(taken);
                    }
                    Ok(lifecycle::TakePersonSwitch::Contended) => {
                        failures.push("the terminal is receiving input".to_owned());
                    }
                    Err(why) => failures.push(why.to_string()),
                }
            }
        } else if self.has_place(&member) {
            for key in self.keys_of(&member) {
                if let Some(why) = self.start_by_the_person(
                    &member,
                    key,
                    pre_convs.get(&key).cloned().unwrap_or_default(),
                    lifecycle::StartRequest::MemberStart,
                )? {
                    failures.push(why);
                }
            }
        }
        let failed = (!failures.is_empty()).then(|| failures.join("; "));
        self.wake.notify_one();
        Ok(BoardReply::MemberStarted { member: self.member_view(&member, Viewer::Person)?, failed })
    }

    /// Before `execute` checks `start_blocked` / `ends_unconfirmed` on explicit person recovery
    /// calls (`MemberSwitch { now: true }`, `MemberSwitchNow`, `MemberStart`): re-probes eligible
    /// `EndUnconfirmed` protected runs (`BLKR-1`) or unconfirmed leftovers (`BLKR-2`) completely
    /// off-turn, never holding `self.turn` during OS process teardown and never calling
    /// `detach_pane(key, None)` (preserving `turns_under_way`).
    pub(super) fn reprobe_unconfirmed_before_call<'a>(
        &'a self,
        turn: &mut Turn<'a>,
        caller: &Caller,
        project: Option<&str>,
        call: &BoardCall,
    ) {
        if *caller != Caller::Person {
            return;
        }
        let clear_confirmed_slot = |key: PaneKey| {
            if let Some(slot) = self.slots().get_mut(&key) {
                if slot.live.is_none() && slot.stop_guard.is_none() {
                    slot.ends_unconfirmed = false;
                    if slot.start_error.as_deref() == Some(lifecycle::STOP_NOT_CONFIRMED) {
                        slot.start_error = None;
                    }
                }
            }
        };
        let reprobe_protected = |turn: &mut Turn<'a>, key: PaneKey, run: cf_ledger::StopRun| {
            let gone = self.off_turn(turn, || self.end_protected_run(&run));
            self.stop_guard_end(key, &run.pane_id, run.run_gen, gone);
            if gone {
                clear_confirmed_slot(key);
            }
        };
        let reprobe_leftovers = |turn: &mut Turn<'a>, key: PaneKey| {
            warn_err(
                "revoke_slot_grants_reprobe",
                self.board.ledger().run_grant_revoke_for(key.member, key.task, self.board.now()),
            );
            let gone = self.off_turn(turn, || {
                self.end_taken_pane(key, None)
                    && self.desktop.revoke_member_sync(Some(&self.rt), key.member, key.task, "reprobe leftovers")
                    && self.start_blocked(key).is_none()
            });
            if gone {
                clear_confirmed_slot(key);
            }
        };
        let has_unconfirmed_leftovers = |key: PaneKey| {
            self.slots().get(&key).is_some_and(|slot| {
                slot.ends_unconfirmed && slot.live.is_none() && slot.stop_guard.is_none() && !slot.switching()
            })
        };
        match call {
            BoardCall::MemberSwitch { name, harness, now: true, .. } => {
                if self.known_harness(harness).is_err() {
                    return;
                }
                let Ok(in_project) = self.project_for(caller, project) else { return };
                let Ok(member) = self.board.member_to_switch(caller, &in_project, name) else { return };
                let key = PaneKey::own(member.id);
                if let Some(run) = self.standing_unconfirmed_protected_run(key, false) {
                    reprobe_protected(turn, key, run);
                    return;
                }
                if has_unconfirmed_leftovers(key) && self.start_blocked(key).is_none() {
                    reprobe_leftovers(turn, key);
                }
            }
            BoardCall::MemberSwitchNow { name } => {
                let Ok(in_project) = self.project_for(caller, project) else { return };
                let Ok(member) = self.board.member_to_switch(caller, &in_project, name) else { return };
                if self.board.ledger().switch_of(member.id).ok().flatten().is_none() {
                    return;
                }
                let key = PaneKey::own(member.id);
                if let Some(run) = self.standing_unconfirmed_protected_run(key, false) {
                    reprobe_protected(turn, key, run);
                }
            }
            BoardCall::MemberStart { name } => {
                let Ok(in_project) = self.project_for(caller, project) else { return };
                let Ok(member) = self.board.member_to_stop_or_start(caller, &in_project, name, "start a team member")
                else {
                    return;
                };
                if in_project.archived || self.is_paused(in_project.id) {
                    return;
                }
                if member.standing() {
                    let key = PaneKey::own(member.id);
                    if let Some(run) = self.standing_unconfirmed_protected_run(key, true) {
                        reprobe_protected(turn, key, run);
                    }
                }
                if self.member_start_blocked(&member).is_some() {
                    return;
                }
                let leftover_keys: Vec<PaneKey> =
                    self.keys_of(&member).into_iter().filter(|key| has_unconfirmed_leftovers(*key)).collect();
                for key in leftover_keys {
                    reprobe_leftovers(turn, key);
                }
            }
            _ => {}
        }
    }

    /// Changes what a member runs on, with everything that follows from it: what becomes of its
    /// tasks under way is [`Board::member_change_with_stuck`]'s to say, and those that begin again
    /// on another harness are started there once the change is committed. What waits in line is the
    /// caller's to give, once its whole change is made.
    pub(in crate::board) fn change_member(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        new_name: Option<&str>,
        runs: &cf_engine::Runs<'_>,
        changes: &mut Changes,
    ) -> Result<Member, BoardError> {
        let (member, runs_on_another) = self.save_change(caller, project, name, new_name, runs, changes)?;
        // The later of the two acts stands: a Switch that waited is not done, where what the
        // member runs on was changed (a Save of its name alone is no such change).
        if runs_on_another {
            self.drop_waiting_switch(member.id)?;
        }
        self.change_when_at_rest(&member);
        Ok(member)
    }

    /// Saves what a member is called and runs on, and says whether what it runs on is another now.
    /// Changing harness/model/effort also clears any active cooldown (`TEAM-34`).
    fn save_change(
        &self,
        caller: &Caller,
        project: &Project,
        name: &str,
        new_name: Option<&str>,
        runs: &cf_engine::Runs<'_>,
        changes: &mut Changes,
    ) -> Result<(Member, bool), BoardError> {
        let board = &self.board;
        let was = board.ledger().member_by_name(project.id, name)?;
        let stuck = was.as_ref().map(|was| self.stuck_tasks(was)).transpose()?.unwrap_or_default();
        let (member, moved) = board.member_change_with_stuck(caller, project, name, new_name, runs, Some(&stuck))?;
        if !moved.is_empty() {
            changes.moved_tasks.push((member.id, moved));
        }
        let on = |member: &Member| (member.harness.clone(), self.runs_on(member));
        let runs_on_another = was.as_ref().map(on) != Some(on(&member));
        if runs_on_another {
            board.ledger().member_cooldown_clear(member.id)?;
            self.error_streaks.clear(member.id);
        }
        Ok((member, runs_on_another))
    }

    /// Takes back the Switch that waits for the member's terminal to rest, if one does.
    fn drop_waiting_switch(&self, member_id: i64) -> Result<(), BoardError> {
        self.board.ledger().switch_clear(member_id)?;
        if let Some(slot) = self.slots().get_mut(&PaneKey::own(member_id)) {
            slot.person_switch.take_if(|switch| !switch.waiting);
        }
        Ok(())
    }

    /// The person's act, or a routine that waits for them now, lets these members' terminals that
    /// failed to start be tried again (`ARCH-09`: only the project's own members).
    pub(in crate::board) fn rearm_failed_starts(&self, member_ids: &HashSet<i64>) {
        for (key, slot) in self.slots().iter_mut() {
            if member_ids.contains(&key.member) {
                slot.failed_starts = 0;
            }
        }
    }
}
