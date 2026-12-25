//! A project's team changed as a whole: several members hired at once, and the person's Default
//! Team saved, followed and applied; and the Default Counsel saved, which no project follows. Every
//! change is planned and checked before a row is written, and is made in the transaction of its
//! call: all of it or nothing.

use std::collections::HashMap;

use cf_ledger::{DefaultMember, DefaultTeam};
use cf_proto::board::{task_label, MemberSpec};
use cf_proto::{DefaultCounsel, ModelListing, TeamSlot};

use super::dispatch::Changes;
use super::*;

/// Members to hire, checked, each with a fresh pass.
#[derive(Default)]
pub(super) struct Hires {
    pub(super) members: Vec<MemberSpec>,
    pub(super) passes: Vec<String>,
    pub(super) model_names: Vec<Option<String>>,
}

impl Hires {
    fn push(&mut self, member: MemberSpec, model_name: Option<String>) {
        self.members.push(member);
        self.passes.push(fresh_pass());
        self.model_names.push(model_name);
    }
}

/// A pass no member has yet.
pub(super) fn fresh_pass() -> String {
    format!("s-{}", Uuid::new_v4())
}

/// `member` as a spec with no name, on `model`: as it is listed for the person, or as a launch
/// passes it.
fn spec_of(member: &DefaultMember, model: Option<&str>) -> MemberSpec {
    MemberSpec {
        name: String::new(),
        role: member.role,
        harness: member.harness.clone(),
        model: model.map(str::to_owned),
        effort: member.effort.clone(),
        read: None,
        args: member.args.clone(),
        tier: Some(member.tier),
        is_consensus_coordinator: false,
        in_consensus: false,
    }
}

/// The Default Team as the person is given it.
pub(super) fn default_specs(team: &DefaultTeam) -> Vec<MemberSpec> {
    team.members().iter().map(|member| spec_of(member, member.listed_model())).collect()
}

/// The refusal `why`, with whom it is of where that has a name.
fn refusal_of(whom: &str, why: BoardError) -> BoardError {
    match why {
        BoardError::Refused(why) if !whom.is_empty() => refused(format!("{whom}: {why}")),
        other => other,
    }
}

/// What `spec` runs on where `saved` has a member on just that: kept as it was checked then, as its
/// list may not be readable now, or may no longer have it.
fn kept_runs(saved: Option<&DefaultTeam>, spec: &MemberSpec) -> Option<CheckedRuns> {
    let same = |one: &&DefaultMember| {
        one.harness == spec.harness
            && one.effort == spec.effort
            && (one.listed_model() == spec.model.as_deref() || one.model == spec.model)
    };
    saved?.members().iter().find(same).map(|one| (one.model.clone(), one.effort.clone(), one.model_name.clone()))
}

impl BoardRuntime {
    /// What `member` is to run on, checked with its harness before it is written down anywhere.
    fn checked_member(
        &self,
        member: &MemberSpec,
        prefetched: &HashMap<String, ModelListing>,
    ) -> Result<CheckedRuns, BoardError> {
        self.known_harness(&member.harness)?;
        self.checked(
            &member.harness,
            member.model.as_deref(),
            member.effort.as_deref(),
            member.read.as_deref(),
            None,
            prefetched.get(&member.harness),
        )
    }

    /// `member` as it is hired into the folder `dir` (on the board `own` where it is one there
    /// already), with its model's listed name.
    pub(super) fn checked_hire(
        &self,
        dir: &str,
        own: Option<i64>,
        member: MemberSpec,
        prefetched: &HashMap<String, ModelListing>,
    ) -> Result<(MemberSpec, Option<String>), BoardError> {
        cf_engine::require_selectable_role(member.role)?;
        let (model, effort, model_name) = self
            .harness_fits_role(&member.harness, member.role)
            .and_then(|()| self.check_latest_in_shared_folder(dir, own, &member.harness, &member.args).map_err(refused))
            .and_then(|()| self.checked_member(&member, prefetched))
            .map_err(|why| refusal_of(&member.name, why))?;
        Ok((MemberSpec { model, effort, ..member }, model_name))
    }

