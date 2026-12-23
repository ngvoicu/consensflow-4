//! The person's Default Team on this host: which slots of a project's team differ from it, and what
//! it takes to change one to it. The host carries a change out ([`Board::plan_slot`] only says it).

use std::collections::{BTreeMap, BTreeSet};

use cf_ledger::{DefaultMember, DefaultTeam, Member, Project};
use cf_proto::TeamSlot;

use super::{refused, Board, BoardError, Caller, RunsAs};

/// What the members of each slot of a team run on, whoever they are and in whatever order they came.
struct Slots(BTreeMap<TeamSlot, Vec<RunsAs>>);

impl Slots {
    fn new(members: impl Iterator<Item = (TeamSlot, RunsAs)>) -> Self {
        let mut slots: BTreeMap<_, Vec<_>> = BTreeMap::new();
        for (slot, runs) in members {
            slots.entry(slot).or_default().push(runs);
        }
        slots.values_mut().for_each(|slot| slot.sort_unstable());
        Self(slots)
    }

    /// The slots that are not the same in both teams, in the team's order. One empty in both is.
    fn differing(&self, other: &Self) -> Vec<TeamSlot> {
        let held: BTreeSet<TeamSlot> = self.0.keys().chain(other.0.keys()).copied().collect();
        held.into_iter().filter(|slot| self.0.get(slot) != other.0.get(slot)).collect()
    }
}

/// What it takes to change one slot of a project's team to the Default Team's.
#[derive(Debug, Default)]
pub struct SlotPlan {
    /// Members that stay and run on something else.
    pub changed: Vec<(Member, DefaultMember)>,
    pub hired: Vec<DefaultMember>,
    /// Members with no place in it that hold nothing.
    pub removed: Vec<Member>,
    /// Members with no place in it that hold these tasks still: the slot cannot be changed now.
    pub holding: Vec<(Member, Vec<i64>)>,
}

impl Board {
    /// The person's Default Team; none where none was ever saved.
    pub fn default_team(&self, caller: &Caller) -> Result<Option<DefaultTeam>, BoardError> {
        Self::person_only(caller, "use the Default Team")?;
        Ok(self.ledger.default_team()?)
    }

    /// Saves the Default Team that `make` makes of the one saved now, refused where that is not the
    /// one `expected` names (none: no team was ever saved). Returns both.
    pub fn default_team_set(
        &self,
        caller: &Caller,
        expected: Option<&str>,
        make: impl FnOnce(Option<&DefaultTeam>) -> Result<DefaultTeam, BoardError>,
    ) -> Result<(Option<DefaultTeam>, DefaultTeam), BoardError> {
        Self::person_only(caller, "use the Default Team")?;
        self.ledger.atomic(|| {
            let saved = self.ledger.default_team()?;
            if saved.as_ref().map(DefaultTeam::revision).as_deref() != expected {
                return refused("the Default Team was changed since you opened it: open it again, then save");
            }
            let team = make(saved.as_ref())?;
            self.ledger.default_team_set(&team)?;
            Ok((saved, team))
        })
    }

    fn slots_of(&self, members: &[Member]) -> Slots {
        Slots::new(members.iter().flat_map(|member| {
            let slots = member.slots().into_iter();
            slots.filter_map(move |(role, tier)| Some((TeamSlot { role, tier: tier? }, self.runs_as(member))))
        }))
    }

    fn slots_of_default(&self, team: &DefaultTeam) -> Slots {
        Slots::new(team.members().iter().map(|member| (member.slot(), self.runs_as(member))))
    }

    /// The slots of a project's `members` that differ from `team`.
    pub fn slots_differing(&self, members: &[Member], team: &DefaultTeam) -> Vec<TeamSlot> {
        self.slots_of(members).differing(&self.slots_of_default(team))
    }

    /// Every project with a slot that follows the Default Team from `was` to `now`: one the two
    /// differ in, and that the project has just as `was` does. Closed and archived projects too.
    pub fn slots_following(
        &self,
        was: &DefaultTeam,
        now: &DefaultTeam,
    ) -> Result<Vec<(Project, Vec<TeamSlot>)>, BoardError> {
        let was = self.slots_of_default(was);
        let changed = self.slots_of_default(now).differing(&was);
        let mut following = Vec::new();
        for project in self.ledger.projects()? {
            let members = self.ledger.members(project.id)?;
            let own = self.slots_of(&members).differing(&was);
            let slots: Vec<TeamSlot> = changed.iter().filter(|slot| !own.contains(slot)).copied().collect();
            if !slots.is_empty() {
                following.push((project, slots));
            }
        }
        Ok(following)
    }

    /// The slots of a project's team that differ from `team`: of those `asked` for, or of all.
    pub fn slots_to_apply(
        &self,
        project: &Project,
        team: &DefaultTeam,
        asked: Option<&[TeamSlot]>,
    ) -> Result<Vec<TeamSlot>, BoardError> {
        let mut differing = self.slots_differing(&self.ledger.members(project.id)?, team);
        if let Some(asked) = asked {
            asked.iter().try_for_each(|slot| DefaultTeam::may_hold(slot.role)).map_err(BoardError::Refused)?;
            differing.retain(|slot| asked.iter().any(|one| (one.role.effective(), one.tier) == (slot.role, slot.tier)));
        }
        Ok(differing)
    }

    /// Pairs the members of `slot` with those `wanted` there: one that runs on just that, then one
    /// on the same harness, then any; each time one that holds a task before one that does not.
    pub fn plan_slot(
        &self,
        project_id: i64,
        slot: TeamSlot,
        wanted: Vec<&DefaultMember>,
    ) -> Result<SlotPlan, BoardError> {
        let rounds: [fn(&RunsAs, &RunsAs) -> bool; 3] =
            [|has, wants| has == wants, |has, wants| has.harness == wants.harness, |_, _| true];
        let mut wanted: Vec<_> = wanted.into_iter().map(|one| (one, self.runs_as(one))).collect();
        let (mut free, mut left) = (Vec::new(), Vec::new());
        for member in self.holders(project_id, slot.role, Some(slot.tier))? {
            let (tasks, has) = (self.ledger.held_task_ids_of(member.id)?, self.runs_as(&member));
            if tasks.is_empty() { &mut free } else { &mut left }.push((member, tasks, has));
        }
        // A member that holds nothing never takes the last place of one that does.
        let mut spare = wanted.len().saturating_sub(left.len());
        left.append(&mut free);
        let mut plan = SlotPlan::default();
        for fits in rounds {
            for (member, tasks, has) in std::mem::take(&mut left) {
                let may_stay = !tasks.is_empty() || spare > 0;
                let Some(place) = wanted.iter().position(|(_, wants)| may_stay && fits(&has, wants)) else {
                    left.push((member, tasks, has));
                    continue;
                };
                spare -= usize::from(tasks.is_empty());
                let (to, wants) = wanted.remove(place);
                if has != wants {
                    plan.changed.push((member, to.clone()));
                }
            }
        }
        plan.hired = wanted.into_iter().map(|(one, _)| one.clone()).collect();
        for (member, tasks, _) in left {
            if tasks.is_empty() {
                plan.removed.push(member);
            } else {
                plan.holding.push((member, tasks));
            }
        }
        Ok(plan)
    }
}
