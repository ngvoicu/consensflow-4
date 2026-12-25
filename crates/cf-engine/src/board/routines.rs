//! Project Routines: what the person sets, when a routine runs and whom it asks, and what comes of a
//! run.
//!
//! A run that asks someone is a consensus round of its own ([`ConsensusOrigin::Routine`]) with those
//! asked and nobody else. Nobody is at the terminals then, so nothing in it waits for the person: what
//! is awaited has a deadline, and [`Board::routines_tick`] goes on without it.

use std::collections::{HashMap, HashSet};

use cf_ledger::{
    ConsensusEntry, ConsensusOrigin, ConsensusParticipant, ConsensusRound, NewConsensusRound, NewRoutineRun,
    RefusalKind, Routine, RoutineRun, RoutineSettings,
};
use cf_proto::{
    ConsensusCallKind, ConsensusRoundState, RoutineRunState, RoutineRunView, RoutineSchedule, RoutineSpec, RoutineView,
    ROUTINE_RUNS_DEFAULT_LIMIT, ROUTINE_RUNS_MAX_LIMIT, ROUTINE_TIMEOUT_MAX_MINUTES, ROUTINE_TIMEOUT_MIN_MINUTES,
};

use super::consensus::{awaited, observes};
use super::*;
use crate::schedule::Schedule;
use crate::text::{is_nothing_to_report, ConsensusReplyText};

const MINUTE_MS: u64 = 60_000;
/// How long each step after the first replies is waited for: the synthesis, and a further question.
const STEP_MS: u64 = 15 * MINUTE_MS;
/// How late a routine may still run at a time it was set for. After that it was missed.
const GRACE_MS: u64 = 30 * MINUTE_MS;
/// A project with this many routines takes no draft: a Counsel in a loop writes no more.
const DRAFTED_UP_TO: usize = 50;

/// What [`Board::routines_tick`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct RoutineTick {
    /// The projects something changed in.
    pub projects: HashSet<i64>,
    /// The members a run that began now asks.
    pub asked: HashSet<i64>,
}

/// Whom a routine can ask now.
#[derive(Default)]
struct Targets {
    ready: Vec<Member>,
    /// Why each of the others is not asked, a sentence each.
    left_out: Vec<String>,
    /// Why it cannot run until the person changes something.
    broken: Option<String>,
}

impl Targets {
    fn note(&self) -> Option<String> {
        (!self.left_out.is_empty()).then(|| self.left_out.join(" "))
    }
}

/// How many Counsels a run takes: one alone has nothing for the Coordinator to bring together.
fn fewest(coordinated: bool) -> usize {
    if coordinated {
        2
    } else {
        1
    }
}

/// Why a routine can ask `member` no more, whatever its account says; none where it can.
fn not_a_target(member: &Member) -> Option<&'static str> {
    if member.left {
        Some("it left the team")
    } else if !member.role.is_counsel() {
        Some("it is no Counsel any more")
    } else if member.is_consensus_coordinator {
        Some("it is the Consensus Coordinator now")
    } else if member.stopped {
        Some("it is stopped")
    } else {
        None
    }
}

/// What each participant wrote, by member and in the order it was written. One that wrote its first
/// position again thought better: its last word counts.
fn reports(entries: Vec<ConsensusEntry>) -> Vec<ConsensusEntry> {
    let mut last: Vec<ConsensusEntry> = Vec::new();
    for entry in entries {
        last.retain(|one| (one.member_id, one.kind) != (entry.member_id, entry.kind));
        last.push(entry);
    }
    last.sort_by_key(|entry| (entry.member_id, entry.id));
    last
}

fn who_wrote(reports: &[ConsensusEntry]) -> HashSet<i64> {
    reports.iter().map(|report| report.member_id).collect()
}

fn all_nothing(reports: &[ConsensusEntry]) -> bool {
    reports.iter().all(|report| is_nothing_to_report(&report.body))
}

/// The Counsel that calls, the Consensus Coordinator among them; none where anybody else does.
fn calling_counsel(caller: &Caller) -> Option<&Member> {
    match caller {
        Caller::Member(member) if member.role.is_counsel() => Some(member),
        _ => None,
    }
}

// What a Counsel may do

impl Board {
    /// The project's routines, for the person and for its Counsels.
    pub fn routine_list(&self, caller: &Caller, project: &Project) -> Result<Vec<RoutineView>, BoardError> {
        if *caller != Caller::Person && calling_counsel(caller).is_none() {
            return Err(BoardError::NotAllowed("only the user and Counsels may list routines".to_owned()));
        }
        self.ledger.routines(project.id)?.iter().map(|routine| self.routine_view(routine)).collect()
    }