    /// [`BoardRuntime::checked_hire`] of each, with a fresh pass.
    pub(super) fn checked_hires(
        &self,
        dir: &str,
        own: Option<i64>,
        members: Vec<MemberSpec>,
        prefetched: &HashMap<String, ModelListing>,
    ) -> Result<Hires, BoardError> {
        let mut hires = Hires::default();
        for member in members {
            let (member, model_name) = self.checked_hire(dir, own, member, prefetched)?;
            hires.push(member, model_name);
        }
        Ok(hires)
    }

    /// Gives what waits in line of an open project, once its team is changed. A closed one is given
    /// it as it is resumed.
    fn give_if_open(&self, project: &Project) -> Result<(), BoardError> {
        if project.archived || self.is_paused(project.id) {
            return Ok(());
        }
        self.board.dispatch_all_free_slots(project.id)
    }

    fn members_shown(&self, members: &[Member]) -> Result<BoardReply, BoardError> {
        let shown = members.iter().map(|member| self.member_view(member, Viewer::Person));
        Ok(BoardReply::Members { members: shown.collect::<Result<_, _>>()? })
    }

    pub(super) fn members_add(
        &self,
        caller: &Caller,
        project: &Project,
        members: Vec<MemberSpec>,
        prefetched: &HashMap<String, ModelListing>,
    ) -> Result<BoardReply, BoardError> {
        if members.iter().any(|member| member.role.outlives_tasks()) {
            return Err(refused("the Chief and each Counsel are added on their own, not with others"));
        }
        let hires = self.checked_hires(&project.dir, Some(project.id), members, prefetched)?;
        let added = self.board.members_hire(caller, project, &hires.members, &hires.passes, &hires.model_names)?;
        self.give_if_open(project)?;
        self.members_shown(&added)
    }

    /// Refuses arguments that name a conversation in a `default` of the person's: one cannot be taken
    /// up by a member of every project.
    fn refuse_a_conversation(&self, harness: &str, args: &[String], default: &str) -> Result<(), BoardError> {
        if self.harness_names_a_conversation(harness, args) {
            let args = args.join(" ");
            return Err(refused(format!("a member of the {default} cannot name a conversation: {args}")));
        }
        Ok(())
    }

    /// Saves the Default Counsel. Its models are checked as a project is started with it, as the
    /// person may still change them there.
    pub(super) fn default_counsel_save(
        &self,
        caller: &Caller,
        config: DefaultCounsel,
    ) -> Result<BoardReply, BoardError> {
        let coordinator = config.coordinator.iter().map(|one| ("Consensus Coordinator", &one.harness, &one.args));
        let counsels = config.counsels.iter().map(|one| (one.name.as_str(), &one.harness, &one.args));
        for (whom, harness, args) in coordinator.chain(counsels) {
            self.known_harness(harness)
                .and_then(|_| self.refuse_a_conversation(harness, args, "Default Counsel"))
                .map_err(|why| refusal_of(whom, why))?;
        }
        self.board.default_counsel_set(caller, &config)?;
        Ok(BoardReply::DefaultCounsel { config: Some(config) })
    }

    /// `members` as a Default Team, with what `check` says of each that `saved` does not have.
    fn default_team_of(
        &self,
        members: &[MemberSpec],
        saved: Option<&DefaultTeam>,
        check: impl Fn(&MemberSpec) -> Result<CheckedRuns, BoardError>,
    ) -> Result<DefaultTeam, BoardError> {
        let mut checked = Vec::with_capacity(members.len());
        for member in members {
            let tier = member.tier.unwrap_or_default();
            let slot = format!("{} {}", tier.word(), member.role.name());
            self.harness_fits_role(&member.harness, member.role)
                .and_then(|()| self.refuse_a_conversation(&member.harness, &member.args, "Default Team"))
                .map_err(|why| refusal_of(&slot, why))?;
            let (model, effort, model_name) =
                kept_runs(saved, member).map_or_else(|| check(member), Ok).map_err(|why| refusal_of(&slot, why))?;
            checked.push(DefaultMember {
                role: member.role,
                tier,
                harness: member.harness.clone(),
                model,
                model_name,
                effort,
                args: member.args.clone(),
            });
        }
        DefaultTeam::new(checked).map_err(refused)
    }