    /// Writes down a routine a Counsel proposes, and brings it to the person's Inbox. It is off,
    /// whatever `asked` says: only the person turns one on.
    pub fn routine_draft(
        &self,
        caller: &Caller,
        project: &Project,
        asked: &RoutineSpec,
    ) -> Result<RoutineView, BoardError> {
        let Some(author) = calling_counsel(caller) else {
            return Err(BoardError::NotAllowed("only a Counsel may draft a routine".to_owned()));
        };
        if project.archived {
            return refused("the project is archived: no routine can be drafted in it");
        }
        self.ledger.atomic(|| {
            if self.ledger.routines(project.id)?.len() >= DRAFTED_UP_TO {
                return refused(format!(
                    "the project has {DRAFTED_UP_TO} routines, the most it can have for another to be drafted: ask \
                     the user to delete some"
                ));
            }
            let settings = RoutineSettings { enabled: false, ..self.routine_settings(project, asked)? };
            let now = self.now();
            let drafted = self.routine_view(&self.ledger.routine_add(project.id, &settings, None, now)?)?;
            self.routine_tell(project.id, &text::routine_draft_body(drafted.id, &author.name, &drafted.routine))?;
            Ok(drafted)
        })
    }
}

// The person's calls

impl Board {
    /// A page of a routine's runs, the last first, and whether more are before them.
    pub fn routine_runs(
        &self,
        caller: &Caller,
        project: &Project,
        id: i64,
        before: Option<i64>,
        limit: Option<u32>,
    ) -> Result<(Vec<RoutineRunView>, bool), BoardError> {
        Self::person_only(caller, "read the runs of a routine")?;
        let routine = self.routine_in(project, id)?;
        let limit = limit.unwrap_or(ROUTINE_RUNS_DEFAULT_LIMIT).clamp(1, ROUTINE_RUNS_MAX_LIMIT);
        let mut runs = self.ledger.routine_runs(routine.id, before, limit + 1)?;
        let has_more = runs.len() > limit as usize;
        runs.truncate(limit as usize);
        Ok((runs.into_iter().map(run_view).collect(), has_more))
    }

    /// When `schedule` would run next.
    pub fn routine_preview(&self, caller: &Caller, schedule: &RoutineSchedule) -> Result<Vec<u64>, BoardError> {
        Self::person_only(caller, "plan a routine")?;
        if schedule.is_on_demand() {
            return refused("an on-demand routine has no scheduled runs");
        }
        Ok(Schedule::of(schedule).map_err(BoardError::Refused)?.preview_next_3(self.now()))
    }

    /// Writes a routine down, or changes the one `id` names. One the board had turned off is as the
    /// person sets it now.
    pub fn routine_save(
        &self,
        caller: &Caller,
        project: &Project,
        id: Option<i64>,
        asked: &RoutineSpec,
    ) -> Result<RoutineView, BoardError> {
        Self::person_only(caller, "change a routine")?;
        self.ledger.atomic(|| {
            let settings = self.routine_settings(project, asked)?;
            if settings.enabled && settings.schedule.is_on_demand() {
                return refused(
                    "an on-demand routine has no schedule to turn on: add days and times, or save it as on-demand and \
                     use Run now",
                );
            }
            let next_run_at_ms = self.routine_next(project.id, &settings)?;
            let now = self.now();
            let routine = match id {
                None => self.ledger.routine_add(project.id, &settings, next_run_at_ms, now)?,
                Some(id) => {
                    let Routine { id, project_id, .. } = self.routine_in(project, id)?;
                    let changed = Routine { id, project_id, settings, paused_reason: None, next_run_at_ms };
                    self.ledger.routine_update(&changed, now)?;
                    changed
                }
            };
            self.routine_view(&routine)
        })
    }

    pub fn routine_set_enabled(
        &self,
        caller: &Caller,
        project: &Project,
        id: i64,
        enabled: bool,
    ) -> Result<RoutineView, BoardError> {
        Self::person_only(caller, "turn a routine on or off")?;
        self.ledger.atomic(|| {
            let mut routine = self.routine_in(project, id)?;
            if enabled && routine.settings.schedule.is_on_demand() {
                return refused("an on-demand routine has no schedule: add days and times first, or press Run now");
            }
            if routine.settings.enabled != enabled {
                routine.settings.enabled = enabled;
                routine.next_run_at_ms = self.routine_next(project.id, &routine.settings)?;
                routine.paused_reason = None;
                self.ledger.routine_update(&routine, self.now())?;
            }
            self.routine_view(&routine)
        })
    }

    /// Deletes a routine with its runs. One under way ends as it is; the rounds stay.
    pub fn routine_remove(&self, caller: &Caller, project: &Project, id: i64) -> Result<(), BoardError> {
        Self::person_only(caller, "delete a routine")?;
        self.ledger.atomic(|| {
            let routine = self.routine_in(project, id)?;
            // Left without its run, a round of it would stay active and hold back every routine after it.
            if let Some(round) = self.ledger.consensus_round_active_of(project.id, ConsensusOrigin::Routine)? {
                if self.ledger.routine_run_of_round(round.id)?.is_some_and(|run| run.routine_id == routine.id) {
                    self.routines_cancel(project, "the routine was deleted")?;
                }
            }
            Ok(self.ledger.routine_remove(routine.id)?)
        })
    }

    /// Runs a routine now, on or off. When it runs next by itself stays as it was.
    pub fn routine_run_now(&self, caller: &Caller, project: &Project, id: i64) -> Result<RoutineView, BoardError> {
        Self::person_only(caller, "run a routine")?;
        self.ledger.atomic(|| {
            let routine = self.routine_in(project, id)?;
            if project.archived {
                return refused("the project is archived: restore and resume it, then run the routine");
            }
            if project.closed_at_ms.is_some() {
                return refused("the project is closed: resume it, then run the routine");
            }
            if let Some(round) = self.ledger.consensus_round_active_of(project.id, ConsensusOrigin::Routine)? {
                return refused(format!("the routine \"{}\" is running: run this one once it has ended", round.title));
            }
            let targets = self.routine_targets(project.id, &routine.settings)?;
            if let Some(why) = targets.broken {
                return refused(why);
            }
            self.routine_run(&routine, None, &targets)?;
            self.routine_view(&routine)
        })
    }

    /// How many routines of the project ask the person for a look.
    pub fn routines_attention(&self, project: &Project) -> Result<u32, BoardError> {
        Ok(self.ledger.routines_attention(project.id)?)
    }

    fn routine_in(&self, project: &Project, id: i64) -> Result<Routine, BoardError> {
        self.ledger
            .routine(id)?
            .filter(|routine| routine.project_id == project.id)
            .ok_or_else(|| BoardError::NotFound(format!("this project has no routine {id}")))
    }

    /// What the person asked for, checked and as it is kept.
    fn routine_settings(&self, project: &Project, asked: &RoutineSpec) -> Result<RoutineSettings, BoardError> {
        let (name, prompt) = (asked.name.trim(), asked.prompt.trim());
        if name.is_empty() || name.contains(['\n', '\r']) || name.chars().count() > NAME_MOST {
            return refused(format!("a routine's name is one line of up to {NAME_MOST} characters"));
        }
        if prompt.is_empty() {
            return refused("say what the routine asks");
        }
        if !(ROUTINE_TIMEOUT_MIN_MINUTES..=ROUTINE_TIMEOUT_MAX_MINUTES).contains(&asked.timeout_minutes) {
            return refused(format!(
                "a routine waits {ROUTINE_TIMEOUT_MIN_MINUTES} to {ROUTINE_TIMEOUT_MAX_MINUTES} minutes for its replies"
            ));
        }
        let schedule = if asked.schedule.is_on_demand() {
            RoutineSchedule::on_demand()
        } else {
            Schedule::of(&asked.schedule).map_err(BoardError::Refused)?.settings()
        };

        let mut members = Vec::new();
        for name in asked.members.iter().map(|name| name.trim().trim_start_matches('@')) {
            let member = self.ledger.member_by_name(project.id, name)?;
            let Some(member) = member.filter(|member| member.role.is_counsel() && !member.is_consensus_coordinator)
            else {
                return refused(format!("a routine asks Counsels of the project's team, and @{name} is none"));
            };
            members.push(member.id);
        }
        members.sort_unstable();
        members.dedup();
        if members.is_empty() {
            return refused("a routine asks at least one Counsel");
        }
        if asked.coordinated {
            if members.len() < fewest(true) {
                return refused("a routine with the Consensus Coordinator asks at least two Counsels");
            }
            if self.consensus_coordinator(project.id)?.is_none() {
                return refused(NO_COORDINATOR);
            }
        }
        Ok(RoutineSettings {
            name: name.to_owned(),
            prompt: prompt.to_owned(),
            members,
            coordinated: asked.coordinated,
            schedule,
            timeout_minutes: asked.timeout_minutes,
            enabled: asked.enabled,
        })
    }

    /// When a routine set to `settings` runs next by itself: never while it is off. Refused where it is
    /// on and cannot run.
    fn routine_next(&self, project_id: i64, settings: &RoutineSettings) -> Result<Option<u64>, BoardError> {
        if !settings.enabled {
            return Ok(None);
        }
        if let Some(why) = self.routine_targets(project_id, settings)?.broken {
            return refused(format!("the routine cannot be on. {why}"));
        }
        let schedule = Schedule::of(&settings.schedule).map_err(BoardError::Refused)?;
        Ok(schedule.next_slot_after(self.now()))
    }