    /// Saves the Default Team, and changes each slot that followed the one saved before to it. The
    /// first one saved changes no project.
    pub(super) fn default_team_save(
        &self,
        caller: &Caller,
        expected: Option<&str>,
        members: &[MemberSpec],
        prefetched: &HashMap<String, ModelListing>,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let (saved, team) = self.board.default_team_set(caller, expected, |saved| {
            self.default_team_of(members, saved, |member| self.checked_member(member, prefetched))
        })?;
        let following = match &saved {
            Some(saved) => self.board.slots_following(saved, &team)?,
            None => Vec::new(),
        };
        self.change_to_default(caller, "the Default Team is not saved", &team, &following, changes)?;
        // Which slots differ from it may be another answer in every project, changed or not.
        changes.touched_after_commit = self.board.ledger().projects()?;
        Ok(BoardReply::DefaultTeamSaved {
            members: default_specs(&team),
            revision: team.revision(),
            updated_projects: following.into_iter().map(|(project, _)| project.slug).collect(),
        })
    }

    /// Changes a project's slots to the Default Team: those `asked` for, or every one that differs.
    pub(super) fn default_team_apply(
        &self,
        caller: &Caller,
        project: &Project,
        asked: Option<&[TeamSlot]>,
        prefetched: &HashMap<String, ModelListing>,
        changes: &mut Changes,
    ) -> Result<BoardReply, BoardError> {
        let (members, slots) = self.default_to_apply(caller, project, asked)?;
        let team = self.default_team_of(&members, None, |member| self.checked_member(member, prefetched))?;
        let doing = "the Default Team is not applied";
        let changed = self.change_to_default(caller, doing, &team, &[(project.clone(), slots)], changes)?;
        self.members_shown(&changed)
    }

    /// The slots a [`BoardCall::TeamApplyDefault`] changes, and the Default Team's members in them.
    fn default_to_apply(
        &self,
        caller: &Caller,
        project: &Project,
        asked: Option<&[TeamSlot]>,
    ) -> Result<(Vec<MemberSpec>, Vec<TeamSlot>), BoardError> {
        let team =
            self.board.default_team(caller)?.ok_or_else(|| refused("no Default Team is saved on this host yet"))?;
        let slots = self.board.slots_to_apply(project, &team, asked)?;
        let mut members = default_specs(&team);
        members.retain(|one| slots.iter().any(|slot| (slot.role, Some(slot.tier)) == (one.role, one.tier)));
        Ok((members, slots))
    }

    /// Changes slots of projects to `team`: every one of them, or none, with a refusal that names
    /// every member in the way. Returns the members changed and hired.
    fn change_to_default(
        &self,
        caller: &Caller,
        not_done: &str,
        team: &DefaultTeam,
        slots_of: &[(Project, Vec<TeamSlot>)],
        changes: &mut Changes,
    ) -> Result<Vec<Member>, BoardError> {
        let board = &self.board;
        let (mut plans, mut in_the_way) = (Vec::new(), Vec::new());
        for (project, slots) in slots_of {
            for &slot in slots {
                let plan = board.plan_slot(project.id, slot, team.in_slot(slot))?;
                let of = |member: &Member| {
                    format!("- {}: @{} ({} {})", project.said(), member.name, slot.tier.word(), slot.role.name())
                };
                for (member, tasks) in &plan.holding {
                    let tasks: Vec<String> = tasks.iter().map(|task| task_label(*task)).collect();
                    in_the_way.push(format!("{} would be taken off and still holds {}", of(member), tasks.join(", ")));
                }
                for member in plan.changed.iter().map(|(member, _)| member).chain(&plan.removed) {
                    if self.blocked_with_a_stop_unconfirmed(member)? {
                        in_the_way.push(format!(
                            "{} is blocked, and its last terminal is not confirmed to have stopped",
                            of(member)
                        ));
                    }
                }
                plans.push((project, plan));
            }
        }
        if !in_the_way.is_empty() {
            return Err(refused(format!(
                "{not_done}, and no project is changed. In the way:\n{}",
                in_the_way.join("\n")
            )));
        }
        let mut changed = Vec::new();
        for (project, plan) in plans {
            // First, as the slot may be full.
            for member in plan.removed {
                changes.removed.push(board.member_taken_off(caller, project, &member.name)?.id);
            }
            for (member, to) in plan.changed {
                let member = self.change_member(caller, project, &member.name, None, &Runs::from(&to), changes)?;
                changes.rearmed.insert(member.id);
                changed.push(member);
            }
            let mut hires = Hires::default();
            for one in plan.hired {
                hires.push(spec_of(&one, one.model.as_deref()), one.model_name);
            }
            changed.extend(board.members_hire(caller, project, &hires.members, &hires.passes, &hires.model_names)?);
        }
        for (project, _) in slots_of {
            self.give_if_open(project)?;
        }
        Ok(changed)
    }