    fn routine_view(&self, routine: &Routine) -> Result<RoutineView, BoardError> {
        let settings = &routine.settings;
        let names = self.consensus_names(routine.project_id)?;
        let last_run = self.ledger.routine_last_run(routine.id)?;
        let problem = match &routine.paused_reason {
            Some(why) => Some(why.clone()),
            None => {
                let targets = self.routine_targets(routine.project_id, settings)?;
                let note = targets.note();
                targets.broken.or(note)
            }
        };
        Ok(RoutineView {
            id: routine.id,
            routine: RoutineSpec {
                name: settings.name.clone(),
                prompt: settings.prompt.clone(),
                members: settings.members.iter().filter_map(|id| names.get(id).cloned()).collect(),
                coordinated: settings.coordinated,
                schedule: settings.schedule.clone(),
                timeout_minutes: settings.timeout_minutes,
                enabled: settings.enabled,
            },
            problem,
            auto_paused: routine.paused_reason.is_some(),
            next_run_at_ms: routine.next_run_at_ms,
            running: last_run.as_ref().is_some_and(is_running),
            last_run: last_run.map(run_view),
        })
    }
}

const NO_COORDINATOR: &str = "The project has no Consensus Coordinator to bring the reports together.";
const TOO_FEW_COUNSELS: &str = "It asks too few Counsels: choose them again.";

/// How a note begins that says why a reply is not waited for: to what the routine asked, and to a
/// further question.
const NO_REPLY: [&str; 2] = ["No reply from", "No reply to the further question from"];

/// Whether it is too late at `now` to run a routine for the time `slot_ms`.
fn is_missed(slot_ms: u64, now: u64) -> bool {
    now.saturating_sub(slot_ms) > GRACE_MS
}

fn is_running(run: &RoutineRun) -> bool {
    run.state == RoutineRunState::Running
}

fn run_view(run: RoutineRun) -> RoutineRunView {
    RoutineRunView {
        id: run.id,
        slot_at_ms: run.slot_at_ms,
        started_at_ms: run.started_at_ms,
        ended_at_ms: run.ended_at_ms,
        state: run.state,
        round: run.round,
        asked: run.asked,
        answered: run.answered,
        note: run.note,
    }
}

// Whom a routine asks

impl Board {
    /// Whom a routine set to `settings` can ask now, and why it asks nobody else. One that can be asked
    /// no more is the person's to replace; one held back by its account or an error is left out of this
    /// run alone.
    ///
    /// Never by [`Board::availability`], which says of everybody that they are paused while their
    /// project is: a routine wakes whom it asks.
    fn routine_targets(&self, project_id: i64, settings: &RoutineSettings) -> Result<Targets, BoardError> {
        let mut targets = Targets::default();
        let mut there = 0;
        for id in &settings.members {
            let Some(member) = self.ledger.member(*id)? else { continue };
            let gone = not_a_target(&member).map(str::to_owned);
            there += usize::from(gone.is_none());
            match gone.map_or_else(|| self.routine_held_back(&member), |why| Ok(Some(why)))? {
                Some(why) => targets.left_out.push(format!("@{} is not asked: {why}.", member.name)),
                None => targets.ready.push(member),
            }
        }
        if there < fewest(settings.coordinated) {
            // A fork's routine leaves out those that had left, and has nobody to name.
            targets.broken = Some(targets.note().unwrap_or_else(|| TOO_FEW_COUNSELS.to_owned()));
        } else if settings.coordinated && self.consensus_coordinator(project_id)?.is_none() {
            targets.broken = Some(NO_COORDINATOR.to_owned());
        }
        Ok(targets)
    }

    /// Why a Counsel is not asked for now, though it could be later.
    /// Preventive quota thresholds never hold back Counsels or the Consensus Coordinator.
    fn routine_held_back(&self, member: &Member) -> Result<Option<String>, BoardError> {
        if let Some(why) = self.routine_blocked(member)? {
            return Ok(Some(why.to_owned()));
        }
        if let Some(rest) = self.ledger.member_cooldown_active(member.id, self.now())? {
            return Ok(Some(format!("it rests ({})", views::rest_shown(&rest.reason).1)));
        }
        Ok(None)
    }

    fn routine_blocked(&self, member: &Member) -> Result<Option<&'static str>, BoardError> {
        Ok(self.ledger.member_block(member.id)?.map(|block| match block.kind {
            RefusalKind::Usage => "it is at a usage limit",
            RefusalKind::Credit => "its account is out of credit",
        }))
    }

    /// The Coordinator that brings the reports of a run together now, or why none can.
    fn routine_coordinator(&self, project_id: i64) -> Result<Result<Member, &'static str>, BoardError> {
        let Some(coordinator) = self.consensus_coordinator(project_id)? else {
            return Ok(Err("the project has none"));
        };
        let out = if coordinator.stopped { Some("it is stopped") } else { self.routine_blocked(&coordinator)? };
        Ok(out.map_or(Ok(coordinator), Err))
    }
}

// Running, and what comes of it

impl Board {
    /// Runs `routine`, for the time `slot_at_ms` where it was set for one. Where too few can be asked
    /// now, nobody is, and the run says why. Says whom it asked.
    fn routine_run(
        &self,
        routine: &Routine,
        slot_at_ms: Option<u64>,
        targets: &Targets,
    ) -> Result<HashSet<i64>, BoardError> {
        let (settings, now, note) = (&routine.settings, self.now(), targets.note());
        let skipped = NewRoutineRun {
            routine_id: routine.id,
            slot_at_ms,
            state: RoutineRunState::Skipped,
            coordinated: settings.coordinated,
            round_id: None,
            deadline_at_ms: None,
            note: note.as_deref(),
        };
        if targets.ready.len() < fewest(settings.coordinated) {
            self.ledger.routine_run_add(&skipped, now)?;
            return Ok(HashSet::new());
        }
        let round = self.ledger.consensus_round_add(
            &NewConsensusRound {
                project_id: routine.project_id,
                title: &settings.name,
                question: &settings.prompt,
                context: "",
                state: ConsensusRoundState::Active,
                parent_round_id: self.routine_last_told(routine.id)?,
                origin: ConsensusOrigin::Routine,
            },
            now,
        )?;
        let run = NewRoutineRun {
            state: RoutineRunState::Running,
            round_id: Some(round.id),
            deadline_at_ms: Some(now + u64::from(settings.timeout_minutes) * MINUTE_MS),
            ..skipped
        };
        // Before anybody is asked: what a Counsel is told of the last run goes by this one.
        self.ledger.routine_run_add(&run, now)?;
        for member in &targets.ready {
            let context = self.consensus_context(&round, cf_ledger::ConsensusReader::Participant(member.id))?;
            let part = observes(&round, member);
            self.consensus_ask_one(&round, member, part, ConsensusCallKind::First, &round.question, &context)?;
        }
        Ok(targets.ready.iter().map(|member| member.id).collect())
    }

    /// The last round of a routine that brought something: what the next one goes on from.
    fn routine_last_told(&self, routine_id: i64) -> Result<Option<i64>, BoardError> {
        for id in self.ledger.routine_runs(routine_id, None, u32::MAX)?.into_iter().filter_map(|run| run.round_id) {
            let Some(round) = self.ledger.consensus_round(id)? else { continue };
            let nothing = match &round.synthesis {
                Some(synthesis) => is_nothing_to_report(synthesis),
                None => all_nothing(&reports(self.ledger.consensus_entries(id)?)),
            };
            if !nothing {
                return Ok(Some(id));
            }
        }
        Ok(None)
    }

    /// Whether `round` is a routine's that asks its Counsels apart from each other: with no Coordinator.
    pub(super) fn routine_asks_apart(&self, round: &ConsensusRound) -> Result<bool, BoardError> {
        Ok(round.origin == ConsensusOrigin::Routine
            && !self.ledger.routine_run_of_round(round.id)?.is_some_and(|run| run.coordinated))
    }

    /// Writes down why the reply of `member` is not waited for, with the run of `round`.
    pub(super) fn routine_no_reply(&self, round: &ConsensusRound, member: i64, why: &str) -> Result<(), BoardError> {
        let Some(member) = self.ledger.member(member)? else { return Ok(()) };
        // An open round awaits nothing but replies to a further question.
        let no_reply = NO_REPLY[usize::from(round.opened_at_ms.is_some())];
        self.routine_note(round, &format!("{no_reply} @{}: {why}.", member.name))
    }

    /// `member` replied after all: what was noted of a reply that did not come holds no more.
    pub(super) fn routine_replied(&self, round: &ConsensusRound, member: i64) -> Result<(), BoardError> {
        let (Some(member), Some(mut run)) = (self.ledger.member(member)?, self.ledger.routine_run_of_round(round.id)?)
        else {
            return Ok(());
        };
        let of_it = NO_REPLY.map(|no_reply| format!("{no_reply} @{}: ", member.name));
        let note = run.note.take().unwrap_or_default();
        let holds: Vec<&str> =
            note.lines().filter(|line| !of_it.iter().any(|begins| line.starts_with(begins))).collect();
        run.note = (!holds.is_empty()).then(|| holds.join("\n"));
        Ok(self.ledger.routine_run_update(&run)?)
    }