    /// Whether something of a blocked member's last terminal may still run: it could write to the
    /// conversation, or in the folder, that its task goes on in.
    fn blocked_with_a_stop_unconfirmed(&self, member: &Member) -> Result<bool, BoardError> {
        let left = self.slots().iter().any(|(key, slot)| key.member == member.id && slot.ends_unconfirmed);
        Ok(self.board.ledger().member_block(member.id)?.is_some()
            && (left || self.member_start_blocked(member).is_some()))
    }

    /// The slots of a project's team that differ from the Default Team; none where none is saved. One
    /// that cannot be read is said as it is opened or saved, and hides no project's board.
    pub(super) fn default_team_differing(&self, members: &[Member]) -> Vec<TeamSlot> {
        match self.board.ledger().default_team() {
            Ok(Some(team)) => self.board.slots_differing(members, &team),
            Ok(None) => Vec::new(),
            Err(error) => {
                tracing::warn!(%error, "the Default Team could not be read");
                Vec::new()
            }
        }
    }

    /// Before the board's turn: the members of the Default Team that `call` is to check with their
    /// harness.
    pub(super) fn default_members_to_check(
        &self,
        caller: &Caller,
        project: Option<&str>,
        call: &BoardCall,
    ) -> Vec<MemberSpec> {
        match call {
            BoardCall::DefaultTeamSet { members, .. } => {
                let saved = self.board.default_team(caller).ok().flatten();
                members.iter().filter(|member| kept_runs(saved.as_ref(), member).is_none()).cloned().collect()
            }
            BoardCall::TeamApplyDefault { slots } => self
                .project_for(caller, project)
                .and_then(|project| self.default_to_apply(caller, &project, slots.as_deref()))
                .map(|(members, _)| members)
                .unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Before the board's turn: each member in a slot that `call` changes to the Default Team, with
    /// the harnesses one there may go to.
    pub(super) fn members_to_change(
        &self,
        caller: &Caller,
        project: Option<&str>,
        call: &BoardCall,
    ) -> Result<Vec<(i64, Vec<String>)>, BoardError> {
        let unchecked = |member: &MemberSpec| Ok((member.model.clone(), member.effort.clone(), None));
        let (team, slots_of) = match call {
            BoardCall::DefaultTeamSet { members, .. } => {
                let Some(saved) = self.board.default_team(caller)? else { return Ok(Vec::new()) };
                let team = self.default_team_of(members, Some(&saved), unchecked)?;
                let following = self.board.slots_following(&saved, &team)?;
                (team, following)
            }
            BoardCall::TeamApplyDefault { slots } => {
                let project = self.project_for(caller, project)?;
                let (members, slots) = self.default_to_apply(caller, &project, slots.as_deref())?;
                (self.default_team_of(&members, None, unchecked)?, vec![(project, slots)])
            }
            _ => return Ok(Vec::new()),
        };
        let mut found = Vec::new();
        for (project, slots) in slots_of {
            let members = self.board.ledger().members(project.id)?;
            for slot in slots {
                let to: Vec<String> = team.in_slot(slot).into_iter().map(|one| one.harness.clone()).collect();
                let there = members.iter().filter(|member| member.holds(slot.role, Some(slot.tier)));
                found.extend(there.map(|member| (member.id, to.clone())));
            }
        }
        Ok(found)
    }

    /// Ends what a member taken off the team left: its grants, its terminals and what they left on
    /// the screen. The desktop it held is still to be waited for, off the board's turn.
    pub(super) fn clear_after_removal(&self, member_id: i64) -> crate::lease::DesktopRevocation {
        let fenced = self.desktop.fence_member(member_id, None, "member removed");
        warn_err(
            "revoke_member_grants",
            self.board.ledger().run_grant_revoke_all_for_member(member_id, self.board.now()),
        );
        self.end_panes_of(member_id);
        self.forget_slots_of(member_id);
        fenced
    }
}