    /// Adds `note` to those of the run of `round`, each a line of its own.
    fn routine_note(&self, round: &ConsensusRound, note: &str) -> Result<(), BoardError> {
        if let Some(mut run) = self.ledger.routine_run_of_round(round.id)? {
            let note = note.split_whitespace().collect::<Vec<_>>().join(" ");
            run.note = Some(run.note.map_or_else(|| note.clone(), |before| format!("{before}\n{note}")));
            self.ledger.routine_run_update(&run)?;
        }
        Ok(())
    }

    /// The run of `round` has one more step to wait for, and time for it.
    pub(super) fn routine_waits_on(&self, round: &ConsensusRound) -> Result<(), BoardError> {
        if let Some(mut run) = self.ledger.routine_run_of_round(round.id)? {
            run.deadline_at_ms = Some(self.now() + STEP_MS);
            self.ledger.routine_run_update(&run)?;
        }
        Ok(())
    }

    /// No reply is awaited on a routine's round: at least two go to the Coordinator, where it brings
    /// them together and one says something. Else the run ends, and the person has them as they are.
    pub(super) fn routine_settle(
        &self,
        round: &mut ConsensusRound,
        parts: Vec<ConsensusParticipant>,
    ) -> Result<(), BoardError> {
        if !self.routine_asks_apart(round)? {
            let reports = reports(self.ledger.consensus_entries(round.id)?);
            let enough = who_wrote(&reports).len() >= fewest(true) && !all_nothing(&reports);
            if round.opened_at_ms.is_some() || enough {
                match self.routine_coordinator(round.project_id)? {
                    Ok(coordinator) => {
                        self.consensus_give_replies(round, parts, &coordinator)?;
                        return self.routine_waits_on(round);
                    }
                    Err(why) => self.routine_without_synthesis(round, why)?,
                }
            }
        }
        self.routine_finish(round)
    }

    fn routine_without_synthesis(&self, round: &ConsensusRound, why: &str) -> Result<(), BoardError> {
        self.routine_note(round, &format!("The Consensus Coordinator brought no synthesis: {why}."))
    }

    /// Ends a routine's round and its run, and brings the person what came of it: the synthesis, where
    /// the round has one, else each report. Nothing where there is nothing to tell.
    ///
    /// Who wrote something replied, though it let a later question lapse: its status tells only of the
    /// last one.
    pub(super) fn routine_finish(&self, round: &mut ConsensusRound) -> Result<(), BoardError> {
        self.consensus_end(round)?;
        let Some(mut run) = self.ledger.routine_run_of_round(round.id)? else {
            return Ok(());
        };
        let reports = reports(self.ledger.consensus_entries(round.id)?);
        let (asked, answered) = (self.ledger.consensus_participants(round.id)?.len(), who_wrote(&reports).len());
        run.state = match answered {
            0 => RoutineRunState::NoReply,
            all if all == asked => RoutineRunState::Done,
            _ => RoutineRunState::Partial,
        };
        run.ended_at_ms = Some(self.now());
        self.ledger.routine_run_update(&run)?;

        let note = run.note.as_deref();
        let body = match &round.synthesis {
            Some(synthesis) if is_nothing_to_report(synthesis) => return Ok(()),
            Some(synthesis) => text::routine_synthesis_body(&round.title, round.number, synthesis, note),
            // One that was not asked or did not reply may have had something to tell.
            None if note.is_none() && answered == asked && all_nothing(&reports) => return Ok(()),
            None => {
                let names = self.consensus_names(round.project_id)?;
                let reports: Vec<ConsensusReplyText<'_>> = reports
                    .iter()
                    .map(|report| ConsensusReplyText {
                        member: names.get(&report.member_id).map_or("", String::as_str),
                        kind: report.kind,
                        version: report.version,
                        body: &report.body,
                    })
                    .collect();
                text::routine_reports_body(&round.title, round.number, &reports, note)
            }
        };
        self.routine_tell(round.project_id, &body)
    }

    /// Brings `body` to the person's Inbox, from the board.
    fn routine_tell(&self, project_id: i64, body: &str) -> Result<(), BoardError> {
        let told = NewMessage {
            project_id,
            to: Party::Person,
            from: Party::Board,
            task_id: None,
            kind: MessageKind::Note,
            body,
            reply_to: None,
            subject_member_id: None,
        };
        self.send(&told, self.now()).map(drop)
    }

    /// Ends the project's run under way, if there is one, as it is. Nobody is told: its reports stay on
    /// its round.
    pub(super) fn routines_cancel(&self, project: &Project, why: &str) -> Result<(), BoardError> {
        self.ledger.atomic(|| {
            let active = self.ledger.consensus_round_active_of(project.id, ConsensusOrigin::Routine)?;
            let Some(mut round) = active else {
                return Ok(());
            };
            self.consensus_end(&mut round)?;
            self.routine_note(&round, &format!("Cancelled: {why}."))?;
            if let Some(mut run) = self.ledger.routine_run_of_round(round.id)? {
                run.state = RoutineRunState::Cancelled;
                run.ended_at_ms = Some(self.now());
                self.ledger.routine_run_update(&run)?;
            }
            Ok(())
        })
    }
}

// By the clock

impl Board {
    /// The routines of a project that is open again go on from now. A time that passed while it was
    /// closed is run where it may be still, and is no missed run where it may not.
    pub(super) fn routines_go_on(&self, project_id: i64) -> Result<(), BoardError> {
        let now = self.now();
        for mut routine in self.ledger.routines(project_id)? {
            let Some(due) = routine.next_run_at_ms.filter(|due| *due <= now) else { continue };
            // One whose schedule is not read any more is turned off as it is due.
            let Ok(schedule) = Schedule::of(&routine.settings.schedule) else { continue };
            let (slot, _) = schedule.last_passed(due, now);
            routine.next_run_at_ms = if is_missed(slot, now) { schedule.next_slot_after(now) } else { Some(slot) };
            self.ledger.routine_update(&routine, now)?;
        }
        Ok(())
    }

    /// The computer slept for `slept_ms`, and the agents with it: every run waits as much longer, though
    /// not longer than it has been under way.
    pub fn routines_slept(&self, slept_ms: u64) -> Result<(), BoardError> {
        self.ledger.atomic(|| {
            let now = self.now();
            for mut run in self.ledger.routine_runs_open()? {
                let slept = slept_ms.min(now.saturating_sub(run.started_at_ms));
                let opened = self.routine_round(&run)?.is_some_and(|round| round.opened_at_ms.is_some());
                let allowance = if opened {
                    STEP_MS
                } else {
                    self.ledger
                        .routine(run.routine_id)?
                        .map_or(STEP_MS, |routine| u64::from(routine.settings.timeout_minutes) * MINUTE_MS)
                };
                run.deadline_at_ms = run.deadline_at_ms.map(|deadline| (deadline + slept).min(now + allowance));
                self.ledger.routine_run_update(&run)?;
            }
            Ok(())
        })
    }

    /// Goes on with every run under way as far as it can, then begins what is due. `cannot_start`: why
    /// the terminal of a member could not be started, by member id. It is one change, kept whole or not
    /// at all.
    pub fn routines_tick(&self, cannot_start: &HashMap<i64, String>) -> Result<RoutineTick, BoardError> {
        self.ledger.atomic(|| {
            let mut tick = RoutineTick::default();
            for run in self.ledger.routine_runs_open()? {
                tick.projects.extend(self.routine_goes_on(&run, cannot_start)?);
            }
            let now = self.now();
            for routine in self.ledger.routines_scheduled()? {
                let Some(due) = routine.next_run_at_ms.filter(|due| *due <= now) else { break };
                let project = routine.project_id;
                if let Some(asked) = self.routine_due(routine, due, now)? {
                    tick.projects.insert(project);
                    tick.asked.extend(asked);
                }
            }
            Ok(tick)
        })
    }

    fn routine_round(&self, run: &RoutineRun) -> Result<Option<ConsensusRound>, BoardError> {
        Ok(run.round_id.map(|id| self.ledger.consensus_round(id)).transpose()?.flatten())
    }

    /// Ends the wait for whoever cannot reply any more, for everybody past the deadline, and for a
    /// Coordinator that brings no synthesis. The project, where anything changed.
    fn routine_goes_on(
        &self,
        run: &RoutineRun,
        cannot_start: &HashMap<i64, String>,
    ) -> Result<Option<i64>, BoardError> {
        let Some(mut round) = self.routine_round(run)? else { return Ok(None) };
        let late = run.deadline_at_ms.is_some_and(|deadline| deadline <= self.now());
        let owed: Vec<ConsensusParticipant> =
            self.ledger.consensus_participants(round.id)?.into_iter().filter(awaited).collect();
        let mut changed = false;
        for part in &owed {
            let Some(member) = self.ledger.member(part.member_id)? else { continue };
            let why = match not_a_target(&member) {
                Some(why) => Some(why),
                None => self.routine_blocked(&member)?,
            };
            let why = why
                .or_else(|| cannot_start.get(&member.id).map(String::as_str))
                .or_else(|| late.then_some("it did not reply in time"));
            if let Some(why) = why {
                changed |= self.consensus_stop_waiting(&mut round, why, |one| one.member_id == member.id)?;
            }
        }
        // Nothing was owed as the tick began: the Coordinator has the replies.
        if owed.is_empty() {
            let out = match self.routine_coordinator(round.project_id)? {
                Ok(coordinator) => cannot_start.get(&coordinator.id).map(String::as_str),
                Err(why) => Some(why),
            };
            if let Some(why) = out.or_else(|| late.then_some("it did not close the round in time")) {
                self.routine_without_synthesis(&round, why)?;
                self.routine_finish(&mut round)?;
                changed = true;
            }
        }
        Ok(changed.then_some(round.project_id))
    }

    /// `routine` is due since `due`: runs it for the last time that passed, or writes down that it was
    /// missed. The time it runs at next is of the same change, so none is run twice. Says whom it asked;
    /// none where another routine of the project runs, and this one waits for it.
    fn routine_due(&self, mut routine: Routine, due: u64, now: u64) -> Result<Option<HashSet<i64>>, BoardError> {
        let schedule = match Schedule::of(&routine.settings.schedule) {
            Ok(schedule) => schedule,
            Err(why) => return self.routine_pause(routine, why),
        };
        let (slot, before) = schedule.last_passed(due, now);
        let missed = is_missed(slot, now);
        if !missed && self.ledger.consensus_round_active_of(routine.project_id, ConsensusOrigin::Routine)?.is_some() {
            return Ok(None);
        }
        // It ran at this time before where the clock was set back since.
        let ran = self.ledger.routine_ran_at(routine.id, slot)?;
        let mut asked = HashSet::new();
        if missed && !ran {
            let note = match before {
                0 => "Nothing could run it in time.".to_owned(),
                1 => "Nothing could run it in time, nor the time before.".to_owned(),
                more => format!("Nothing could run it in time, nor the {more} times before."),
            };
            let run = NewRoutineRun {
                routine_id: routine.id,
                slot_at_ms: Some(slot),
                state: RoutineRunState::Missed,
                coordinated: routine.settings.coordinated,
                round_id: None,
                deadline_at_ms: None,
                note: Some(&note),
            };
            self.ledger.routine_run_add(&run, now)?;
        } else if !ran {
            let targets = self.routine_targets(routine.project_id, &routine.settings)?;
            if let Some(why) = targets.broken {
                return self.routine_pause(routine, why);
            }
            asked = self.routine_run(&routine, Some(slot), &targets)?;
        }
        routine.next_run_at_ms = schedule.next_slot_after(now.max(slot));
        self.ledger.routine_update(&routine, now)?;
        Ok(Some(asked))
    }

    /// Turns a routine off that cannot run until the person changes something.
    fn routine_pause(&self, mut routine: Routine, why: String) -> Result<Option<HashSet<i64>>, BoardError> {
        routine.settings.enabled = false;
        routine.paused_reason = Some(why);
        routine.next_run_at_ms = None;
        self.ledger.routine_update(&routine, self.now())?;
        Ok(Some(HashSet::new()))
    }

    /// When [`Board::routines_tick`] next has something to do, which may be past already; none where no
    /// routine is on and none runs. One that waits for another to end is looked at again as that one
    /// ends, and here as it would be missed.
    pub fn routines_next_at(&self) -> Result<Option<u64>, BoardError> {
        let now = self.now();
        let mut next: Vec<u64> =
            self.ledger.routine_runs_open()?.into_iter().filter_map(|run| run.deadline_at_ms).collect();
        for routine in self.ledger.routines_scheduled()? {
            let Some(due) = routine.next_run_at_ms else { continue };
            let waits = due <= now
                && self.ledger.consensus_round_active_of(routine.project_id, ConsensusOrigin::Routine)?.is_some();
            next.push(match Schedule::of(&routine.settings.schedule) {
                Ok(schedule) if waits => schedule.last_passed(due, now).0 + GRACE_MS + 1,
                _ => due,
            });
        }
        Ok(next.into_iter().min())
    }

    /// The members whose turn a run waits for now, in every project: those who owe it a reply, or the
    /// Coordinator while it owes the synthesis. None that the person stopped.
    pub fn routines_awaited(&self) -> Result<HashSet<i64>, BoardError> {
        let mut members = HashSet::new();
        for run in self.ledger.routine_runs_open()? {
            let Some(round) = self.routine_round(&run)? else { continue };
            let parts = self.ledger.consensus_participants(round.id)?;
            if parts.iter().any(awaited) {
                for part in parts.iter().filter(|part| awaited(part)) {
                    members.extend(self.ledger.member(part.member_id)?.filter(|one| !one.stopped).map(|one| one.id));
                }
            } else {
                let coordinator = self.consensus_coordinator(round.project_id)?;
                members.extend(coordinator.filter(|one| !one.stopped).map(|one| one.id));
            }
        }
        Ok(members)
    }
}
